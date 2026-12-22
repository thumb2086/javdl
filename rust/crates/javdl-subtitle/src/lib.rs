//! 字幕：領域模型、線上字幕庫、LLM 翻譯與流程。
//!
//! 對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/subtitles/`
//! - `upstream/FetchJAV_Public/subtitle/`、`subtitle_engine.py`、`subtitle_domain.py`
//!
//! 每個模組由不同的子代理移植，只改自己的檔案。

pub mod asr;
pub mod domain;
pub mod engine;
pub mod llm;
pub mod phrase_memory;
pub mod providers;
pub mod translate;
pub mod translation_memory;

mod phrase_memory_data;

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "模組骨架建立，移植中";
