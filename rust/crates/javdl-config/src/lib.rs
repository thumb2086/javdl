//! 應用程式設定。
//!
//! ADR-005：這是我們自己的格式，不沿用舊 Python 設定檔。
//! - 版本化 JSON（`version`）。
//! - 寫入 `.part` 後原子替換。
//! - 讀到不存在的檔案就用預設值；格式錯誤要明確報錯，不要默默覆蓋。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_VERSION: u32 = 1;

/// 畫質偏好的合法值（與 `javdl-hls::ResolutionPreference` 一致）。
pub const QUALITY_VALUES: &[&str] = &["highest", "lowest", "1080", "720", "480", "360"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    /// 下載根目錄。
    pub output_root: PathBuf,
    /// 同時下載的分段數。
    pub workers: usize,
    /// 同時執行的下載工作數（1–32）。
    pub concurrent_jobs: usize,
    /// 檔名模式：`full`（番號＋標題）或 `code-only`（只留番號）。
    pub filename_mode: String,
    /// 預設畫質偏好。
    pub quality: String,
    /// 代理網址；`None` 表示直連。
    pub proxy: Option<String>,
    /// 代理模式：`manual`（用 `proxy`）、`system`（Windows 系統代理）或 `direct`。
    pub proxy_mode: String,
    /// 每個 host 的 Cloudflare clearance 覆寫。
    pub cf_overrides: BTreeMap<String, CfOverride>,
    /// 自動更新的檢查位址（GitHub Releases 的 `latest.json`）。
    pub update_endpoint: Option<String>,
    /// 下載速度上限（KB/s）；0 表示不限。
    pub speed_limit_kbps: u64,
    /// 本機服務 API 的 bearer token（桌面 App 第一次啟動時自動產生）。
    pub service_token: Option<String>,
    pub subtitle: SubtitleConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            output_root: default_output_root(),
            workers: 4,
            concurrent_jobs: 2,
            filename_mode: "full".to_owned(),
            quality: "highest".to_owned(),
            proxy: None,
            proxy_mode: "manual".to_owned(),
            cf_overrides: BTreeMap::new(),
            update_endpoint: None,
            speed_limit_kbps: 0,
            service_token: None,
            subtitle: SubtitleConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CfOverride {
    /// `cf_clearance` 的值或完整 Cookie header。
    pub cookie: String,
    /// 取得 cookie 時的 User-Agent；必須成對使用。
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubtitleConfig {
    pub enabled: bool,
    /// 要產生的語言，例如 `ja`、`en`、`zh-TW`。
    pub languages: Vec<String>,
    /// `local`（本機模型）或 `llm`。
    pub translation: String,
    /// LLM 翻譯供應商（openai、anthropic、gemini、deepseek、ollama、openai-compatible）。
    pub translation_provider: String,
    /// LLM 翻譯模型；空字串表示用供應商預設。
    pub translation_model: String,
    /// 翻譯目標語言，例如 `zh-TW`。
    pub translation_target: String,
}

/// 可用的 LLM 供應商識別字（與 `javdl-subtitle` 的 `LlmProvider::id` 一致）。
pub const LLM_PROVIDERS: &[&str] = &[
    "openai",
    "anthropic",
    "gemini",
    "deepseek",
    "ollama",
    "openai-compatible",
];

impl Default for SubtitleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            languages: vec!["ja".to_owned()],
            translation: "local".to_owned(),
            translation_provider: "openai".to_owned(),
            translation_model: String::new(),
            translation_target: "zh-TW".to_owned(),
        }
    }
}

/// 預設下載根目錄：使用者的 Downloads\javdl。
pub fn default_output_root() -> PathBuf {
    dirs::download_dir()
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("javdl")
}

/// `%APPDATA%\javdl\config.json`。
pub fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("javdl")
        .join("config.json")
}

/// `%APPDATA%\javdl\queue.json`：未完成的下載佇列。
pub fn queue_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("javdl")
        .join("queue.json")
}

impl AppConfig {
    /// 讀取設定。檔案不存在時回傳預設值。
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("設定檔格式錯誤 {}: {error}", path.display()),
                )
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// 正規化：版本、workers 範圍、畫質白名單。
    pub fn normalized(mut self) -> Self {
        self.version = CONFIG_VERSION;
        self.workers = self.workers.clamp(1, 16);
        self.concurrent_jobs = self.concurrent_jobs.clamp(1, 32);
        if !matches!(self.proxy_mode.as_str(), "manual" | "system" | "direct") {
            self.proxy_mode = "manual".to_owned();
        }
        if !matches!(self.filename_mode.as_str(), "full" | "code-only") {
            self.filename_mode = "full".to_owned();
        }
        self.speed_limit_kbps = self.speed_limit_kbps.min(1_000_000);
        if !QUALITY_VALUES.contains(&self.quality.as_str()) {
            self.quality = "highest".to_owned();
        }
        self.subtitle
            .languages
            .retain(|language| !language.trim().is_empty() && language.len() <= 16);
        if self.subtitle.languages.is_empty() {
            self.subtitle.languages.push("ja".to_owned());
        }
        if self.subtitle.translation != "local" && self.subtitle.translation != "llm" {
            self.subtitle.translation = "local".to_owned();
        }
        if !LLM_PROVIDERS.contains(&self.subtitle.translation_provider.as_str()) {
            self.subtitle.translation_provider = "openai".to_owned();
        }
        if self.subtitle.translation_target.trim().is_empty()
            || self.subtitle.translation_target.len() > 16
        {
            self.subtitle.translation_target = "zh-TW".to_owned();
        }
        if let Some(endpoint) = &self.update_endpoint {
            let trimmed = endpoint.trim();
            self.update_endpoint = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        self
    }

    /// 原子寫入：`.json.part` → rename。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let part = path.with_extension("json.part");
        let encoded = serde_json::to_vec_pretty(self)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        fs::write(&part, encoded)?;
        fs::rename(&part, path)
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
    fn round_trips_through_disk() {
        let path = test_directory("config-roundtrip").join("config.json");
        let config = AppConfig {
            workers: 8,
            quality: "720".to_owned(),
            ..AppConfig::default()
        };
        config.save(&path).unwrap();
        assert_eq!(AppConfig::load(&path).unwrap(), config);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let path = test_directory("config-missing").join("config.json");
        assert_eq!(AppConfig::load(&path).unwrap(), AppConfig::default());
    }

    #[test]
    fn invalid_json_is_an_error() {
        let path = test_directory("config-invalid").join("config.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(AppConfig::load(&path).is_err());
    }

    #[test]
    fn normalizes_out_of_range_values() {
        let config = AppConfig {
            workers: 999,
            concurrent_jobs: 99,
            quality: "4k".to_owned(),
            proxy_mode: "weird".to_owned(),
            subtitle: SubtitleConfig {
                enabled: true,
                languages: vec![],
                translation: "bogus".to_owned(),
                translation_provider: "nonsense".to_owned(),
                translation_model: String::new(),
                translation_target: String::new(),
            },
            ..AppConfig::default()
        }
        .normalized();
        assert_eq!(config.workers, 16);
        assert_eq!(config.concurrent_jobs, 32);
        assert_eq!(config.quality, "highest");
        assert_eq!(config.proxy_mode, "manual");
        assert_eq!(config.subtitle.languages, vec!["ja".to_owned()]);
        assert_eq!(config.subtitle.translation, "local");
        assert_eq!(config.subtitle.translation_provider, "openai");
        assert_eq!(config.subtitle.translation_target, "zh-TW");
        assert_eq!(config.version, CONFIG_VERSION);
    }

    #[test]
    fn default_output_root_is_under_downloads() {
        assert!(default_output_root().ends_with("javdl"));
    }
}
