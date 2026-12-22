# 驗收標準（ACCEPTANCE）

每一條都要能用指令或 fixture 驗證，不憑感覺。
狀態：`[x]` 已達成、`[ ]` 未達成、`[-]` 不在範圍。

## A. 建置與品質

- [x] `cargo build --workspace` 成功（Windows MSVC，需 CMake＋NASM）。
- [x] `cargo test --workspace` 全數通過。
- [x] `cargo clippy --workspace --all-targets -- -D warnings` 無警告。
- [x] `cargo fmt --all -- --check` 無差異。
- [x] CI（`.github/workflows/ci.yml`）涵蓋 fmt、clippy、test。

## B. 站點 adapter（9 站）

每站至少要有：URL 驗證測試、影片頁解析 fixture、列表頁解析 fixture（JavDB 為 metadata-only）。

- [x] JableTV
- [x] MissAV
- [x] SupJav
- [x] Hanime1
- [x] Huangguo
- [x] JavDB（metadata-only，不捏造 m3u8）
- [x] HanimeTV
- [x] TnaFlix
- [x] 91Porn

## C. 下載

- [x] HLS 解析、變體選擇、AES-128、預設 IV、TS 驗證、CBC 填充。
- [x] 分段續傳（只讀前 188 bytes 驗證）。
- [x] 失敗重試（線性退避）、取消、`.part` 原子發佈。
- [x] 直接 MP4 串流下載與 Range 續傳（本機測試伺服器驗證）。
- [x] 合併後 ffmpeg remux 成 MP4（端到端煙霧測試）。
- [x] 同時最多 2 個下載工作（全域限流）。
- [x] 全域分段上限（跨工作 semaphore）與速度上限（KB/s 設定，0=不限）。

## D. 瀏覽

- [x] 站點、分類下拉、關鍵字搜尋（搜尋列不再放網址）。
- [x] 封面走本機代理（帶 Referer）。
- [x] 標籤側欄（JableTV 111 個標籤）。
- [x] 分頁規則（各站 `page_url`）。
- [x] MissAV、JableTV 在沒有 cf_clearance 時可瀏覽（2026-12-22 修正 client 設定後實測：JableTV 列表 24 部、MissAV 影片頁可下載）。
- [x] SupJav 站點目前不可用：`.com` 403（curl_cffi 也一樣）、`.net` 是停放頁、`.org` 導向廣告；adapter 以 fixture 測試，App 暫不註冊。

## E. 桌面 App

- [x] 下載、佇列、進度、取消。
- [x] 瀏覽多選：全選／取消全選、清除選取、下載選取。
- [x] 字幕搜尋下載。
- [x] 瀏覽、監控、歷史、書籤、設定。
- [x] 中／英介面。
- [x] Cloudflare 登入視窗與 cookie 擷取。
- [x] 串流預覽（本機 HLS 代理＋hls.js）；WebView 不支援的格式（HEVC／MKV 等）可用「用播放器開啟」交給 VLC／mpv。
- [x] Metadata 顯示。
- [x] NSIS／MSI 安裝包。

## F. MCP 與 CLI

- [x] `javdl mcp`（stdio）handshake 與 `tools/list` 實測。
- [x] `javdl mcp --http`：只綁 127.0.0.1、bearer token、Origin 驗證；未授權回 401（實測）。
- [x] 工具：`enqueue_download`、`job_status`、`list_jobs`、`cancel_job`、`fetch_subtitle`、`browse_listing`、`video_metadata`、`list_history`（共 8 個）。
- [x] `javdl download`、`browse`、`subtitle` 子命令。
- [x] 已註冊到 OpenCode 的 MCP 設定並實際呼叫成功。
- [x] 單一服務架構：`javdl serve`（及桌面 App）提供本機 HTTP API（bearer token），MCP 可用 `--attach` 共用同一份工作狀態（2026-12-22 實測跨程序可見）。

## G. 字幕

- [x] SRT／VTT 解析與序列化、cue 正規化。
- [x] 5 個線上字幕庫（OpenSubtitles、Podnapisi、SubDL、SubtitleCat、YTS）。
- [x] LLM 翻譯（OpenAI、Anthropic、Gemini、DeepSeek、Ollama、OpenAI-compatible）。
- [x] `javdl subtitle SONE-543` 實測取得 1473 個 cue。
- [-] ASR／本機翻譯（使用者 2026-12-22 決定不需要）。

## H. 發佈

- [x] npm 套件 `@thumb2087/javdl@0.1.0` 已發佈，`npx` 實測通過。
- [x] 自動更新程式碼與簽章金鑰（公鑰在 `tauri.conf.json`，私鑰在 `~/.thumb-secrets`）。
- [x] 自動更新端到端（2026-12-22 實測兩次：0.1.0 → 0.1.1、0.1.1 → 0.1.2；檢查更新 → 安裝 → 重新啟動，無 UAC，螢幕鎖定狀態下也成功）。
- [x] Release CI（tag `v*` → `tauri-action` → Release＋`latest.json`）。
- [x] Docker 映像：使用者 2026-12-23 決定不需要（只為 Linux 伺服器／NAS 執行 CLI／MCP；Windows 桌面 App 不需要）。

## I. 效能

- [x] 原生執行檔，無 Python 直譯器／PyInstaller 解壓。
- [x] 下載在背景 async task，UI 只收進度。
- [x] 冷啟動：`javdl --version` 首次 422 ms（含載入 13.6 MB 執行檔），之後約 10 ms（5 次平均 92 ms）。
- [x] 1000 筆列表渲染：平均 74.8 ms（60.3／89.5／74.5，headless Chrome）。
- [x] 同時 8 部影片的記憶體用量：`javdl serve` 整個程序起始 35.5 MB、峰值 36.8 MB（8 部並行、本機假 HLS 串流、每部 20 分段；debug 建置，2026-12-23 量測）。

## J. Cloudflare（2026-12-22 實測）

- [x] 已查清原因：`curl_cffi(impersonate='chrome')` 對 MissAV 回 200，`cloudscraper` 403。
- [x] JA4 比較：wreq 與 curl_cffi 的 JA4 相同（`t13d1516h2_8daaf6152771_d8a2da3f94cd`），HTTP/2 指紋相同。
- [x] 真正的差異是 client 設定，已修正：
  - 沒有啟用壓縮 feature，Chrome 必送的 `Accept-Encoding` 缺失。
  - wreq 預設**不跟隨重導向**（`Policy::none()`）。
  - CLI 在沒有環境變數時用了 `Profile::default()`（Chrome 100），不是 Chrome 147。
- [x] 修正後 MissAV 影片頁可下載、JableTV 列表可瀏覽（無 cf_clearance）。
- [ ] SupJav 仍 403。
- [x] App 仍提供 WebView 登入視窗擷取 `cf_clearance`（與 UA 配對）作為後備。
