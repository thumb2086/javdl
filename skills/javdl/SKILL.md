---
name: javdl
description: 用 JAV Downloader（javdl）下載支援站點的影片、瀏覽列表、搜尋／翻譯字幕，或透過 MCP 讓 agent 操作下載佇列。當使用者提到 javdl、JAV Downloader、下載影片、m3u8、HLS、站點瀏覽、字幕、MCP 下載、排入下載、下載佇列時載入。
---

# JAV Downloader（javdl）

用 Rust 寫的影片下載器：桌面 App（Tauri）、CLI 與 MCP server 共用同一個下載核心。
專案：<https://github.com/thumb2086/javdl>｜網站：<https://thumb2086.github.io/javdl/>

## 1. 安裝

| 用途 | 方法 |
|---|---|
| 桌面 App（Windows 10／11） | 從 <https://github.com/thumb2086/javdl/releases/latest> 下載 NSIS 安裝檔 |
| CLI／MCP（免安裝） | `npx -y @thumb2087/javdl --version` |
| 自行建置 | `cargo build --release -p javdl-app`（需要 CMake 與 NASM） |

## 2. CLI

```powershell
javdl download <影片頁或 m3u8 網址> --output <資料夾> [--quality highest|720|…] [--workers 4] [--name 檔名]
javdl browse <列表頁網址> [--page 2]
javdl subtitle <番號> --output <資料夾> [--language zh] [--name 檔名]
javdl translate <字幕檔> [--provider openai|anthropic|gemini|deepseek|ollama|openai-compatible] [--model 模型] [--target zh-TW] [--source ja] [--endpoint URL]
javdl serve --port 8766 --output <資料夾>      # 本機服務（GUI／CLI／MCP 共用狀態）
javdl mcp --output <資料夾>                    # MCP over stdio
javdl mcp --http --port 8765                   # MCP over 本機 HTTP（bearer token）
javdl mcp --attach http://127.0.0.1:8766 --token <token>   # 連到執行中的服務
```

翻譯的 API key 可用 `--api-key` 或環境變數 `JAVDL_LLM_API_KEY`。

## 3. MCP

OpenCode 設定（`opencode.json`）：

```json
"mcp": {
  "servers": {
    "javdl": {
      "type": "local",
      "command": ["cmd", "/c", "npx", "-y", "@thumb2087/javdl", "mcp", "--output", "C:\\Users\\你\\Downloads\\javdl"]
    }
  }
}
```

工具：`enqueue_download`、`job_status`、`list_jobs`、`cancel_job`、`fetch_subtitle`、
`translate_subtitle`、`browse_listing`、`video_metadata`、`list_history`、`check_update`、`install_update`。

典型用法：使用者貼上影片網址 → `enqueue_download { url }` → `job_status { job_id }` 追蹤。

## 4. 資料位置

| 檔案 | 內容 |
|---|---|
| `%APPDATA%\javdl\config.json` | 設定（下載目錄、代理、cf_clearance、更新網址…） |
| `%APPDATA%\javdl\queue.json` | 未完成的下載佇列（重啟後接續） |
| `%APPDATA%\javdl\history.jsonl` | 下載歷史 |
| `%APPDATA%\javdl\watch.json` | 監控目標 |
| `%APPDATA%\javdl\bookmarks.json` | 書籤 |

## 5. 疑難排解

- **HTTP 403／Cloudflare**：在桌面 App「設定 → Cloudflare clearance」填 Host，按「開啟登入視窗」通過驗證，再按「擷取 Cookie」。CLI 與 App 共用同一份設定。
- **SupJav**：站方目前對自動請求一律 403，已從 App 移除。
- **找不到 ffmpeg**：下載仍會完成，只是輸出為合併後的 `.ts`；把 ffmpeg 放進 PATH 或執行檔旁即可轉成 MP4。
- **更新**：App 內「設定 → 更新」；MCP 用 `check_update`／`install_update`。更新採每使用者安裝，不需 UAC。
