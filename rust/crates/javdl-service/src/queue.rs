//! 下載佇列持久化：App 重啟後接續未完成的工作（對照原版 `download_queue.csv`）。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::download::DownloadRequest;

/// 佇列檔版本。
pub const QUEUE_VERSION: u32 = 1;

/// 一筆待續的下載。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedJob {
    pub id: String,
    pub url: String,
    /// 空字串代表使用預設輸出路徑。
    #[serde(default)]
    pub output: String,
    pub name: Option<String>,
    pub workers: usize,
    /// `ResolutionPreference::as_str` 的字串（highest／lowest／1080…）。
    pub quality: String,
}

/// 佇列檔內容。
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct QueueFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub jobs: Vec<PersistedJob>,
}

impl QueueFile {
    /// 讀取；檔案不存在或損壞時回傳空佇列（不讓壞檔擋住啟動）。
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                eprintln!("讀取下載佇列失敗（忽略）: {error}");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// 原子寫入：先寫暫存檔再改名，避免中斷時留下半截檔案。
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_vec_pretty(self)?;
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, content)?;
        std::fs::rename(&temp, path)
    }
}

/// 把請求轉成可持久化的形式。
pub fn request_to_persisted(id: &str, request: &DownloadRequest) -> PersistedJob {
    PersistedJob {
        id: id.to_owned(),
        url: request.url.to_string(),
        output: request.output.to_string_lossy().into_owned(),
        name: request.name.clone(),
        workers: request.workers,
        quality: request.quality.as_str(),
    }
}

/// 從持久化資料還原請求；網址無效時回傳 `None`。
pub fn persisted_to_request(job: &PersistedJob) -> Option<DownloadRequest> {
    Some(DownloadRequest {
        url: job.url.parse().ok()?,
        output: job.output.clone().into(),
        name: job.name.clone(),
        workers: job.workers,
        quality: javdl_hls::ResolutionPreference::parse(&job.quality),
    })
}
