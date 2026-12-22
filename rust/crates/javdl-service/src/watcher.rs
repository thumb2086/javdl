//! 無人值守監控（Watcher）：定期掃列表頁、去重、把新影片排進下載佇列。
//!
//! 對照：
//! - `upstream/UAV-Downloader/src/uav_downloader/apps/watch.py`
//! - `upstream/FetchJAV_Public/jable_smalltool.py`
//!
//! 設計：狀態存成版本化 JSON；同一時間只允許一次掃描；已見過的影片以
//! 正規化 URL 記錄，避免同一部影片被重複下載。

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use url::Url;

use javdl_hls::ResolutionPreference;

use crate::browse::browse;
use crate::download::DownloadRequest;
use crate::jobs::JobManager;

pub const WATCH_VERSION: u32 = 1;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchTarget {
    pub id: String,
    pub listing_url: String,
    /// 檢查間隔（分鐘）。
    pub interval_minutes: u64,
    pub quality: String,
    pub enabled: bool,
    pub last_checked: u64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedWatch {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    targets: Vec<WatchTarget>,
    #[serde(default)]
    seen: BTreeSet<String>,
}

impl Default for PersistedWatch {
    fn default() -> Self {
        Self {
            version: WATCH_VERSION,
            targets: Vec::new(),
            seen: BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WatchReport {
    pub checked: usize,
    pub new_videos: usize,
    pub enqueued: Vec<String>,
    pub errors: Vec<String>,
}

/// 可 clone 的 Watcher；狀態由 Mutex 保護。
#[derive(Clone)]
pub struct Watcher {
    inner: Arc<Inner>,
}

struct Inner {
    state: StdMutex<PersistedWatch>,
    path: PathBuf,
    jobs: JobManager,
    running: AtomicBool,
}

impl Watcher {
    /// 載入狀態；檔案不存在就用空狀態。格式錯誤會回錯，不覆蓋原檔。
    pub fn load(path: PathBuf, jobs: JobManager) -> io::Result<Self> {
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<PersistedWatch>(&text).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("監控設定格式錯誤 {}: {error}", path.display()),
                )
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => PersistedWatch::default(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            inner: Arc::new(Inner {
                state: StdMutex::new(state),
                path,
                jobs,
                running: AtomicBool::new(false),
            }),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PersistedWatch> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn save(&self) -> io::Result<()> {
        let state = self.lock();
        if let Some(parent) = self.inner.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part = self.inner.path.with_extension("json.part");
        let encoded = serde_json::to_vec_pretty(&*state).map_err(io::Error::other)?;
        std::fs::write(&part, encoded)?;
        std::fs::rename(&part, &self.inner.path)
    }

    pub fn targets(&self) -> Vec<WatchTarget> {
        self.lock().targets.clone()
    }

    /// 新增監控目標；同一個列表網址只保留一筆。
    pub fn add_target(
        &self,
        listing_url: &Url,
        interval_minutes: u64,
        quality: &str,
    ) -> io::Result<WatchTarget> {
        let url = listing_url.to_string();
        let mut state = self.lock();
        if let Some(existing) = state
            .targets
            .iter()
            .find(|target| target.listing_url == url)
        {
            return Ok(existing.clone());
        }
        let next = state
            .targets
            .iter()
            .filter_map(|target| {
                target
                    .id
                    .strip_prefix("watch-")
                    .and_then(|number| number.parse::<u64>().ok())
            })
            .max()
            .unwrap_or(0)
            + 1;
        let target = WatchTarget {
            id: format!("watch-{next}"),
            listing_url: url,
            interval_minutes: interval_minutes.clamp(5, 168 * 60),
            quality: quality.to_owned(),
            enabled: true,
            last_checked: 0,
            last_error: None,
        };
        state.targets.push(target.clone());
        drop(state);
        self.save()?;
        Ok(target)
    }

    pub fn remove_target(&self, id: &str) -> io::Result<bool> {
        let removed = {
            let mut state = self.lock();
            let before = state.targets.len();
            state.targets.retain(|target| target.id != id);
            before != state.targets.len()
        };
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> io::Result<bool> {
        let changed = {
            let mut state = self.lock();
            let mut changed = false;
            for target in &mut state.targets {
                if target.id == id {
                    target.enabled = enabled;
                    changed = true;
                }
            }
            changed
        };
        if changed {
            self.save()?;
        }
        Ok(changed)
    }

    /// 到期且啟用的目標（純函式，可測試）。
    fn due_targets(state: &PersistedWatch, now: u64) -> Vec<WatchTarget> {
        state
            .targets
            .iter()
            .filter(|target| target.enabled)
            .filter(|target| {
                now.saturating_sub(target.last_checked)
                    >= target.interval_minutes.saturating_mul(60)
            })
            .cloned()
            .collect()
    }

    pub fn due(&self, now: u64) -> Vec<WatchTarget> {
        Self::due_targets(&self.lock(), now)
    }

    /// 掃描一輪（所有到期目標，或 `force` 時全部啟用目標）。
    ///
    /// 同一時間只允許一次；重入時回 `None`。
    pub async fn check_once(&self, force: bool) -> Option<WatchReport> {
        if self
            .inner
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return None;
        }
        let targets = if force {
            self.lock()
                .targets
                .iter()
                .filter(|target| target.enabled)
                .cloned()
                .collect::<Vec<_>>()
        } else {
            self.due(now_unix())
        };

        let mut report = WatchReport::default();
        for target in targets {
            report.checked += 1;
            let Ok(url) = Url::parse(&target.listing_url) else {
                continue;
            };
            match browse(self.inner.jobs.client(), &url).await {
                Ok(result) => {
                    let mut fresh = Vec::new();
                    {
                        let mut state = self.lock();
                        for item in result.items {
                            let key = item.url.to_string();
                            if state.seen.insert(key) {
                                fresh.push(item);
                            }
                        }
                    }
                    for item in fresh {
                        report.new_videos += 1;
                        let request = DownloadRequest {
                            url: item.url,
                            output: self.inner.jobs.output_root().to_path_buf(),
                            name: None,
                            workers: 4,
                            quality: ResolutionPreference::parse(&target.quality),
                        };
                        report.enqueued.push(self.inner.jobs.enqueue(request));
                    }
                    let mut state = self.lock();
                    if let Some(stored) = state
                        .targets
                        .iter_mut()
                        .find(|stored| stored.id == target.id)
                    {
                        stored.last_checked = now_unix();
                        stored.last_error = None;
                    }
                }
                Err(error) => {
                    let message = format!("{}: {error}", target.listing_url);
                    report.errors.push(message.clone());
                    let mut state = self.lock();
                    if let Some(stored) = state
                        .targets
                        .iter_mut()
                        .find(|stored| stored.id == target.id)
                    {
                        stored.last_checked = now_unix();
                        stored.last_error = Some(message);
                    }
                }
            }
        }
        if let Err(error) = self.save() {
            report.errors.push(format!("儲存監控狀態失敗: {error}"));
        }
        self.inner.running.store(false, Ordering::SeqCst);
        Some(report)
    }

    /// 背景迴圈：每 60 秒檢查一次到期目標。
    pub async fn run(self) {
        loop {
            let _ = self.check_once(false).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    /// 在目前 runtime 上啟動背景迴圈。
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.run())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_directory(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn manager() -> JobManager {
        let client = javdl_http::HttpClient::new(javdl_http::ClientOptions::default()).unwrap();
        JobManager::new(client, "target/test-tmp/watch-downloads")
    }

    #[test]
    fn persists_targets() {
        let path = test_directory("watch-persist").join("watch.json");
        let watcher = Watcher::load(path.clone(), manager()).unwrap();
        let url = Url::parse("https://jable.tv/latest-updates/").unwrap();
        let target = watcher.add_target(&url, 30, "720").unwrap();
        assert_eq!(target.interval_minutes, 30);

        // 重複加入同一個網址不會多一筆。
        let again = watcher.add_target(&url, 60, "1080").unwrap();
        assert_eq!(again.id, target.id);
        assert_eq!(again.interval_minutes, 30);

        let reloaded = Watcher::load(path, manager()).unwrap();
        assert_eq!(reloaded.targets().len(), 1);
        assert!(reloaded.remove_target(&target.id).unwrap());
        assert!(reloaded.targets().is_empty());
    }

    #[test]
    fn due_targets_follow_interval() {
        let path = test_directory("watch-due").join("watch.json");
        let watcher = Watcher::load(path, manager()).unwrap();
        watcher
            .add_target(&Url::parse("https://jable.tv/hot/").unwrap(), 10, "highest")
            .unwrap();

        // last_checked = 0，尚未到期（interval 10 分鐘）。
        assert!(watcher.due(100).is_empty());
        assert_eq!(watcher.due(600).len(), 1);
        assert_eq!(watcher.due(601).len(), 1);
    }

    #[test]
    fn clamps_interval() {
        let path = test_directory("watch-clamp").join("watch.json");
        let watcher = Watcher::load(path, manager()).unwrap();
        let target = watcher
            .add_target(&Url::parse("https://jable.tv/hot/").unwrap(), 1, "highest")
            .unwrap();
        assert_eq!(target.interval_minutes, 5);
    }
}
