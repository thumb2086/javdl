//! 書籤（收藏）：一部影片一筆，以正規化 URL 去重。
//!
//! 儲存格式：版本化 JSON 陣列，寫入 `.part` 後原子替換。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub cover: Option<String>,
    /// Unix 秒。
    pub added_at: u64,
}

impl Bookmark {
    pub fn new(url: impl Into<String>, title: impl Into<String>, cover: Option<String>) -> Self {
        Self {
            url: url.into(),
            title: title.into(),
            cover,
            added_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Bookmarks {
    path: PathBuf,
}

impl Bookmarks {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 由舊到新（依加入時間）。檔案不存在回空清單；格式錯誤明確報錯。
    pub fn list(&self) -> io::Result<Vec<Bookmark>> {
        match fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("書籤檔格式錯誤 {}: {error}", self.path.display()),
                )
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// 加入一筆；相同 URL 已存在時回 `false`。
    pub fn add(&self, bookmark: Bookmark) -> io::Result<bool> {
        let mut items = self.list()?;
        if items.iter().any(|existing| existing.url == bookmark.url) {
            return Ok(false);
        }
        items.push(bookmark);
        self.save(&items)?;
        Ok(true)
    }

    pub fn remove(&self, url: &str) -> io::Result<bool> {
        let mut items = self.list()?;
        let before = items.len();
        items.retain(|item| item.url != url);
        if items.len() == before {
            return Ok(false);
        }
        self.save(&items)?;
        Ok(true)
    }

    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn save(&self, items: &[Bookmark]) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let part = self.path.with_extension("json.part");
        let encoded = serde_json::to_vec_pretty(items).map_err(io::Error::other)?;
        fs::write(&part, encoded)?;
        fs::rename(&part, &self.path)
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
    fn adds_lists_and_removes() {
        let bookmarks = Bookmarks::new(test_directory("bookmarks").join("bookmarks.json"));
        assert!(bookmarks.list().unwrap().is_empty());

        assert!(
            bookmarks
                .add(Bookmark::new("https://x/1", "第一", None))
                .unwrap()
        );
        // 相同 URL 不重複。
        assert!(
            !bookmarks
                .add(Bookmark::new("https://x/1", "第一", None))
                .unwrap()
        );
        bookmarks
            .add(Bookmark::new(
                "https://x/2",
                "第二",
                Some("https://img/2.jpg".to_owned()),
            ))
            .unwrap();

        let items = bookmarks.list().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].cover.as_deref(), Some("https://img/2.jpg"));

        assert!(bookmarks.remove("https://x/1").unwrap());
        assert!(!bookmarks.remove("https://x/1").unwrap());
        assert_eq!(bookmarks.list().unwrap().len(), 1);
    }

    #[test]
    fn invalid_json_is_an_error() {
        let path = test_directory("bookmarks-invalid").join("bookmarks.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(Bookmarks::new(path).list().is_err());
    }
}
