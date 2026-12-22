//! 字幕流程協調。
//!
//! 對照：
//! - `upstream/UAV-Downloader/src/uav_downloader/subtitles/engine.py`
//! - `upstream/FetchJAV_Public/subtitle/manager.py`
//!
//! ASR（語音辨識）與本機翻譯引擎尚未接上；目前可用的路徑是
//! 線上字幕庫 + LLM 翻譯。

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use javdl_http::HttpClient;

use crate::domain::{
    Cue, SubtitleTrack, WriteOptions, decode_subtitle_bytes, postprocess_english,
    postprocess_taiwan,
};
use crate::llm::{HttpTransport, LanguagePair, LlmSettings, TranslateHooks, translate_cues};
use crate::phrase_memory::{exact_translation, restore_terminal_punctuation};
use crate::providers::{Provider, SubtitlePayload, default_providers, find_provider, search_all};
use crate::translation_memory::TranslationMemory;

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
///
/// 流程對齊原版 `subtitle_engine.translate_cues`：
/// 1. 先查片語記憶（`exact_translation`，整句精確命中就直接採用，不送模型）；
/// 2. 只有沒命中的 cue 才交給 LLM；
/// 3. 台灣繁中只對模型輸出做用語轉換，英文則全部做大小寫潤飾；
/// 4. 所有 cue（含片語命中）最後都補回終端標點。
pub async fn translate_track(
    client: &HttpClient,
    track: &SubtitleTrack,
    settings: &LlmSettings,
    api_key: &str,
    source: &str,
    target: &str,
) -> Result<SubtitleTrack, EngineError> {
    translate_track_with_memory(client, track, settings, api_key, source, target, None).await
}

/// 翻譯記憶的版本鍵：引擎版本＋供應商＋模型（換模型不會誤用舊譯文）。
fn memory_version(settings: &LlmSettings) -> String {
    format!(
        "{}+{}+{}",
        env!("CARGO_PKG_VERSION"),
        settings.provider.id(),
        settings.model
    )
}

/// 同 [`translate_track`]，但可帶入翻譯記憶（命中就不送模型）。
pub async fn translate_track_with_memory(
    client: &HttpClient,
    track: &SubtitleTrack,
    settings: &LlmSettings,
    api_key: &str,
    source: &str,
    target: &str,
    memory: Option<&TranslationMemory>,
) -> Result<SubtitleTrack, EngineError> {
    if track.cues.is_empty() {
        return Ok(track.clone());
    }
    let model_inputs: Vec<String> = track.cues.iter().map(|cue| cue.text.clone()).collect();

    // 片語記憶：命中者直接採用，不送模型。
    let mut resolved: Vec<Option<String>> = model_inputs
        .iter()
        .map(|text| exact_translation(text, source, target).map(str::to_owned))
        .collect();
    let from_memory: Vec<bool> = resolved.iter().map(Option::is_some).collect();

    // 翻譯記憶：之前翻譯過的原文直接重用。
    let version = memory_version(settings);
    if let Some(memory) = memory {
        let pending: Vec<String> = model_inputs
            .iter()
            .enumerate()
            .filter(|(index, _)| resolved[*index].is_none())
            .map(|(_, text)| text.clone())
            .collect();
        let memory_hits = memory.lookup(&pending, source, target, &version);
        for (index, text) in model_inputs.iter().enumerate() {
            if resolved[index].is_none()
                && let Some(translated) = memory_hits.get(text)
            {
                resolved[index] = Some(translated.clone());
            }
        }
    }

    let misses: Vec<(usize, String)> = model_inputs
        .iter()
        .enumerate()
        .filter(|(index, _)| resolved[*index].is_none())
        .map(|(index, text)| (index, text.clone()))
        .collect();
    if !misses.is_empty() {
        let texts: Vec<String> = misses.iter().map(|(_, text)| text.clone()).collect();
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
        if result.translations.len() != misses.len() {
            return Err(EngineError::Llm(format!(
                "翻譯數量不符：{} 個譯文 vs {} 個 cue",
                result.translations.len(),
                misses.len()
            )));
        }
        let mut fresh = BTreeMap::new();
        for ((index, text), translated) in misses.into_iter().zip(result.translations) {
            fresh.insert(text, translated.clone());
            resolved[index] = Some(translated);
        }
        if let Some(memory) = memory {
            let _ = memory.store(&fresh, source, target, &version);
        }
    }

    let target_language = target.trim().to_ascii_lowercase();
    let convert_taiwan = target_language.starts_with("zh");
    let polish_english = target_language.starts_with("en");
    let mut cues = Vec::with_capacity(track.cues.len());
    for (index, cue) in track.cues.iter().enumerate() {
        let mut text = resolved[index].take().unwrap_or_default();
        // 對照原版：`_to_taiwan_chinese` 只套用在模型輸出，片語記憶已是整理過的繁中。
        if convert_taiwan && !from_memory[index] {
            text = postprocess_taiwan(&text);
        }
        if polish_english {
            text = postprocess_english(&text);
        }
        text = restore_terminal_punctuation(&model_inputs[index], &text, target);
        cues.push(Cue {
            text,
            ..cue.clone()
        });
    }
    Ok(SubtitleTrack { cues })
}

/// 翻譯本機字幕檔並寫出（CLI 與 MCP 共用）。
///
/// 未指定 `output` 時寫到來源同目錄的 `{檔名}.{target}.srt`，回傳實際寫出的路徑。
/// 翻譯檔案時的語言與記憶選項。
pub struct FileTranslateOptions<'a> {
    pub source: &'a str,
    pub target: &'a str,
    pub memory: Option<&'a TranslationMemory>,
}

pub async fn translate_file(
    client: &HttpClient,
    path: &Path,
    output: Option<&Path>,
    settings: &LlmSettings,
    api_key: &str,
    options: FileTranslateOptions<'_>,
) -> Result<PathBuf, EngineError> {
    let FileTranslateOptions {
        source,
        target,
        memory,
    } = options;
    let track = crate::domain::load_subtitle_file(path)?;
    let translated =
        translate_track_with_memory(client, &track, settings, api_key, source, target, memory)
            .await?;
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

    #[tokio::test]
    async fn phrase_memory_translates_without_the_model() {
        let client = javdl_http::HttpClient::new(javdl_http::ClientOptions::default()).unwrap();
        // 全部命中片語記憶時不會呼叫模型，所以空的 API key 也沒關係。
        let settings = LlmSettings::active(crate::llm::LlmProvider::OpenAi, "test-model");
        let track = SubtitleTrack {
            cues: vec![
                Cue::new(Duration::from_secs(1), Duration::from_secs(2), "やめて"),
                Cue::new(Duration::from_secs(3), Duration::from_secs(4), "こんにちは"),
            ],
        };
        let translated = translate_track(&client, &track, &settings, "", "ja", "en")
            .await
            .unwrap();
        assert_eq!(translated.cues[0].text, "Stop.");
        assert_eq!(translated.cues[1].text, "Hello.");
        // 時間軸不變。
        assert_eq!(translated.cues[0].start, Duration::from_secs(1));
        assert_eq!(translated.cues[0].end, Duration::from_secs(2));
    }
}
