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
    pub output: Option<String>,
    pub error: Option<String>,
}

/// 同時最多幾個下載工作（FetchJAV 的下載管理器也有限流）。
pub const DEFAULT_CONCURRENT_JOBS: usize = 2;

/// 下載資源上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobLimits {
    /// 同時執行的下載工作數。
    pub concurrent_jobs: usize,
    /// 跨工作共用的分段並發上限（對照原版 `BoundedSemaphore(8)`）。
    pub global_segments: usize,
    /// 全域速度上限（bytes/秒）；0 表示不限。
    pub speed_limit_bps: u64,
}

impl Default for JobLimits {
    fn default() -> Self {
        Self {
            concurrent_jobs: DEFAULT_CONCURRENT_JOBS,
            global_segments: 8,
            speed_limit_bps: 0,
        }
    }
}

struct Inner {
    client: HttpClient,
    output_root: PathBuf,
    history: Option<History>,
    limits: JobLimits,
    /// 限制同時執行的下載工作數。
    permits: Arc<Semaphore>,
    /// 跨工作共用的分段名額。
    segment_permits: Arc<Semaphore>,
    jobs: Mutex<HashMap<String, JobSnapshot>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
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
        Self {
            inner: Arc::new(Inner {
                client,
                output_root: output_root.into(),
                history,
                limits,
                permits: Arc::new(Semaphore::new(limits.concurrent_jobs.max(1))),
                segment_permits: Arc::new(Semaphore::new(limits.global_segments.max(1))),
                jobs: Mutex::new(HashMap::new()),
                cancels: Mutex::new(HashMap::new()),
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
        let cancel = Arc::new(AtomicBool::new(false));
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
                    output: None,
                    error: None,
                },
            );
            lock(&self.inner.cancels).insert(id.clone(), cancel.clone());
        }

        let inner = Arc::clone(&self.inner);
        let task_id = id.clone();
        let output_root = self.inner.output_root.clone();
        tokio::spawn(async move {
            // 等執行名額；等待期間維持 Queued，避免一次跑太多下載把機器拖慢。
            let Ok(_permit) = inner.permits.acquire().await else {
                return;
            };
            {
                let mut jobs = lock(&inner.jobs);
                if let Some(job) = jobs.get_mut(&task_id) {
                    job.state = JobState::Running;
                }
            }

            let progress_inner = Arc::clone(&inner);
            let progress_id = task_id.clone();
            let on_progress = move |progress: Progress| {
                let mut jobs = lock(&progress_inner.jobs);
                if let Some(job) = jobs.get_mut(&progress_id) {
                    job.completed = progress.completed;
                    job.total = progress.total;
                }
            };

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
            lock(&inner.cancels).remove(&task_id);
        });
        id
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
}
