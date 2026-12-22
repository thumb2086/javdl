//! 影片 metadata：演員、片商、標籤與發行日期。
//!
//! 對照：`upstream/FetchJAV_Public/metadata_fetcher.py`。

pub mod fetcher;

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "detail 解析、跨站補欄位、演員頭像與有上限快取已移植";
