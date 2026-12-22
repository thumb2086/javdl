//! 共用領域邏輯。
//!
//! 對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/base.py`（檔名清理）
//! - `upstream/UAV-Downloader/src/uav_downloader/core/video_identity.py`（影片識別）

pub mod crashlog;
pub mod filename;
pub mod identity;

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "Windows 安全檔名、影片識別純函式已移植";
