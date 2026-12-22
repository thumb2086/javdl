//! 共用服務層：下載流程與工作管理。
//!
//! CLI、桌面 App 與 MCP 都只呼叫這一層（ADR-010）。

pub mod api;
pub mod bookmarks;
pub mod browse;
pub mod download;
pub mod fetch;
pub mod history;
pub mod jobs;
pub mod queue;
pub mod view_history;
pub mod watcher;
/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "下載流程與工作管理已建立";
