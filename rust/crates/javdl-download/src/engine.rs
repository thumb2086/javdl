//! 並發分段下載與重試。
//!
//! 對照 `M3U8Crawler._startCrawl`／`_scrape`：
//! - 每輪重試所有未完成的分段，輪與輪之間是**線性**退避。
//! - 分段下載後解密、驗證 TS、去填充，再原子寫入。
//! - 失敗只記固定分類（HTTP 狀態、transport、empty、decryption、invalid media、storage）。

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use futures::StreamExt;
use javdl_hls::{RetryPolicy, SegmentPlan, decrypt_segment, validate_segment};
use tokio::sync::Semaphore;
use url::Url;

use crate::store::SegmentStore;

// ── Transport ───────────────────────────────────────────────────

/// 只負責抓 bytes；測試可以換成假實作。
pub trait SegmentTransport {
    fn fetch(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
    ) -> impl Future<Output = Result<Vec<u8>, FetchFailure>> + Send;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchFailure {
    Http(u16),
    Transport,
}

impl FetchFailure {
    pub fn reason(self) -> String {
        match self {
            FetchFailure::Http(status) => format!("HTTP {status}"),
            FetchFailure::Transport => "transport failure".to_owned(),
        }
    }
}

impl SegmentTransport for javdl_http::HttpClient {
    async fn fetch(&self, url: &Url, range: Option<(u64, u64)>) -> Result<Vec<u8>, FetchFailure> {
        match self.get_bytes(url, range).await {
            Ok(downloaded) => Ok(downloaded.bytes),
            Err(javdl_http::HttpError::Status(status)) => Err(FetchFailure::Http(status)),
            Err(_) => Err(FetchFailure::Transport),
        }
    }
}

// ── 型別 ────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    KeyFetch { url: String, reason: String },
    KeyLength { url: String, length: usize },
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DownloadError::KeyFetch { url, reason } => {
                write!(f, "AES 金鑰取得失敗（{reason}）: {url}")
            }
            DownloadError::KeyLength { url, length } => {
                write!(f, "AES 金鑰長度不是 16 bytes（實際 {length}）: {url}")
            }
        }
    }
}

impl std::error::Error for DownloadError {}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DownloadOptions {
    pub workers: usize,
    pub retry: RetryPolicy,
    /// 速度上限（bytes/秒）；0 表示不限速。
    pub speed_limit_bps: u64,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            workers: 4,
            retry: RetryPolicy::default(),
            speed_limit_bps: 0,
        }
    }
}

/// 粗略的全域速率限制：依累計位元組與經過時間節流。
///
/// 分段是並發下載的，所以這是「平均速率」上限，不是嚴格的 token bucket。
#[derive(Debug)]
pub struct RateLimiter {
    bytes_per_second: u64,
    start: Instant,
    bytes: AtomicU64,
}

impl RateLimiter {
    pub fn new(bytes_per_second: u64) -> Self {
        Self {
            bytes_per_second,
            start: Instant::now(),
            bytes: AtomicU64::new(0),
        }
    }

    /// 記錄下載量，必要時等到符合速率。
    pub async fn record(&self, bytes: u64) {
        if self.bytes_per_second == 0 {
            return;
        }
        let total = self.bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let expected =
            std::time::Duration::from_secs_f64(total as f64 / self.bytes_per_second as f64);
        let elapsed = self.start.elapsed();
        if expected > elapsed {
            tokio::time::sleep(expected - elapsed).await;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress {
    pub completed: usize,
    pub total: usize,
    pub bytes_per_second: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentFailure {
    pub index: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadReport {
    /// 可用分段數（含執行前已快取的）。
    pub completed: usize,
    pub total: usize,
    pub bytes: u64,
    pub failures: Vec<SegmentFailure>,
}

enum Outcome {
    Done,
    Failed(String),
    Cancelled,
}

// ── Downloader ─────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct SegmentDownloader {
    store: SegmentStore,
    options: DownloadOptions,
    /// 跨工作共用的分段並發上限。
    global: Option<Arc<Semaphore>>,
    /// 跨工作共用的速率限制。
    shared_limiter: Option<Arc<RateLimiter>>,
}

impl SegmentDownloader {
    pub fn new(store: SegmentStore, options: DownloadOptions) -> Self {
        Self {
            store,
            options,
            global: None,
            shared_limiter: None,
        }
    }

    /// 加上跨工作共用的分段並發上限（對照原版 `_segment_request_gate`）。
    pub fn with_global_limit(mut self, semaphore: Arc<Semaphore>) -> Self {
        self.global = Some(semaphore);
        self
    }

    /// 加上跨工作共用的速率限制（所有工作共用同一個上限）。
    pub fn with_global_limiter(mut self, limiter: Arc<RateLimiter>) -> Self {
        self.shared_limiter = Some(limiter);
        self
    }

    pub fn store(&self) -> &SegmentStore {
        &self.store
    }

    /// 下載整份計畫，回傳可用分段與失敗分類。
    pub async fn run<T, F>(
        &self,
        transport: &T,
        plan: &SegmentPlan,
        cancel: &AtomicBool,
        on_progress: F,
    ) -> Result<DownloadReport, DownloadError>
    where
        T: SegmentTransport,
        F: Fn(Progress),
    {
        let keys = self.fetch_keys(transport, plan).await?;
        let total = plan.segments.len();
        let mut pending: Vec<usize> = (0..total)
            .filter(|&index| !self.store.is_reusable(index))
            .collect();
        let cached = total - pending.len();
        let completed = AtomicUsize::new(cached);
        let bytes = AtomicU64::new(0);
        let start = Instant::now();
        let mut failures: HashMap<usize, String> = HashMap::new();
        let rounds = self.options.retry.rounds.max(1);
        let workers = self.options.workers.max(1);
        let limiter = self
            .shared_limiter
            .clone()
            .unwrap_or_else(|| Arc::new(RateLimiter::new(self.options.speed_limit_bps)));

        for round in 1..=rounds {
            if pending.is_empty() || cancel.load(Ordering::Relaxed) {
                break;
            }
            let tasks = pending.iter().copied().map(|index| {
                let segment = &plan.segments[index];
                let key = segment
                    .key
                    .as_ref()
                    .and_then(|key| keys.get(&key.url).map(|material| (*material, key.iv)));
                let store = &self.store;
                let completed = &completed;
                let bytes = &bytes;
                let on_progress = &on_progress;
                let global = self.global.as_ref();
                let limiter = &limiter;
                async move {
                    if cancel.load(Ordering::Relaxed) {
                        return (index, Outcome::Cancelled);
                    }
                    // 跨工作共用的分段名額；用完就等。
                    let _global_permit = match global {
                        Some(semaphore) => match semaphore.acquire().await {
                            Ok(permit) => Some(permit),
                            Err(_) => return (index, Outcome::Cancelled),
                        },
                        None => None,
                    };
                    let range = segment.byte_range.map(|range| {
                        let start = range.offset.unwrap_or(0);
                        (start, start + range.length.saturating_sub(1))
                    });
                    let outcome = match transport.fetch(&segment.url, range).await {
                        Err(failure) => Outcome::Failed(failure.reason()),
                        Ok(payload) if payload.is_empty() => {
                            Outcome::Failed("empty response".to_owned())
                        }
                        Ok(payload) => {
                            let decrypted = match key {
                                Some((material, iv)) => {
                                    decrypt_segment(&payload, Some((&material, &iv)))
                                }
                                None => decrypt_segment(&payload, None),
                            };
                            match decrypted {
                                Err(_) => Outcome::Failed("decryption failure".to_owned()),
                                Ok(data) => match validate_segment(data) {
                                    Err(_) => Outcome::Failed("invalid media".to_owned()),
                                    Ok(data) => match store.write_segment(index, &data) {
                                        Err(_) => Outcome::Failed("storage failure".to_owned()),
                                        Ok(()) => {
                                            let done =
                                                completed.fetch_add(1, Ordering::Relaxed) + 1;
                                            let downloaded = bytes
                                                .fetch_add(data.len() as u64, Ordering::Relaxed)
                                                + data.len() as u64;
                                            let elapsed =
                                                start.elapsed().as_secs_f64().max(f64::EPSILON);
                                            on_progress(Progress {
                                                completed: done,
                                                total,
                                                bytes_per_second: downloaded as f64 / elapsed,
                                            });
                                            limiter.record(data.len() as u64).await;
                                            Outcome::Done
                                        }
                                    },
                                },
                            }
                        }
                    };
                    (index, outcome)
                }
            });

            {
                let mut stream = futures::stream::iter(tasks).buffer_unordered(workers);
                while let Some((index, outcome)) = stream.next().await {
                    match outcome {
                        Outcome::Done => {
                            failures.remove(&index);
                        }
                        Outcome::Failed(reason) => {
                            failures.insert(index, reason);
                        }
                        Outcome::Cancelled => {}
                    }
                }
            }

            pending = failures.keys().copied().collect();
            pending.sort_unstable();
            if pending.is_empty() || cancel.load(Ordering::Relaxed) {
                break;
            }
            if round < rounds {
                tokio::time::sleep(self.options.retry.delay_after(round)).await;
            }
        }

        let mut failure_list: Vec<SegmentFailure> = failures
            .into_iter()
            .map(|(index, reason)| SegmentFailure { index, reason })
            .collect();
        failure_list.sort_by_key(|failure| failure.index);
        Ok(DownloadReport {
            completed: completed.load(Ordering::Relaxed),
            total,
            bytes: bytes.load(Ordering::Relaxed),
            failures: failure_list,
        })
    }

    /// 每個唯一金鑰網址只抓一次；長度必須剛好 16 bytes。
    async fn fetch_keys<T: SegmentTransport>(
        &self,
        transport: &T,
        plan: &SegmentPlan,
    ) -> Result<HashMap<Url, [u8; 16]>, DownloadError> {
        let mut keys = HashMap::new();
        for segment in &plan.segments {
            let Some(key) = &segment.key else {
                continue;
            };
            if keys.contains_key(&key.url) {
                continue;
            }
            let payload = transport.fetch(&key.url, None).await.map_err(|failure| {
                DownloadError::KeyFetch {
                    url: key.url.to_string(),
                    reason: failure.reason(),
                }
            })?;
            let material: [u8; 16] =
                payload
                    .as_slice()
                    .try_into()
                    .map_err(|_| DownloadError::KeyLength {
                        url: key.url.to_string(),
                        length: payload.len(),
                    })?;
            keys.insert(key.url.clone(), material);
        }
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use javdl_hls::{PlannedKey, PlannedSegment};

    use super::*;

    struct FakeTransport {
        calls: AtomicUsize,
        fail_first: usize,
        payload: Vec<u8>,
    }

    impl FakeTransport {
        fn new(payload: Vec<u8>, fail_first: usize) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                fail_first,
                payload,
            }
        }
    }

    impl SegmentTransport for FakeTransport {
        fn fetch(
            &self,
            _url: &Url,
            _range: Option<(u64, u64)>,
        ) -> impl Future<Output = Result<Vec<u8>, FetchFailure>> + Send {
            let call = self.calls.fetch_add(1, Ordering::Relaxed);
            let fail = call < self.fail_first;
            let payload = self.payload.clone();
            async move {
                if fail {
                    Err(FetchFailure::Http(503))
                } else {
                    Ok(payload)
                }
            }
        }
    }

    fn test_store(name: &str) -> SegmentStore {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&directory);
        SegmentStore::new(directory)
    }

    fn plan(count: usize) -> SegmentPlan {
        SegmentPlan {
            media_sequence: 0,
            segments: (0..count)
                .map(|index| PlannedSegment {
                    index,
                    sequence: index as u64,
                    url: Url::parse(&format!("https://example.com/{index}.ts")).unwrap(),
                    key: None,
                    byte_range: None,
                    discontinuity: false,
                })
                .collect(),
        }
    }

    fn fast_options(workers: usize, rounds: usize) -> DownloadOptions {
        DownloadOptions {
            workers,
            retry: RetryPolicy {
                rounds,
                base_delay: Duration::ZERO,
                max_delay: Duration::ZERO,
            },
            speed_limit_bps: 0,
        }
    }

    #[tokio::test]
    async fn downloads_all_segments() {
        let store = test_store("engine-all");
        let transport = FakeTransport::new(vec![0x47_u8; 188], 0);
        let downloader = SegmentDownloader::new(store.clone(), fast_options(2, 1));
        let report = downloader
            .run(
                &transport,
                &plan(3),
                &AtomicBool::new(false),
                |_progress| {},
            )
            .await
            .unwrap();
        assert_eq!(report.completed, 3);
        assert!(report.failures.is_empty());
        assert_eq!(report.bytes, 188 * 3);
        for index in 0..3 {
            assert!(store.is_reusable(index));
        }
    }

    #[tokio::test]
    async fn retries_failed_segments() {
        let store = test_store("engine-retry");
        let transport = FakeTransport::new(vec![0x47_u8; 188], 2);
        let downloader = SegmentDownloader::new(store, fast_options(1, 3));
        let report = downloader
            .run(
                &transport,
                &plan(1),
                &AtomicBool::new(false),
                |_progress| {},
            )
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        assert!(report.failures.is_empty());
        assert_eq!(transport.calls.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn reports_failures_after_last_round() {
        let store = test_store("engine-fail");
        let transport = FakeTransport::new(vec![0x47_u8; 188], usize::MAX);
        let downloader = SegmentDownloader::new(store, fast_options(1, 2));
        let report = downloader
            .run(
                &transport,
                &plan(1),
                &AtomicBool::new(false),
                |_progress| {},
            )
            .await
            .unwrap();
        assert_eq!(report.completed, 0);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].reason, "HTTP 503");
    }

    #[tokio::test]
    async fn rejects_wrong_key_length() {
        let store = test_store("engine-key");
        let transport = FakeTransport::new(vec![0_u8; 15], 0);
        let downloader = SegmentDownloader::new(store, fast_options(1, 1));
        let mut segment_plan = plan(1);
        segment_plan.segments[0].key = Some(PlannedKey {
            url: Url::parse("https://example.com/key.bin").unwrap(),
            iv: [0; 16],
        });
        let error = downloader
            .run(
                &transport,
                &segment_plan,
                &AtomicBool::new(false),
                |_progress| {},
            )
            .await
            .unwrap_err();
        assert_eq!(
            error,
            DownloadError::KeyLength {
                url: "https://example.com/key.bin".to_owned(),
                length: 15,
            }
        );
    }

    #[tokio::test]
    async fn cancelled_before_start_downloads_nothing() {
        let store = test_store("engine-cancel");
        let transport = FakeTransport::new(vec![0x47_u8; 188], 0);
        let downloader = SegmentDownloader::new(store, fast_options(2, 1));
        let report = downloader
            .run(&transport, &plan(2), &AtomicBool::new(true), |_progress| {})
            .await
            .unwrap();
        assert_eq!(report.completed, 0);
        assert_eq!(transport.calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn rate_limiter_waits_for_the_budget() {
        let limiter = RateLimiter::new(2_000); // 2 KB/s
        let start = Instant::now();
        limiter.record(100).await; // 50 ms
        limiter.record(100).await; // 累計 100 ms
        assert!(start.elapsed() >= std::time::Duration::from_millis(90));
    }

    #[tokio::test]
    async fn rate_limiter_without_limit_does_not_wait() {
        let limiter = RateLimiter::new(0);
        let start = Instant::now();
        limiter.record(1_000_000).await;
        assert!(start.elapsed() < std::time::Duration::from_millis(50));
    }
}
