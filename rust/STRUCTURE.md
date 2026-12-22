# 結構對照：FetchJAV → Rust

目標：Rust 專案的模組與 FetchJAV 一一對應，方便「從原版逐步改」。
左邊是原版檔案，右邊是 Rust 位置。

| FetchJAV (Python) | Rust | 狀態 |
|---|---|---|
| `main.py` | `rust/app/src/main.rs`（CLI 入口） | 有 |
| `config.py` | `rust/crates/javdl-config` | 有 |
| `download_core.py` | `rust/crates/javdl-download`（`engine`、`store`、`media`） | 有 |
| `download_manager.py` | `rust/crates/javdl-service/src/jobs.rs` | 有 |
| `video_preview.py` | `rust/crates/javdl-preview` | 有（WebView 播放器） |
| `metadata_fetcher.py` | `rust/crates/javdl-metadata` | 有 |
| `subtitle_engine.py` | `rust/crates/javdl-subtitle/src/engine.rs`（ASR 不在範圍） | 部分 |
| `subtitle_domain.py` | `rust/crates/javdl-subtitle/src/domain.rs` | 有 |
| `llm_translation.py` | `rust/crates/javdl-subtitle/src/llm.rs` | 有 |
| `subtitle/manager.py` | `rust/crates/javdl-subtitle/src/engine.rs` | 部分 |
| `subtitle/providers/*` | `rust/crates/javdl-subtitle/src/providers.rs` | 有 |
| `subtitle/models.py` | `rust/crates/javdl-subtitle/src/domain.rs` | 有 |
| `M3U8Sites/M3U8Crawler.py` | `rust/crates/javdl-hls`＋`javdl-download` | 有 |
| `M3U8Sites/Site*.py` | `rust/crates/javdl-sites/src/*.rs` | 9 站 |
| `gui_modern.py` | `rust/javdl-desktop`（Tauri） | 有 |
| `updater.py` | `rust/javdl-desktop`（tauri-plugin-updater） | 有 |
| `docker_cli.py` | `rust/app`（`javdl` CLI）＋`Dockerfile` | 有 |
| `jable_smalltool.py` | `rust/crates/javdl-service/src/watcher.rs` | 有 |
| `site_i18n.py`／`locales.py` | `rust/javdl-desktop/src/i18n.ts` | 部分 |

## 備註

- Rust 以 crate 分層，但每個 crate 都對應上表的一個原版模組。
- 名稱不同（例如 `jobs.rs` 對 `download_manager.py`）只是習慣差異，功能範圍相同。
- 新增的 MCP（`javdl-mcp`）原版沒有，是額外介面層。
- 2026-12-22 起 repo 內不再保留 Python 原始碼（全部原生 Rust）：對照用的 FetchJAV Python 已封存於
  `C:\Users\CPXru\Desktop\thumb\Archive\fetchjav-python-reference-20261222`，git 歷史與上游 repo 也仍有完整內容。
