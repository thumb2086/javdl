# FetchJAV 對照（PARITY）

原則：**原本 FetchJAV 怎麼做，我們就怎麼做，只是效能更好。**
每一列對照一個原版模組；「狀態」分成 done、部分、缺。

| FetchJAV 模組 | Rust 位置 | 狀態 | 備註 |
|---|---|---|---|
| `gui_modern.py`（CustomTkinter GUI） | `javdl-desktop`（Tauri 2＋Web 前端） | done | 版面對照原版截圖：頂部、分頁、站點膠囊、分類下拉、卡片牆、狀態列 |
| `download_core.py`、`download_manager.py` | `javdl-download`、`javdl-service` | done | HLS、直接 MP4、續傳、重試、取消、全域 2 工作限流 |
| `video_preview.py`（VLC） | `javdl-preview`＋hls.js | done（方式不同） | 原版開 VLC；我們用本機 HLS 代理＋WebView 播放器，不需要外部程式 |
| `metadata_fetcher.py` | `javdl-metadata` | done | MissAV、JableTV、SupJav、Hanime1 的 detail 欄位 |
| `subtitle_engine.py`、`subtitle_domain.py`、`subtitle/` | `javdl-subtitle` | 部分 | 領域模型、5 個線上字幕庫、LLM 翻譯完成；ASR／本機翻譯需要原生引擎與模型 |
| `llm_translation.py` | `javdl-subtitle::llm` | done | OpenAI、Anthropic、Gemini、DeepSeek、Ollama、OpenAI-compatible |
| `M3U8Sites/`（9 個 adapter） | `javdl-sites` | done | JableTV、MissAV、SupJav、Hanime1、Huangguo、JavDB、HanimeTV、TnaFlix、91Porn |
| 站點鏡像（`.net`／`.org` 等） | `javdl-sites` | 部分 | SupJav 三網域、JableTV `www` 已支援；其餘站點以原版清單為主 |
| 分類／列表（`CATEGORIES`、`HOMEPAGE_SECTIONS`） | `javdl-sites::catalog` | done | 全部站點 |
| 左側標籤（`SIDEBAR_TAGS`） | `javdl-sites::catalog::sidebar` | done | JableTV 111 個標籤、8 組 |
| 書籤／收藏 | `javdl-service::bookmarks` | done | 版本化 JSON、URL 去重 |
| `jable_smalltool.py`（監控） | `javdl-service::watcher` | done | 間隔排程、去重、自動排入下載 |
| `config.py` | `javdl-config` | done（格式自訂） | ADR-005：自己的版本化 JSON，不沿用舊格式 |
| `updater.py` | `installer-updater` | done（需公開 repo） | Tauri updater、簽章金鑰、App 內檢查／安裝；Release CI 產生 `latest.json` |
| i18n（英文／中文） | 前端 | done（介面文字；Rust 錯誤訊息仍為中文） | `src/i18n.ts`，語言選擇存 localStorage |
| ASR／本機翻譯 | `javdl-subtitle` | 不在範圍 | 使用者 2026-12-22 決定不需要 |
| `docker_cli.py`、Docker 映像 | `javdl mcp`／CLI | 部分 | CLI 與 MCP 已有；Docker 映像待做 |
| MCP | `javdl-mcp` | done（原版沒有） | stdio＋本機 HTTP，5 個工具 |
| npm 啟動器 | `packaging/npm` | done | 已發佈 `@thumb2087/javdl@0.1.0`（`npx -y @thumb2087/javdl --version` 實測通過） |

## 已知阻塞

1. **字幕 ASR／本機翻譯**：使用者 2026-12-22 決定不需要（不在範圍）。
2. **自動更新**：App 端與簽章金鑰已完成；發佈時需要公開的 GitHub repo，並把私鑰設成 `TAURI_SIGNING_PRIVATE_KEY` secret（私鑰備份在 `C:\Users\CPXru\.thumb-secrets\javdl-updater.key`）。
3. **Cloudflare**：MissAV／JableTV／SupJav 目前直接請求會 403；App 已提供登入視窗擷取 `cf_clearance`（與 UA 配對）。
