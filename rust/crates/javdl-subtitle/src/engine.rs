//! 字幕流程協調。
//!
//! 對照：
//! - `upstream/UAV-Downloader/src/uav_downloader/subtitles/engine.py`
//! - `upstream/FetchJAV_Public/subtitle/manager.py`
//!
//! ASR（語音辨識）與本機翻譯引擎尚未接上；目前可用的路徑是
//! 線上字幕庫 + LLM 翻譯。

use std::fmt;
use std::path::{Path, PathBuf};

use javdl_http::HttpClient;

use crate::domain::{
    Cue, SubtitleTrack, WriteOptions, decode_subtitle_bytes, postprocess_english,
    postprocess_taiwan,
};
use crate::llm::{HttpTransport, LanguagePair, LlmSettings, TranslateHooks, translate_cues};
use crate::providers::{Provider, SubtitlePayload, default_providers, find_provider, search_all};

// ── 錯誤 ────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum EngineError {
    /// 沒有任何字幕，且可能伴隨 provider 失敗。
    NoResults {
        failures: Vec<String>,
    },
    Provider(String),
    Decode(String),
    Parse(String),
    Llm(String),
    Io(std::io::Error),
    /// 這個功能還需要原生 ASR 引擎。
    AsrUnavailable,
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::NoResults { failures } if failures.is_empty() => {
                write!(f, "找不到字幕")
            }
            EngineError::NoResults { failures } => {
                write!(f, "找不到字幕；查詢失敗: {}", failures.join("; "))
            }
            EngineError::Provider(message) => write!(f, "字幕庫錯誤: {message}"),
            EngineError::Decode(message) => write!(f, "字幕解碼失敗: {message}"),
            EngineError::Parse(message) => write!(f, "字幕解析失敗: {message}"),
            EngineError::Llm(message) => write!(f, "LLM 翻譯失敗: {message}"),
            EngineError::Io(error) => write!(f, "檔案操作失敗: {error}"),
            EngineError::AsrUnavailable => {
                write!(f, "語音辨識引擎尚未移植（需要 sherpa-onnx／whisper）")
            }
        }
    }
}

impl std::error::Error for EngineError {}

impl From<std::io::Error> for EngineError {
    fn from(error: std::io::Error) -> Self {
        EngineError::Io(error)
    }
}

impl From<crate::domain::SubtitleError> for EngineError {
    fn from(error: crate::domain::SubtitleError) -> Self {
        EngineError::Parse(error.to_string())
    }
}

// ── 線上字幕 ───────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct OnlineRequest {
    /// 番號或標題。
    pub query: String,
    /// 語言過濾（正規化代碼或顯示名稱）。
    pub language: Option<String>,
    pub output_dir: PathBuf,
    /// 輸出檔名（不含語言與副檔名）。
    pub base_name: String,
}

#[derive(Debug, Clone)]
pub struct OnlineOutcome {
    pub provider: String,
    pub language: String,
    pub path: PathBuf,
    pub cue_count: usize,
}

/// 搜尋線上字幕庫，下載第一個結果並存成 SRT。
pub async fn fetch_online(
    client: &HttpClient,
    request: &OnlineRequest,
) -> Result<OnlineOutcome, EngineError> {
    let providers = default_providers(client.clone());
    let report = search_all(&providers, &request.query, request.language.as_deref()).await;
    let hit = report
        .hits
        .first()
        .cloned()
        .ok_or_else(|| EngineError::NoResults {
            failures: report
                .failures
                .iter()
                .map(|failure| format!("{}: {}", failure.provider, failure.error))
                .collect(),
        })?;
    let provider = find_provider(&providers, &hit.provider)
        .ok_or_else(|| EngineError::Provider(format!("找不到 provider: {}", hit.provider)))?;
    let payload = provider
        .download(&hit)
        .await
        .map_err(|error| EngineError::Provider(error.to_string()))?;
    let text = match payload {
        SubtitlePayload::Text { text, .. } => text,
        SubtitlePayload::Raw(bytes) => {
            decode_subtitle_bytes(&bytes).map_err(|error| EngineError::Decode(error.to_string()))?
        }
    };
    let track = if text.trim_start().starts_with("WEBVTT") {
        SubtitleTrack::from_vtt(&text)?
    } else {
        SubtitleTrack::from_srt(&text)?
    };

    let language = if hit.language_code.is_empty() {
        "und".to_owned()
    } else {
        hit.language_code.clone()
    };
    let path = request
        .output_dir
        .join(format!("{}.{}.srt", request.base_name, language));
    write_track(&track, &path, WriteOptions::default())?;
    Ok(OnlineOutcome {
        provider: hit.provider,
        language,
        path,
        cue_count: track.cues.len(),
    })
}

// ── 翻譯 ───────────────────────────────────────────────────────

/// 把譯文對回原本的 cue，時間軸保持不變。
pub fn align_translated(
    track: &SubtitleTrack,
    translations: Vec<String>,
) -> Result<SubtitleTrack, EngineError> {
    if translations.len() != track.cues.len() {
        return Err(EngineError::Llm(format!(
            "翻譯數量不符：{} 個譯文 vs {} 個 cue",
            translations.len(),
            track.cues.len()
        )));
    }
    let cues = track
        .cues
        .iter()
        .zip(translations)
        .map(|(cue, text)| Cue {
            text,
            ..cue.clone()
        })
        .collect();
    Ok(SubtitleTrack { cues })
}

/// 用 LLM 翻譯整條字幕軌。
pub async fn translate_track(
    client: &HttpClient,
    track: &SubtitleTrack,
    settings: &LlmSettings,
    api_key: &str,
    source: &str,
    target: &str,
) -> Result<SubtitleTrack, EngineError> {
    if track.cues.is_empty() {
        return Ok(track.clone());
    }
    let texts: Vec<String> = track.cues.iter().map(|cue| cue.text.clone()).collect();
    let transport = HttpTransport::new(client);
    let result = translate_cues(
        &transport,
        &texts,
        settings,
        api_key,
        LanguagePair::new(source, target),
        TranslateHooks::default(),
    )
    .await
    .map_err(|error| EngineError::Llm(error.to_string()))?;
    let mut translated = align_translated(track, result.translations)?;
    // 對照原版：翻譯後依目標語言做台灣繁中／英文後處理。
    let target_language = target.trim().to_ascii_lowercase();
    let postprocess: fn(&str) -> String = if target_language.starts_with("zh") {
        postprocess_taiwan
    } else if target_language.starts_with("en") {
        postprocess_english
    } else {
        return Ok(translated);
    };
    for cue in &mut translated.cues {
        cue.text = postprocess(&cue.text);
    }
    Ok(translated)
}

/// 翻譯本機字幕檔並寫出（CLI 與 MCP 共用）。
///
/// 未指定 `output` 時寫到來源同目錄的 `{檔名}.{target}.srt`，回傳實際寫出的路徑。
pub async fn translate_file(
    client: &HttpClient,
    path: &Path,
    output: Option<&Path>,
    settings: &LlmSettings,
    api_key: &str,
    source: &str,
    target: &str,
) -> Result<PathBuf, EngineError> {
    let track = crate::domain::load_subtitle_file(path)?;
    let translated = translate_track(client, &track, settings, api_key, source, target).await?;
    let output = match output {
        Some(path) => path.to_path_buf(),
        None => {
            let stem = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "subtitle".to_owned());
            path.with_file_name(format!("{stem}.{target}.srt"))
        }
    };
    write_track(&translated, &output, WriteOptions::default())?;
    Ok(output)
}

// ── 輸出 ───────────────────────────────────────────────────────

/// 依副檔名寫出 SRT 或 VTT。
pub fn write_track(
    track: &SubtitleTrack,
    path: &Path,
    options: WriteOptions,
) -> Result<(), EngineError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase());
    let content = match extension.as_deref() {
        Some("vtt") => track.to_vtt_with(options),
        _ => track.to_srt_with(options),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn track() -> SubtitleTrack {
        SubtitleTrack {
            cues: vec![
                Cue::new(Duration::from_secs(1), Duration::from_secs(2), "one"),
                Cue::new(Duration::from_secs(3), Duration::from_secs(4), "two"),
            ],
        }
    }

    #[test]
    fn aligns_translations_without_touching_timing() {
        let translated =
            align_translated(&track(), vec!["一".to_owned(), "二".to_owned()]).unwrap();
        assert_eq!(translated.cues[0].start, Duration::from_secs(1));
        assert_eq!(translated.cues[0].end, Duration::from_secs(2));
        assert_eq!(translated.cues[0].text, "一");
        assert_eq!(translated.cues[1].text, "二");
    }

    #[test]
    fn rejects_mismatched_translation_count() {
        assert!(matches!(
            align_translated(&track(), vec!["一".to_owned()]),
            Err(EngineError::Llm(_))
        ));
    }

    #[test]
    fn writes_srt_by_extension() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("engine-write");
        let _ = std::fs::remove_dir_all(&directory);
        let path = directory.join("sample.srt");
        write_track(&track(), &path, WriteOptions::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("one"));
        assert!(text.contains("00:00:01,000"));
    }

    #[test]
    fn asr_is_reported_as_unavailable() {
        let error = EngineError::AsrUnavailable;
        assert!(error.to_string().contains("尚未移植"));
    }
}
