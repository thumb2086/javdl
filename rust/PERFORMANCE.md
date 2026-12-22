# 效能：為什麼 FetchJAV 會卡，以及 Rust 版怎麼解

目標：讓使用者在下載、瀏覽、字幕時都不卡。原版 FetchJAV 是 Python＋CustomTkinter 的桌面程式；這個專案用 Rust＋Tauri 重寫。

## 卡的來源（依原版程式結構）

1. **大量 Tk widget**：`gui_modern.py` 約 1.2 萬行，每張影片卡、每個標籤都是真實 widget。列表一長，建立與更新成本就直線上升。
2. **GIL 競爭**：下載、解析、字幕推論都在同一個 Python 直譯器裡；下載執行緒一多，GUI 主執行緒就搶不到 GIL。
3. **主執行緒阻塞**：網路請求、檔案合併、模型載入若在 callback 裡同步執行，視窗就會凍住。
4. **PyInstaller onefile**：每次啟動要解壓整個執行檔與依賴。
5. **字幕模型記憶體**：CTranslate2／sherpa 的模型與 Python 物件同時佔用記憶體，拖慢分頁。

## Rust 版的對策

| 問題 | 對策 | 現況 |
|---|---|---|
| Tk widget 太多 | Tauri WebView：只更新需要的 DOM；列表之後可加虛擬化 | UI 已有佇列／瀏覽／歷史／設定 |
| GIL | Rust 多執行緒＋tokio async I/O，沒有 GIL | 下載引擎已完成 |
| 主執行緒阻塞 | 下載在背景 task，UI 只收進度 | JobManager 已完成 |
| 啟動慢 | 原生二進位（約 14 MB），沒有 Python 解壓 | 安裝版已產出 |
| 記憶體 | 分段串流寫檔，不整段放記憶體；共用 service 層 | 直接 MP4 已串流 |
| 並發失控 | 每片 worker 上限＋之後的全域 semaphore | 每片 worker 已有；全域上限待做 |

## 可量測的 KPI

- 冷啟動時間（`javdl --version`、桌面 App 開窗時間）。
- 1,000 筆列表渲染時間與捲動 FPS。
- 同一來源下載吞吐（MB/s）與 CPU 使用率。
- 同時 8 部影片的記憶體用量。
- 字幕搜尋／翻譯延遲。

量測方式：Rust 端用 `std::time::Instant` 與 `cargo bench`；UI 用 WebView 的 Performance API。數字一律實測，不用估算。

## 實測（2026-12-22，Windows 11）

| 項目 | 結果 | 方法 |
|---|---|---|
| `javdl --version` | 首次 422 ms、之後約 10 ms | 5 次 `Measure-Command`（release 建置） |
| 1,000 張影片卡片渲染 | 平均 74.8 ms（60.3／89.5／74.5） | headless Chrome，`performance.now()` 到強制版面計算 |
| 同時 8 部下載記憶體 | 未量測 | 需要真實來源與穩定網路 |

FetchJAV 的對照數據尚未量測（需要先跑原版並記錄）。

## 下一步

1. 補齊站點 adapter（HanimeTV、TnaFlix、91Porn、JavDB）：HanimeTV、TnaFlix、JavDB 完成，91Porn 進行中。
2. 下載管理器上限：全域分段 semaphore、每站 worker cap、速度限制。
3. 列表虛擬化（只渲染可視範圍）。
4. 用實際工作負載做前後對比，把數字寫回這份文件。
