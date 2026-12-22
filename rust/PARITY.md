# FetchJAV 對照（PARITY）

原則：**原本 FetchJAV 怎麼做，我們就怎麼做，只是效能更好。**
每一列對照一個原版模組；「狀態」分成 done、部分、缺。

| FetchJAV 模組 | Rust 位置 | 狀態 | 備註 |
|---|---|---|---|
| `gui_modern.py`（CustomTkinter GUI） | `javdl-desktop`（Tauri 2＋Web 前端） | done | 版面對照原版截圖：頂部、分頁、站點膠囊、分類下拉、卡片牆、狀態列 |
| `download_core.py`、`download_manager.py` | `javdl-download`、`javdl-service` | done | HLS、直接 MP4、續傳、重試、取消、全域 2 工作限流 |
| `video_preview.py`（VLC） | `javdl-preview`＋hls.js | done（方式不同） | 原版開 VLC；我們用本機 HLS 代理＋WebView 播放器，不需要外部程式；代理有 128 MB LRU 快取與 HEAD |
| HanimeTV 播放（`hanimetv_extractor.mjs`） | `javdl-desktop`（隱藏 WebView） | done（方式不同） | 原版用 Node 執行 vendor JS；我們在隱藏 WebView 開啟真實頁面，讓站方播放器自己算簽章，再回收 m3u8 網址（哨兵導覽，不需遠端 IPC） |
| `metadata_fetcher.py` | `javdl-metadata` | done | MissAV、JableTV、SupJav、Hanime1 的 detail 欄位 |
| `subtitle_engine.py`、`subtitle_domain.py`、`subtitle/` | `javdl-subtitle` | 部分 | 領域模型、5 個線上字幕庫、LLM 翻譯、片語記憶（904 條）、翻譯記憶完成；ASR／本機翻譯需要原生引擎與模型 |
| `llm_translation.py` | `javdl-subtitle::llm` | done | OpenAI、Anthropic、Gemini、DeepSeek、Ollama、OpenAI-compatible |
| `M3U8Sites/`（9 個 adapter） | `javdl-sites` | done | JableTV、MissAV、SupJav、Hanime1、Huangguo、JavDB、HanimeTV、TnaFlix、91Porn |
| 站點鏡像（`.net`／`.org` 等） | `javdl-sites` | 部分 | SupJav 三網域、JableTV `www` 已支援；其餘站點以原版清單為主 |
| 分類／列表（`CATEGORIES`、`HOMEPAGE_SECTIONS`） | `javdl-sites::catalog` | done | 全部站點 |
| 左側標籤（`SIDEBAR_TAGS`） | `javdl-sites::catalog::sidebar` | done | JableTV 111 個標籤、8 組；Hanime1 篩選 240 個標籤、9 組（`?tags[]=`） |
| 書籤／收藏 | `javdl-service::bookmarks` | done | 版本化 JSON、URL 去重 |
| `jable_smalltool.py`（監控） | `javdl-service::watcher` | done | 間隔排程、去重、自動排入下載 |
| `config.py` | `javdl-config` | done（格式自訂） | ADR-005：自己的版本化 JSON，不沿用舊格式 |
| `updater.py` | `javdl-desktop`（tauri-plugin-updater）＋`javdl-mcp` | done | 簽章金鑰、App 內檢查／安裝、Release CI 產生 `latest.json`；2026-12-22 實測 0.1.0→0.1.1→0.1.2；MCP 另有 `check_update`／`install_update` |
| i18n（英文／中文） | 前端 | 部分 | `src/i18n.ts`（zh／zh-Hans／en／ja／ko，存 localStorage）；站點名稱等 `site_i18n`／`locales.py` 資料尚未移植，Rust 錯誤訊息仍為中文 |
| 觀看歷史 | `javdl-service::view_history` | done | 預覽即記錄（JSONL，同網址去重），可帶入網址或清除 |
| 崩潰日誌 | `javdl-core::crashlog` | done | panic 寫入 `crash_log.txt`（含回溯），CLI 與桌面 App 都會安裝 |
| 系統匣／關閉保護／完成通知 | `javdl-desktop` | done | 有下載在跑時關視窗只縮到系統匣；下載完成發 Windows 通知 |
| 剪貼簿監聽 | 前端 | done | 複製影片網址自動帶入下載欄（可在設定關閉） |
| 主題 | 前端 | done | 深色／淺色／跟隨系統 |
| 跨站搜尋 | `javdl-service::browse::search_all` | done | 「全部站點」膠囊，平行搜尋 8 站並標示站點 |
| `--random`、批次下載 | `javdl download --random`、`javdl batch` | done | 批次讀 `URLS`／`URL`／`URLS_FILE`，Docker 預設模式 |
| 代理設定 | `javdl-http::system_proxy` | done | 手動／Windows 系統代理／直連（PAC 不支援） |
| 鏡像輪替 | `javdl-sites::mirror_urls`＋`javdl-service::fetch` | 部分 | Cloudflare 攔截頁偵測與換鏡像；原版第二輪會清 cookie，我們沒有清 cookie 介面 |
| ASR／本機翻譯 | `javdl-subtitle` | 不在範圍 | 使用者 2026-12-22 決定不需要 |
| OCR 硬字幕 | - | 不在範圍 | 使用者 2026-12-23 決定不需要 |
| `docker_cli.py`、Docker 映像 | `javdl mcp`／CLI | 不在範圍 | 使用者 2026-12-23 決定不需要；`Dockerfile.rust` 仍保留給需要的 Linux 環境 |
| MCP | `javdl-mcp` | done（原版沒有） | stdio＋本機 HTTP，10 個工具（下載、字幕、瀏覽、metadata、歷史、更新） |
| npm 啟動器 | `packaging/npm` | done | 已發佈 `@thumb2087/javdl`（`npx -y @thumb2087/javdl --version` 實測通過；`javdl` 名稱被 npm 以與 `jade` 相似為由拒絕） |
| 官方網站 | `site/`＋`.github/workflows/pages.yml` | done（原版沒有） | 比照 FetchJAV 網站版型：https://thumb2086.github.io/javdl/ |

## 已知阻塞

1. **字幕 ASR／本機翻譯**：使用者 2026-12-22 決定不需要（不在範圍）。
2. **自動更新**：已完成（公開 repo `thumb2086/javdl`、簽章金鑰已設為 GitHub secret，端到端實測通過）。
3. **Cloudflare**：站點仍可能直接請求 403；App 已提供登入視窗擷取 `cf_clearance`（與 UA 配對）。SupJav 即使帶正常指紋也 403，已從 App 移除。
4. **Docker 映像**：Docker Desktop 未執行，尚未建置。
5. **HanimeTV**：播放需要執行站方 JS 產生簽章。桌面 App 改在隱藏 WebView 開真實頁面，由站方播放器完成握手後回收 m3u8 網址（`harvest_stream`）；CLI／MCP 沒有 WebView，這類入口仍無法解析。
