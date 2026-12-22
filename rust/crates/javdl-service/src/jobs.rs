//! 背景下載工作管理：MCP 與 GUI 共用的單一進入點。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::Semaphore;

use javdl_download::engine::Progress;
use javdl_http::HttpClient;

use crate::download::{DownloadOutcome, DownloadRequest, download};
use crate::history::{History, HistoryEntry};
use crate::queue::{QUEUE_VERSION, QueueFile, persisted_to_request, request_to_persisted};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Completed => "completed",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
        }
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct JobSnapshot {
    pub id: String,
    pub url: String,
    pub state: JobState,
    pub completed: usize,
    pub total: usize,
    pub bytes: u64,
    /// 目前速度（bytes/秒）；沒有在跑時為 0。
    pub speed_bps: f64,
    pub output: Option<String>,
    pub error: Option<String>,
}

/// 同時最多幾個下載工作（FetchJAV 的下載管理器也有限流）。
pub const DEFAULT_CONCURRENT_JOBS: usize = 2;

/// 下載資源上限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobLimits {
    /// 同時執行的下載工作數。
    pub concurrent_jobs: usize,
    /// 跨工作共用的分段並發上限（對照原版 `BoundedSemaphore(8)`）。
    pub global_segments: usize,
    /// 全域速度上限（bytes/秒）；0 表示不限。
    pub speed_limit_bps: u64,
    /// 檔名模式：`full` 或 `code-only`。
    pub filename_mode: String,
}

impl Default for JobLimits {
    fn default() -> Self {
        Self {
            concurrent_jobs: DEFAULT_CONCURRENT_JOBS,
            global_segments: 8,
            speed_limit_bps: 0,
            filename_mode: "full".to_owned(),
        }
    }
}

struct Inner {
    client: HttpClient,
    output_root: PathBuf,
    history: Option<History>,
    limits: JobLimits,
    /// 限制同時執行的下載工作數。
    permits: std::sync::RwLock<Arc<Semaphore>>,
    /// 跨工作共用的分段名額。
    segment_permits: Arc<Semaphore>,
    jobs: Mutex<HashMap<String, JobSnapshot>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// 每個工作的原始請求，供重試與佇列持久化。
    requests: Mutex<HashMap<String, DownloadRequest>>,
    /// 播放器入口解析器（桌面 App 注入 WebView 版；CLI／MCP 沒有）。
    embed_resolver: Mutex<Option<crate::download::EmbedResolver>>,
    /// 佇列持久化檔案；`None` 表示不持久化（測試或一次性執行）。
    queue_path: Mutex<Option<PathBuf>>,
    /// 跨工作共用的速率限制。
    rate_limiter: Arc<javdl_download::engine::RateLimiter>,
    next_id: AtomicU64,
}

/// 可 clone 的工作管理員；所有副本共用同一份狀態。
#[derive(Clone)]
pub struct JobManager {
    inner: Arc<Inner>,
}

impl JobManager {
    pub fn new(client: HttpClient, output_root: impl Into<PathBuf>) -> Self {
        Self::with_history(client, output_root, None)
    }

    pub fn with_history(
        client: HttpClient,
        output_root: impl Into<PathBuf>,
        history: Option<History>,
    ) -> Self {
        Self::with_limits(client, output_root, history, JobLimits::default())
    }

    /// 指定下載資源上限。
    pub fn with_limits(
        client: HttpClient,
        output_root: impl Into<PathBuf>,
        history: Option<History>,
        limits: JobLimits,
    ) -> Self {
        let concurrent = limits.concurrent_jobs.max(1);
        let segments = limits.global_segments.max(1);
        let speed_limit_bps = limits.speed_limit_bps;
        Self {
            inner: Arc::new(Inner {
                client,
                output_root: output_root.into(),
                history,
                limits,
                permits: std::sync::RwLock::new(Arc::new(Semaphore::new(concurrent))),
                segment_permits: Arc::new(Semaphore::new(segments)),
                jobs: Mutex::new(HashMap::new()),
                cancels: Mutex::new(HashMap::new()),
                requests: Mutex::new(HashMap::new()),
                embed_resolver: Mutex::new(None),
                queue_path: Mutex::new(None),
                rate_limiter: Arc::new(javdl_download::engine::RateLimiter::new(speed_limit_bps)),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    pub fn output_root(&self) -> &std::path::Path {
        &self.inner.output_root
    }

    /// 共用的 HTTP client（字幕、metadata 等服務也會用）。
    pub fn client(&self) -> &HttpClient {
        &self.inner.client
    }

    /// 排入一個下載工作，立刻回傳 job id。
    pub fn enqueue(&self, request: DownloadRequest) -> String {
        let id = format!("job-{}", self.inner.next_id.fetch_add(1, Ordering::Relaxed));
        {
            let mut jobs = lock(&self.inner.jobs);
            jobs.insert(
                id.clone(),
                JobSnapshot {
                    id: id.clone(),
                    url: request.url.to_string(),
                    state: JobState::Queued,
                    completed: 0,
                    total: 0,
                    bytes: 0,
                    speed_bps: 0.0,
                    output: None,
                    error: None,
                },
            );
        }
        lock(&self.inner.requests).insert(id.clone(), request.clone());
        self.persist_queue();
        self.spawn_job(id.clone(), request);
        id
    }

    /// 為一個已記錄的工作啟動背景任務（新工作或重啟後續傳）。
    fn spawn_job(&self, id: String, request: DownloadRequest) {
        let cancel = Arc::new(AtomicBool::new(false));
        lock(&self.inner.cancels).insert(id.clone(), Arc::clone(&cancel));

        let inner = Arc::clone(&self.inner);
        let task_id = id;
        let output_root = self.inner.output_root.clone();
        tokio::spawn(async move {
            // 等執行名額；等待期間維持 Queued，避免一次跑太多下載把機器拖慢。
            let permits = {
                let guard = inner
                    .permits
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                Arc::clone(&guard)
            };
            let Ok(_permit) = permits.acquire().await else {
                return;
            };
            {
                let mut jobs = lock(&inner.jobs);
                if let Some(job) = jobs.get_mut(&task_id) {
                    job.state = JobState::Running;
                }
            }
            persist(&inner);

            let progress_inner = Arc::clone(&inner);
            let progress_id = task_id.clone();
            let on_progress = move |progress: Progress| {
                let mut jobs = lock(&progress_inner.jobs);
                if let Some(job) = jobs.get_mut(&progress_id) {
                    job.completed = progress.completed;
                    job.speed_bps = progress.bytes_per_second;
                    job.total = progress.total;
                }
            };

            let embed_resolver = inner
                .embed_resolver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let mut request = request;
            if request.output.as_os_str().is_empty() {
                request.output = output_root;
            }
            let result = download(
                &inner.client,
                &request,
                &cancel,
                &crate::download::DownloadContext {
                    global_segments: Some(inner.segment_permits.clone()),
                    speed_limit_bps: inner.limits.speed_limit_bps,
                    rate_limiter: Some(inner.rate_limiter.clone()),
                    embed_resolver,
                    filename_mode: inner.limits.filename_mode.clone(),
                },
                on_progress,
            )
            .await;

            let mut jobs = lock(&inner.jobs);
            if let Some(job) = jobs.get_mut(&task_id) {
                match result {
                    Ok(DownloadOutcome {
                        path,
                        segments,
                        bytes,
                    }) => {
                        job.state = JobState::Completed;
                        job.completed = segments;
                        job.total = segments;
                        job.bytes = bytes;
                        job.output = Some(path.to_string_lossy().into_owned());
                    }
                    Err(error) => {
                        if cancel.load(Ordering::Relaxed) {
                            job.state = JobState::Cancelled;
                        } else {
                            job.state = JobState::Failed;
                            job.error = Some(error.to_string());
                        }
                    }
                }
                job.speed_bps = 0.0;
                if let Some(history) = &inner.history {
                    let entry = HistoryEntry::new(
                        task_id.clone(),
                        job.url.clone(),
                        job.state.as_str(),
                        job.output.clone(),
                        job.bytes,
                        job.total,
                    );
                    if let Err(error) = history.append(&entry) {
                        eprintln!("寫入下載歷史失敗: {error}");
                    }
                }
            }
            drop(jobs);
            lock(&inner.cancels).remove(&task_id);
            persist(&inner);
        });
    }

    /// 指定佇列檔並載入上次未完成的工作；回傳載入數量。
    ///
    /// 之後要在 tokio runtime 內呼叫 [`JobManager::resume_queue`] 才會真正重新下載。
    pub fn attach_queue(&self, path: impl Into<PathBuf>) -> usize {
        let path = path.into();
        *lock(&self.inner.queue_path) = Some(path.clone());
        let file = QueueFile::load(&path);
        let mut restored = 0;
        for persisted in file.jobs {
            let Some(request) = persisted_to_request(&persisted) else {
                continue;
            };
            {
                let mut jobs = lock(&self.inner.jobs);
                if jobs.contains_key(&persisted.id) {
                    continue;
                }
                jobs.insert(
                    persisted.id.clone(),
                    JobSnapshot {
                        id: persisted.id.clone(),
                        url: request.url.to_string(),
                        state: JobState::Queued,
                        completed: 0,
                        total: 0,
                        bytes: 0,
                        speed_bps: 0.0,
                        output: None,
                        error: None,
                    },
                );
            }
            lock(&self.inner.requests).insert(persisted.id.clone(), request);
            if let Some(number) = persisted
                .id
                .strip_prefix("job-")
                .and_then(|number| number.parse::<u64>().ok())
            {
                let next = number + 1;
                self.inner.next_id.fetch_max(next, Ordering::Relaxed);
            }
            restored += 1;
        }
        restored
    }

    /// 為載入的待續工作啟動背景任務；回傳啟動數量。
    pub fn resume_queue(&self) -> usize {
        let queued: Vec<String> = {
            let jobs = lock(&self.inner.jobs);
            jobs.values()
                .filter(|job| job.state == JobState::Queued)
                .map(|job| job.id.clone())
                .collect()
        };
        let mut started = 0;
        for id in queued {
            let request = lock(&self.inner.requests).get(&id).cloned();
            if let Some(request) = request {
                self.spawn_job(id, request);
                started += 1;
            }
        }
        started
    }

    /// 重新排入失敗或已取消的工作（沿用相同請求，產生新的 job id）。
    pub fn retry(&self, id: &str) -> Option<String> {
        let retryable = {
            let jobs = lock(&self.inner.jobs);
            jobs.get(id)
                .is_some_and(|job| matches!(job.state, JobState::Failed | JobState::Cancelled))
        };
        if !retryable {
            return None;
        }
        let request = lock(&self.inner.requests).get(id).cloned()?;
        lock(&self.inner.jobs).remove(id);
        lock(&self.inner.cancels).remove(id);
        lock(&self.inner.requests).remove(id);
        Some(self.enqueue(request))
    }

    /// 移除一個已結束的工作（進行中的請先取消）。
    pub fn remove(&self, id: &str) -> bool {
        {
            let jobs = lock(&self.inner.jobs);
            match jobs.get(id) {
                Some(job) if matches!(job.state, JobState::Queued | JobState::Running) => {
                    return false;
                }
                Some(_) => {}
                None => return false,
            }
        }
        lock(&self.inner.jobs).remove(id);
        lock(&self.inner.cancels).remove(id);
        lock(&self.inner.requests).remove(id);
        self.persist_queue();
        true
    }

    /// 請求取消所有未完成的工作；回傳數量。
    pub fn cancel_all(&self) -> usize {
        let cancels = lock(&self.inner.cancels);
        for flag in cancels.values() {
            flag.store(true, Ordering::Relaxed);
        }
        cancels.len()
    }

    /// 清除已完成、失敗與取消的工作；回傳清除數量。
    pub fn clear_finished(&self) -> usize {
        let finished: Vec<String> = {
            let jobs = lock(&self.inner.jobs);
            jobs.values()
                .filter(|job| {
                    matches!(
                        job.state,
                        JobState::Completed | JobState::Failed | JobState::Cancelled
                    )
                })
                .map(|job| job.id.clone())
                .collect()
        };
        for id in &finished {
            lock(&self.inner.jobs).remove(id);
            lock(&self.inner.cancels).remove(id);
            lock(&self.inner.requests).remove(id);
        }
        self.persist_queue();
        finished.len()
    }

    /// 設定播放器入口解析器（之後開始的工作就會用它）。
    pub fn set_embed_resolver(&self, resolver: Option<crate::download::EmbedResolver>) {
        *self
            .inner
            .embed_resolver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = resolver;
    }

    /// 目前的播放器入口解析器。
    pub fn embed_resolver(&self) -> Option<crate::download::EmbedResolver> {
        self.inner
            .embed_resolver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 調整同時執行的下載工作數（1–32；之後開始的工作立即套用）。
    pub fn set_concurrent_jobs(&self, concurrent: usize) {
        let concurrent = concurrent.clamp(1, 32);
        let mut guard = self
            .inner
            .permits
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Arc::new(Semaphore::new(concurrent));
    }

    fn persist_queue(&self) {
        persist(&self.inner);
    }

    pub fn status(&self, id: &str) -> Option<JobSnapshot> {
        lock(&self.inner.jobs).get(id).cloned()
    }

    pub fn list(&self) -> Vec<JobSnapshot> {
        let mut jobs: Vec<JobSnapshot> = lock(&self.inner.jobs).values().cloned().collect();
        jobs.sort_by(|a, b| a.id.cmp(&b.id));
        jobs
    }

    /// 請求取消。實際停止在下一個分段邊界。
    pub fn cancel(&self, id: &str) -> bool {
        let cancels = lock(&self.inner.cancels);
        match cancels.get(id) {
            Some(flag) => {
                flag.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// 下載歷史（由舊到新）。
    pub fn history(&self) -> Vec<HistoryEntry> {
        self.inner
            .history
            .as_ref()
            .map(|history| history.list().unwrap_or_default())
            .unwrap_or_default()
    }

    pub fn clear_history(&self) -> std::io::Result<()> {
        match &self.inner.history {
            Some(history) => history.clear(),
            None => Ok(()),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 把尚未完成的工作寫回佇列檔（沒有指定檔案時什麼都不做）。
fn persist(inner: &Inner) {
    let Some(path) = lock(&inner.queue_path).clone() else {
        return;
    };
    let outstanding: Vec<(String, JobState)> = {
        let jobs = lock(&inner.jobs);
        jobs.values()
            .map(|job| (job.id.clone(), job.state))
            .collect()
    };
    let requests = {
        let requests = lock(&inner.requests);
        requests.clone()
    };
    let mut jobs: Vec<crate::queue::PersistedJob> = outstanding
        .into_iter()
        .filter(|(_, state)| matches!(state, JobState::Queued | JobState::Running))
        .filter_map(|(id, _)| {
            requests
                .get(&id)
                .map(|request| request_to_persisted(&id, request))
        })
        .collect();
    jobs.sort_by(|a, b| a.id.cmp(&b.id));
    let queue = QueueFile {
        version: QUEUE_VERSION,
        jobs,
    };
    if let Err(error) = queue.save(&path) {
        eprintln!("儲存下載佇列失敗: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use javdl_hls::ResolutionPreference;
    use url::Url;

    #[tokio::test]
    async fn enqueue_and_cancel_track_state() {
        let client = HttpClient::new(javdl_http::ClientOptions::default()).unwrap();
        let manager = JobManager::new(client, "target/test-tmp/jobs");
        let request = DownloadRequest {
            url: Url::parse("https://example.com/video.m3u8").unwrap(),
            output: PathBuf::new(),
            name: None,
            workers: 1,
            quality: ResolutionPreference::Highest,
        };
        let id = manager.enqueue(request);
        assert!(manager.status(&id).is_some());
        assert!(manager.cancel(&id));
        assert!(!manager.cancel("job-999"));
    }

    #[test]
    fn queue_file_roundtrip() {
        let file = QueueFile {
            version: QUEUE_VERSION,
            jobs: vec![crate::queue::PersistedJob {
                id: "job-7".to_owned(),
                url: "https://example.com/a.m3u8".to_owned(),
                output: String::new(),
                name: Some("測試".to_owned()),
                workers: 4,
                quality: "720".to_owned(),
            }],
        };
        let path = std::env::temp_dir().join(format!("javdl-queue-{}.json", std::process::id()));
        file.save(&path).unwrap();
        let loaded = QueueFile::load(&path);
        assert_eq!(loaded.jobs.len(), 1);
        assert_eq!(loaded.jobs[0].id, "job-7");
        let request = persisted_to_request(&loaded.jobs[0]).unwrap();
        assert_eq!(request.workers, 4);
        assert_eq!(request.quality, ResolutionPreference::Target(720));
        assert!(request.output.as_os_str().is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn attach_queue_restores_pending_jobs() {
        let client = HttpClient::new(javdl_http::ClientOptions::default()).unwrap();
        let path = std::env::temp_dir().join(format!("javdl-attach-{}.json", std::process::id()));
        QueueFile {
            version: QUEUE_VERSION,
            jobs: vec![crate::queue::PersistedJob {
                id: "job-7".to_owned(),
                url: "https://example.com/a.m3u8".to_owned(),
                output: String::new(),
                name: None,
                workers: 2,
                quality: "highest".to_owned(),
            }],
        }
        .save(&path)
        .unwrap();

        let manager = JobManager::new(client, "target/test-tmp/jobs");
        assert_eq!(manager.attach_queue(&path), 1);
        let jobs = manager.list();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "job-7");
        assert_eq!(jobs[0].state, JobState::Queued);
        // 未完成的工作不能直接移除。
        assert!(!manager.remove("job-7"));
        // 重試只適用於失敗或取消的工作。
        assert!(manager.retry("job-7").is_none());
        let _ = std::fs::remove_file(&path);
    }
}
