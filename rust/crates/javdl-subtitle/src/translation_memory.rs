//! 翻譯記憶：同一段原文＋語言＋引擎版本只送一次模型（對照原版
//! `subtitle_engine._translation_memory_*`）。
//!
//! 原版用 SQLite；我們用自己的 JSON 格式（ADR-005），鍵的語意相同：
//! 引擎版本、來源語言、目標語言、原文。寫入採 `.part` 後原子替換。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// 目前記憶檔的格式版本。
const MEMORY_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct MemoryFile {
    version: u32,
    /// 複合鍵（以 `\u{0}` 分隔）→ 譯文。
    entries: BTreeMap<String, String>,
}

impl Default for MemoryFile {
    fn default() -> Self {
        Self {
            version: MEMORY_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

/// 組合鍵：版本＋來源＋目標＋原文。
fn entry_key(engine_version: &str, source: &str, target: &str, text: &str) -> String {
    format!("{engine_version}\u{0}{source}\u{0}{target}\u{0}{text}")
}

/// 檔案式翻譯記憶（行程內共享，寫入時整檔原子更新）。
#[derive(Debug)]
pub struct TranslationMemory {
    path: PathBuf,
    entries: Mutex<BTreeMap<String, String>>,
}

impl TranslationMemory {
    /// 開啟（不存在就當空白）；格式錯誤的舊檔視為空白，不讓翻譯失敗。
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<MemoryFile>(&text).ok())
            .filter(|file| file.version == MEMORY_VERSION)
            .map(|file| file.entries)
            .unwrap_or_default();
        Self {
            path,
            entries: Mutex::new(entries),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 查詢一批原文的既有譯文。
    pub fn lookup(
        &self,
        texts: &[String],
        source: &str,
        target: &str,
        engine_version: &str,
    ) -> BTreeMap<String, String> {
        let entries = self.lock();
        let mut hits = BTreeMap::new();
        for text in texts {
            let key = entry_key(engine_version, source, target, text);
            if let Some(translated) = entries.get(&key) {
                hits.insert(text.clone(), translated.clone());
            }
        }
        hits
    }

    /// 記住新的譯文並寫回檔案。
    pub fn store(
        &self,
        pairs: &BTreeMap<String, String>,
        source: &str,
        target: &str,
        engine_version: &str,
    ) -> std::io::Result<()> {
        if pairs.is_empty() {
            return Ok(());
        }
        let mut entries = self.lock();
        for (text, translated) in pairs {
            entries.insert(
                entry_key(engine_version, source, target, text),
                translated.clone(),
            );
        }
        save(&self.path, &entries)
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 原子寫入：先寫 `.part` 再替換。
fn save(path: &Path, entries: &BTreeMap<String, String>) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = MemoryFile {
        version: MEMORY_VERSION,
        entries: entries.clone(),
    };
    let json = serde_json::to_string(&file)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let part = path.with_extension("json.part");
    std::fs::write(&part, json)?;
    std::fs::rename(&part, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("javdl-tm-{}-{name}.json", std::process::id()))
    }

    #[test]
    fn stores_and_reloads_translations() {
        let path = temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        {
            let memory = TranslationMemory::open(&path);
            assert!(memory.is_empty());
            let mut pairs = BTreeMap::new();
            pairs.insert("こんにちは".to_owned(), "你好".to_owned());
            memory.store(&pairs, "ja", "zh-TW", "v1").unwrap();
            assert_eq!(memory.len(), 1);
            // 不同版本或語言不命中。
            let hits = memory.lookup(&["こんにちは".to_owned()], "ja", "zh-TW", "v1");
            assert_eq!(hits.get("こんにちは").map(String::as_str), Some("你好"));
            assert!(
                memory
                    .lookup(&["こんにちは".to_owned()], "ja", "zh-TW", "v2")
                    .is_empty()
            );
            assert!(
                memory
                    .lookup(&["こんにちは".to_owned()], "ja", "en", "v1")
                    .is_empty()
            );
        }
        // 重新開啟後仍在。
        let memory = TranslationMemory::open(&path);
        assert_eq!(memory.len(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corrupt_file_is_treated_as_empty() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "{not json").unwrap();
        let memory = TranslationMemory::open(&path);
        assert!(memory.is_empty());
        let _ = std::fs::remove_file(&path);
    }
}
