# JAV Downloader

用 **Rust** 重寫的影片瀏覽、下載、字幕與影片庫管理工具。Windows 優先，桌面 App 以 Tauri 2 建置。

專案由 FetchJAV（Apache-2.0）移植而來，介面與功能以原版為基準，並補上 MCP、CLI、自動更新與 npm 啟動器。

## 功能

- **瀏覽**：8 個站點 adapter（JableTV、MissAV、Hanime1、Huangguo、HanimeTV、TnaFlix、91Porn、JavDB，SupJav 因站方封鎖暫不啟用）、分類、鏡像輪替、標籤側欄、跨站搜尋、多選下載
- **下載**：HLS 與直接 MP4、續傳、重試、取消、全域併發上限、速度限制、合併與轉檔；佇列持久化（重啟接續）與下載歷史
- **預覽**：本機 HLS 代理（自動補 Referer／Cookie）＋內嵌播放器（可載入字幕軌），也可交給 VLC 等外部播放器；觀看歷史
- **字幕**：線上字幕庫搜尋（OpenSubtitles、Podnapisi、SubDL、SubtitleCat、YTS）、本機匯入（SRT／VTT／ASS）與 LLM 翻譯（OpenAI、Anthropic、Gemini、DeepSeek、Ollama）
- **影片資訊**：MissAV、JableTV、SupJav、Hanime1 的 metadata
- **監控**：定期掃描列表頁，新影片自動排入下載
- **MCP**：內建 MCP server（stdio／本機 HTTP），11 個工具
- **CLI**：單筆、`--random` 隨機、`batch` 批次（Docker 預設模式）
- **單一服務架構**：GUI、CLI 與 MCP 可共用同一份下載狀態
- **桌面體驗**：系統匣與關閉保護、完成通知、剪貼簿網址偵測、深色／淺色主題、5 種介面語言
- **自動更新**：簽章驗證、每使用者安裝（更新不需 UAC）
- **崩潰日誌**：panic 寫入 `crash_log.txt`（含回溯）

## 下載

- 網站：<https://thumb2086.github.io/javdl/>
- Release：<https://github.com/thumb2086/javdl/releases>
- npm：`npx -y @thumb2087/javdl --version`
- AI agent Skill：`skills/javdl/SKILL.md`（提示詞在 `skills/PROMPTS.md`）

## 建置

需求：Rust stable、Node.js 22、CMake 與 NASM（BoringSSL 建置需要）。

```powershell
# CLI
cargo build --release -p javdl-app

# 桌面 App
cd rust/javdl-desktop
npm install
npm run tauri build
```

## 常用指令

```powershell
javdl download <網址> --output downloads
javdl download --random --output downloads
javdl batch --output downloads      # 讀 URLS／URL／URLS_FILE
javdl browse <列表頁網址> [--page 2]
javdl subtitle <番號> --output downloads --language zh
javdl translate <字幕檔> --provider openai --target zh-TW
javdl serve --port 8766 --output downloads
javdl mcp                    # stdio
javdl mcp --http --port 8765  # 本機 HTTP
```

## 目錄

| 路徑 | 內容 |
|---|---|
| `rust/app` | CLI 與 MCP 進入點 |
| `rust/crates` | 核心 crate（下載、站點、字幕、服務、設定、MCP…） |
| `rust/javdl-desktop` | Tauri 桌面 App |
| `packaging/npm` | npm 啟動器 |
| `site` | 官方網站（GitHub Pages） |
| `rust/*.md` | 架構、對照、驗收、CI/CD 等文件 |

## 授權

Apache License 2.0，見 [LICENSE](./LICENSE)。原 FetchJAV 作者與所有貢獻者的著作權保留在授權條款與 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) 中。

## 聲明

僅供個人研究與合法備份用途。使用者需自行遵守當地法律與所存取網站的使用條款。
