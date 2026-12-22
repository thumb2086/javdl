//! 觀看歷史：預覽過的影片（對照原版 view history）。
//!
//! 與下載歷史分開：append-only JSONL，只記網址、標題與時間。

use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 一筆觀看紀錄。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewEntry {
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
    /// Unix 秒數。
    pub viewed_at: u64,
}

/// 觀看歷史檔（`view-history.jsonl`）。
#[derive(Debug, Clone)]
pub struct ViewHistory {
    path: PathBuf,
}

impl ViewHistory {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 追加一筆；失敗只回錯誤，不影響預覽。
    pub fn record(&self, url: &str, title: Option<&str>) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let entry = ViewEntry {
            url: url.to_owned(),
            title: title.map(str::to_owned),
            viewed_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
        };
        let line = serde_json::to_string(&entry)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    /// 最近的紀錄（同一網址只留最新一筆，新的在前）。
    pub fn list(&self, limit: usize) -> Vec<ViewEntry> {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        let mut entries: Vec<ViewEntry> = Vec::new();
        // 由後往前讀：每個網址第一次出現就是最新那筆，結果自然是新的在前。
        for entry in text
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<ViewEntry>(line).ok())
        {
            if seen.insert(entry.url.clone()) {
                entries.push(entry);
            }
        }
        entries.truncate(limit);
        entries
    }

    pub fn clear(&self) -> std::io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_dedupes_and_clears() {
        let path = std::env::temp_dir().join(format!("javdl-view-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let history = ViewHistory::new(&path);

        history.record("https://a.example/1", Some("A")).unwrap();
        history.record("https://b.example/2", None).unwrap();
        history
            .record("https://a.example/1", Some("A 再看"))
            .unwrap();

        let entries = history.list(10);
        assert_eq!(entries.len(), 2);
        // 新的在前，且同一網址保留最新一筆。
        assert_eq!(entries[0].url, "https://a.example/1");
        assert_eq!(entries[0].title.as_deref(), Some("A 再看"));
        assert_eq!(entries[1].url, "https://b.example/2");
        assert_eq!(history.list(1).len(), 1);

        history.clear().unwrap();
        assert!(history.list(10).is_empty());
        // 檔案不存在時清除也要成功。
        history.clear().unwrap();
    }
}
