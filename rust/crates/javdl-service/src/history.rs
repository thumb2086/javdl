//! 下載歷史：一行一個 JSON 的 append-only 檔案。
//!
//! 設計原則：
//! - 只附加，不重寫；壞掉的行跳過，不讓整個歷史消失。
//! - 不記錄任何 token、Cookie 或金鑰。

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub url: String,
    /// `completed`、`failed` 或 `cancelled`。
    pub state: String,
    pub output: Option<String>,
    pub bytes: u64,
    pub segments: usize,
    /// Unix 秒。
    pub finished_at: u64,
}

impl HistoryEntry {
    pub fn new(
        id: impl Into<String>,
        url: impl Into<String>,
        state: impl Into<String>,
        output: Option<String>,
        bytes: u64,
        segments: usize,
    ) -> Self {
        Self {
            id: id.into(),
            url: url.into(),
            state: state.into(),
            output,
            bytes,
            segments,
            finished_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone)]
pub struct History {
    path: PathBuf,
}

impl History {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, entry: &HistoryEntry) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        serde_json::to_writer(&mut file, entry).map_err(io::Error::other)?;
        file.write_all(b"\n")?;
        Ok(())
    }

    /// 由舊到新。格式錯誤的行會被跳過。
    pub fn list(&self) -> io::Result<Vec<HistoryEntry>> {
        match fs::File::open(&self.path) {
            Ok(file) => Ok(BufReader::new(file)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str(&line).ok())
                .collect()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_directory(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn appends_and_lists_entries() {
        let history = History::new(test_directory("history").join("history.jsonl"));
        assert!(history.list().unwrap().is_empty());

        history
            .append(&HistoryEntry::new(
                "job-1",
                "https://x/1",
                "completed",
                None,
                10,
                1,
            ))
            .unwrap();
        history
            .append(&HistoryEntry::new(
                "job-2",
                "https://x/2",
                "failed",
                None,
                0,
                0,
            ))
            .unwrap();

        let entries = history.list().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "job-1");
        assert_eq!(entries[1].state, "failed");

        history.clear().unwrap();
        assert!(history.list().unwrap().is_empty());
    }

    #[test]
    fn skips_corrupt_lines() {
        let path = test_directory("history-corrupt").join("history.jsonl");
        fs::write(&path, "{ broken\n{\"id\":\"job-1\",\"url\":\"u\",\"state\":\"completed\",\"output\":null,\"bytes\":1,\"segments\":1,\"finished_at\":1}\n").unwrap();
        let entries = History::new(path).list().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "job-1");
    }
}
