# HANDOFF

更新時間：2026-12-21

## 目前位置

Phase 0–3 完成：九站 adapter（影片頁＋列表頁）、下載核心（HLS＋直接 MP4）、串流預覽、metadata、字幕（線上＋LLM）、CLI、MCP（stdio＋HTTP）、桌面 UI（下載／字幕／瀏覽／監控／歷史／設定）、安裝包。字幕 ASR／本機翻譯與 updater 簽章待做。

- 專案根：`C:\Users\CPXru\Desktop\thumb\Projects\rust-jav-downloader`
- 原版参考：`upstream/UAV-Downloader`、`upstream/FetchJAV_Public`（不進版控）
- 決策：`rust/DECISIONS.md`（ADR-001 ~ ADR-008）
- 地圖：`rust/MAP.md`

## 已完成的 commits

| Commit | 內容 |
|---|---|
| `ed845b2` | 專案骨架、MAP／DECISIONS／GLOSSARY |
| `6654f79` | HLS 解析器與變體選擇（10 tests） |
| `18131c1` | AES-128-CBC 解密與 TS 邊界修補（14 tests） |
| `a4a777e` | 分段計畫：金鑰輪替、預設 IV、網址解析（17 tests） |
| `7c0e9e9` | MCP、安裝版、CI/CD 決策＋GitHub Actions |
| `d572b31` | Windows 安全檔名、HLS 解密／重試、MCP 研究 |
| `abc5d83` | 影片識別純函式：站點、slug、番號、黃果、版本偏好（11 tests） |

之後又加了重試策略、TS 驗證與 `process_segment`，以及新的 `javdl-core`（Windows 安全檔名，6 tests）。`javdl-hls` 目前 21 tests 全過，clippy 乾淨；`javdl-core` 的 clippy 修正尚未重跑驗證。

## 工作區 crates

| Crate | 狀態 |
|---|---|
| `javdl-hls` | 解析、變體選擇、IV、分段計畫、AES 解密、TS 驗證、重試策略 |
| `javdl-core` | Windows 安全檔名、code-only 模式、站點判定、URL slug、番號正規化、黃果集數、版本偏好 |
| `javdl-download` | 分段快取（index 檔名、`.part` 原子發佈、續傳驗證）、依序合併與驗證 |
| `javdl-http` | `wreq` client（BoringSSL 指紋模擬）、代理、Cookie 覆寫、byte range 下載 |
| `javdl-app` | `javdl` CLI：`download <m3u8>`（選畫質、並發下載、合併、Ctrl+C 取消） |
| `javdl-service` | 共用下載流程、JobManager（排隊／狀態／取消） |
| `javdl-mcp` | MCP stdio server：`enqueue_download`、`job_status`、`list_jobs`、`cancel_job` |
| `javdl-sites` | 站點 adapter 介面＋JableTV／MissAV／Hanime1／SupJav／Huangguo 影片頁解析 |
| `javdl-config` | 版本化 JSON 設定、原子寫入、正規化（`%APPDATA%\javdl\config.json`） |
| `javdl-desktop` | Tauri 2 桌面 App：下載表單、佇列、進度、取消（前端 vanilla TS） |

## 研究（一手來源，已提交）

- `rust/research/gui-tauri.md`：Tauri 2.13.1；影片用 `<video>`＋hls.js＋Rust 本機代理；進度用 async command＋Channel；single-instance 必須先註冊。
- `rust/research/http-hls.md`：`wreq 0.16.5`＋`wreq-util` 做 TLS 指紋；`reqwest 0.13.5` 為備援；AES 用 RustCrypto；合併用 `ffmpeg-sidecar`；並發用 tokio Semaphore。
- `rust/research/subtitle-engines.md`：ASR 用 k2-fsa 官方 `sherpa-onnx`；翻譯用 `ct2rs`；VAD 用 sherpa 內建 Silero；繁簡用 `ferrous-opencc`。
- `rust/research/media-misc.md`：`image`／`imageproc`、`scraper`、RapidOCR＋`ort`、`tracing`、Tauri tray／notification／updater。

## 待處理／阻塞

1. **rustup update stable**：背景執行中。`wreq 0.16.5` 與 `wreq-util 0.2.1` 要求 rustc 1.98，本機原為 1.97.1。
2. **CMake 安裝**：winget 背景執行中，BoringSSL 建置需要。
3. 更新完成後：`cargo check -p javdl-http`，確認 wreq／BoringSSL 能在 Windows 建置。
4. 下一步：HLS 下載管線（tokio、Semaphore、`.part` 原子發佈、index 檔名、續傳驗證），再進站點 adapter。

## 新要求（2026-12-21）- **安裝版**（ADR-009）：NSIS／MSI、每使用者安裝、`tauri-plugin-updater`＋GitHub Releases、保留 portable。
- **內建 MCP**（ADR-010）：`javdl mcp`（stdio）＋可選本機 HTTP；工具限搜尋、影片資訊、加入佇列、狀態、取消、歷史；不開放任意檔案或 shell。研究寫入 `rust/research/mcp.md`。
- **CI/CD**（ADR-011）：`.github/workflows/ci.yml` 已建立（fmt、clippy、test）；Release 設計見 `rust/CI_CD.md`。

## 子代理工作區（2026-12-21）

三個站點 adapter 由子代理在獨立 git worktree 進行，分支 `port/<site>`：

- `C:\Users\CPXru\Desktop\thumb\Projects\rust-jav-downloader-wt\supjav`
- `C:\Users\CPXru\Desktop\thumb\Projects\rust-jav-downloader-wt\hanime1`
- `C:\Users\CPXru\Desktop\thumb\Projects\rust-jav-downloader-wt\huangguo`

共用 `C:\Users\CPXru\Desktop\thumb\Projects\rust-jav-downloader\target` 作為 `CARGO_TARGET_DIR`；cargo 會以檔案鎖序列化，不要另開 target。

合併方式：審查後把各 worktree 的 `rust/crates/javdl-sites/src/<site>.rs` 帶回主樹，註冊到 `default_adapters()`，再跑測試。

## 安裝包

`npm run tauri build` 在 Windows 上產出 NSIS 與 MSI：

- `target\release\bundle\nsis\JAV Downloader_0.1.0_x64-setup.exe`
- `target\release\bundle\msi\JAV Downloader_0.1.0_x64_en-US.msi`
- `target\release\javdl-desktop.exe`

每次建置的大小與雜湊都不同，以建置輸出為準（最後一次約 3.93 MiB／5.54 MiB）。

Release CI：`.github/workflows/release.yml`（tag `v*` → `tauri-action` → draft Release）。
Updater 簽章尚未啟用（需要 `TAURI_SIGNING_PRIVATE_KEY`，屬使用者保管的密鑰）。

## 常用指令

```powershell
# BoringSSL 需要 CMake + NASM
$env:PATH = "C:\Users\CPXru\.thumb-work\tools\cmake-full\cmake-4.4.4-windows-x86_64\bin;C:\Users\CPXru\.thumb-work\tools\nasm\nasm-3.02;$env:PATH"

cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# CLI
cargo run -p javdl-app -- download <url> --output downloads
cargo run -p javdl-app -- mcp
cargo run -p javdl-app -- mcp --http --port 8765

# 桌面 App
cd rust\javdl-desktop
npm install
npm run tauri dev
npm run tauri build
```

## 環境教訓

- **不要同時跑多個 cargo**：它們會互卡在 package cache 的檔案鎖。要平行就各自指定獨立的 `CARGO_TARGET_DIR`，否則一次只跑一個。
- 本機 git 身分：`thumb2086 <cpxru83@gmail.com>`。
