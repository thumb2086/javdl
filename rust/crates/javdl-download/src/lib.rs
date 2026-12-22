//! 分段快取、續傳驗證、並發下載與媒體合併。
//!
//! 對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/base.py`
//! - `upstream/UAV-Downloader/src/uav_downloader/core/hls_cache.py`

pub mod engine;
pub mod media;
pub mod store;

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "分段快取、續傳驗證、並發下載與合併已移植";
