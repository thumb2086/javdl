# 與 FetchJAV 原版的功能稽核（2026-12-23）

方法：三個獨立稽核（GUI、下載核心與站點、字幕／metadata／更新／i18n）逐檔比對
`Archive\fetchjav-python-reference-20261222` 的 Python 原始碼與 `rust/` 的實作，
每項都要有檔案／函式依據。結論：**核心功能已對齊，但不是全部一樣。**

## 已對齊（相同或 Rust 更強）

- 下載流程：m3u8 解析、畫質選擇、AES-128（Rust 支援金鑰輪替，原版只取第一把）、
  `EXT-X-BYTERANGE`、TS 驗證（Rust 多去填充檢查）、`.part` 原子寫入、續傳驗證（Rust 更嚴）、
  分段快取、合併、ffmpeg 轉檔、既有檔案跳過、進度回報。
- 站點：8 個 adapter 可瀏覽與下載（JableTV、MissAV、Hanime1、Huangguo、JavDB、HanimeTV、TnaFlix、91Porn），
  列表＋分頁規則照原版。
- 字幕：SRT／VTT 解析與輸出、cue 正規化、文字清洗、5 個線上字幕庫、查詢變體、平行搜尋、ZIP／GZIP 解壓。
- LLM 翻譯：6 家 provider（原版 4 家）、請求／回應解析、重試、取消。
- Metadata：JableTV、MissAV、SupJav（＋Rust 多的 Hanime1）。
- 更新：檢查、下載、驗簽章、靜默安裝、重啟（Rust 更安全）。
- 設定持久化、書籤、下載歷史、監控排程、預覽代理（Rust 另有 SSRF 防護）。
- Rust 額外：MCP（10 工具）、CLI 子命令、npm 啟動器、官方網站、自動更新、中英切換。

## 真正缺少或較弱（依重要性）

### 站點與網路

1. **站點覆蓋**：原版 27 個 site class（多為鏡像），Rust 只註冊 8 個；HanimeTV 無法解出播放來源
   （需執行站方 JS 握手）、JavDB 只取 metadata、SupJav 已實作但站方 403 未註冊。
2. **鏡像輪替與 Cloudflare 攔截頁重試**：原版 `fetch_with_mirrors` 會換 host、跳過 challenge、
   清 cookie 重試、記住可用 host；Rust 沒有。
3. **頁面抓取重試**：`javdl-http` 沒有 retry（分段下載才有）。

### 下載

4. **佇列不持久化**：重啟後未完成的下載消失（原版存 CSV 並自動續傳）。
5. **佇列管理**：Rust 只能逐筆取消；原版有重試、移除、取消全部、清空、全部下載。
6. **取消**：不會中斷合併與 ffmpeg（原版會殺 ffmpeg）。
7. **速度限制**：不是全域共享、只套 HLS 分段（原版是全域 token bucket，直接 MP4 也套）。
8. **直接 MP4**：單連線、無重試（原版 SupJav 4 條 Range 連線、每段重試 4 次）。
9. **代理**：只有手動代理網址，缺系統代理偵測與 PAC。
10. **縮圖**：下載流程不存封面圖（原版存 `{target}.jpg`）。
11. **檔名模式**：`apply_filename_mode` 有實作但未接線；缺 255 位元組長度截斷。

### 介面（GUI）

12. **剪貼簿監聽**（複製網址自動加入下載）。
13. **系統匣、背景執行、關閉保護、完成通知**。
14. **播放器字幕功能**：軌道切換、本機字幕檔、線上結果列表、同步偏移／自動同步。
15. **字幕與 AI 設定頁**（翻譯 provider、OCR、模型預取、清除快取）。
16. **主題**（淺色／跟隨系統）與 **完整介面語言**（原版 5 種，Rust 2 種；站點標籤在地化缺）。
17. **跨站搜尋**、Hanime 篩選器、實體頁（女優／片商／標籤）與收藏星號、相關影片。
18. **觀看歷史**、書籤匯出／匯入、關於頁、標題列刷新與更新徽章。
19. 下載列的 **速度／百分比**、並行下載數設定、儲存位置瀏覽與開啟資料夾。
20. **啟動參數**：GUI 帶 URL、`--random`。

### 字幕與 metadata

21. **翻譯在產品層沒有入口**：`translate_track` 只有測試呼叫；沒有翻譯設定 UI 與 API key 保存（原版 DPAPI）。
22. **字幕快取、字幕軌管理器、本機字幕匯入**、ASS／SSA 解析、舊式編碼（Shift_JIS／GBK／Big5）。
23. **翻譯品質層**：片語記憶、翻譯記憶 sqlite、終端標點、OpenCC `s2twp`、輸出驗證。
24. **Metadata 跨站補欄位**（jav.guru／JAV Database）、女優頭像、站內搜尋、快取。
25. **OCR 硬字幕**：不是 ASR，但同樣需要原生引擎與模型；使用者 2026-12-23 決定不需要（不在範圍）。

### 開發者工具

26. 崩潰日誌（`crashlog.py`）、熱重載、截圖工具、遠端公告 banner。

## 不在範圍（使用者決定）

- 本機 ASR（Whisper／ReazonSpeech）與本機翻譯模型。
