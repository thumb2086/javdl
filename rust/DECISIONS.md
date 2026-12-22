# 決策記錄（ADR）

每個決策一節，編號只增不重編。後續改動以新 ADR 取代舊 ADR。

## ADR-001: 統一成一個 Rust App

Status: accepted (2026-12-21)

Context: UAV-Downloader（核心 32,625 行）與 FetchJAV（核心 41,516 行）同源。FetchJAV 是 ALOS 早期 GUI 專案的分支延伸，UAV-Downloader 是後期的模組化重構。使用者確認兩者是上下游關係。

Decision: 只做一個 Rust App，涵蓋兩者功能聯集。結構以 UAV 的模組化 `src/uav_downloader/` 為基準，FetchJAV 作為功能對照。

Consequences: 站點 adapter 與下載核心只寫一次；不再維護兩套；原 Python 專案只作 reference。

## ADR-002: GUI 採 Tauri 2

Status: accepted (2026-12-21)

Context: 使用者要求「好看、效能好就好」。原 UI 合計超過 2 萬行 Tkinter／CustomTkinter。egui 是純 Rust，但複雜表格、卡片、佇列 UI 的開發速度慢、外觀較樸素。

Decision: Tauri 2：Rust 後端＋Web 前端（HTML/CSS/TS），Windows 使用系統 WebView2。

Consequences: 所有下載、解析、佇列、字幕邏輯 100% 在 Rust；UI 層為 web。若之後要求 100% 純 Rust UI，可換 egui，核心 crate 不受影響。

## ADR-003: 功能範圍

Status: accepted (2026-12-21)

Context: FetchJAV 宣稱支援 30+ 站點，但多數舊站點可能已失效；UAV 支援五站。

Decision: 先做核心五站（JableTV、MissAV、SupJav、Hanime1、Huangguo）＋通用 adapter 架構，之後擴充到全部 30+ 站。CLI 先做，Docker／headless 後做。

Consequences: 早期版本功能較少但可跑；新增站點只需加 adapter。

## ADR-004: 等價標準

Status: accepted (2026-12-21)

Context: 完整重寫不可能逐像素相同；但下載與 CLI 行為必須可信。

Decision: 行為等價。

- CLI：相同參數 → 正規化後相同的 stdout/stderr、相同退出碼。
- 下載成品：分段合併後可驗證一致（大小、雜湊或解碼抽樣）。
- 預覽 HTTP proxy：相同路由與 Range 行為。
- GUI：功能等價，不要求像素一致。

此標準與「前後分離」的架構無關：架構是 Tauri Web UI ↔ Rust 核心，等價標準是驗收方式。

Consequences: 驗收以 black-box 案例為準；內部結構可自由重構。

## ADR-005: 自有設定／佇列／歷史格式

Status: accepted (2026-12-21)

Context: 使用者指示採用「我們的獨立標準」。

Decision: 不沿用舊 Python 設定檔格式。新格式自行設計（JSON/TOML/SQLite，帶版本號）。舊資料匯入之後再議。

Consequences: 不需要記錄舊格式行為；使用者升級時需重新設定。

## ADR-006: 字幕先隔離、後接

Status: accepted (2026-12-21)

Context: 字幕來源有三類：(1) 本機 ASR＋翻譯／LLM；(2) 線上字幕庫；(3) 使用者自帶 SRT/VTT。這是兩專案合計約 13k 行的功能。

Decision: 先保留在計畫中但隔離成獨立 crates，Phase 5 才接。ASR／翻譯引擎以 Rust 綁定原生函式庫為優先，實際 crate 待研究後定案。

Consequences: 下載核心先完成；若使用者最終不要字幕，可直接移除這批 crate。

## ADR-007: Windows 優先

Status: accepted (2026-12-21)

Decision: 第一個目標是 `x86_64-pc-windows-msvc`。程式架構保持可移植，macOS/Linux 之後再驗證。

## ADR-008: 自主增量開發

Status: accepted (2026-12-21)

Decision: 每個單元完成後自行 commit，不等檢查點；重大取捨才回報。使用者在場時也不必逐題確認。

## ADR-009: 安裝版本與自動更新

Status: accepted (2026-12-21)

Context: 使用者要求設計成「安裝版本」，不是只能跑原始碼或 portable exe。

Decision: Windows 以安裝檔發佈（NSIS 為主、MSI 為輔），支援每使用者安裝。應用程式資料放 `%APPDATA%\javdl` 與 `%LOCALAPPDATA%\javdl`，不放 exe 旁邊。更新用 `tauri-plugin-updater` 搭配 GitHub Releases，簽章金鑰不可關閉。另保留 portable 模式。

Consequences: 打包、簽章與更新流程是發佈的一部分；所有路徑都要用系統 API 取得，不能寫死。

## ADR-010: 內建 MCP server

Status: accepted (2026-12-21)

Context: 使用者要求 App 要有 MCP。

Decision: MCP 是第一級介面，與 CLI、GUI 共用同一套核心 API：

- `javdl mcp`：stdio 模式，給 Claude／Codex／OpenCode 等本機 agent。
- 可選的本機 Streamable HTTP：只綁 `127.0.0.1`，需要本機產生的 bearer token，預設關閉。
- 桌面 App 內可開關 MCP server。

工具範圍：站點搜尋、取得影片資訊、加入下載佇列、查詢狀態、取消工作、讀取下載歷史。**不提供**任意檔案讀寫、shell 執行或憑證存取。下載只能寫到使用者設定的輸出根目錄。

Consequences: 核心引擎必須有乾淨的 API 層供三種前端共用；需要輸入驗證與權限邊界；MCP 相容性要持續對照官方規格。

## ADR-011: CI/CD

Status: accepted (2026-12-21)

Context: 使用者要求設計好 CI/CD。

Decision: 使用 GitHub Actions。

- Push／PR：`cargo fmt --check`、`cargo clippy -D warnings`、`cargo test`（Windows runner），前端建置在 UI 出現後加入。
- Tag `v*`：用 `tauri-action` 產出 NSIS／MSI、簽章 updater 產物、上傳 GitHub Release 與 `latest.json`。
- Rust 快取用 `Swatinem/rust-cache`；工具鏈固定 stable；版本以 git tag 為準。
- 發佈金鑰（`TAURI_SIGNING_PRIVATE_KEY` 等）只放在 GitHub Secrets，絕不進 repo。

Consequences: 每個 push 都要全綠；release 需要保管簽章金鑰；CI 的 Windows BoringSSL 建置較慢，快取是必要的。
