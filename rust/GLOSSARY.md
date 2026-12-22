# 詞彙表（GLOSSARY）

同一概念在 Rust 只用一個名字。

| 原詞 | 意義 | Rust 名稱 |
|---|---|---|
| 番號 | 影片識別碼，例如 `FC2-PPV-1234567` | `VideoCode` |
| 作品 | 一個系列或作品，可包含多集 | `Work` |
| 集 | 作品中的一集 | `Episode` |
| 任務 | 一個下載工作 | `DownloadJob` |
| 佇列 | 持久化的任務清單 | `DownloadQueue` |
| 片源 | 同一影片的不同來源或鏡像 | `MediaSource` |
| 分段 | HLS 的最小下載單位 | `Segment` |
| 續傳 | 從已驗證的分段接續下載 | `ResumeState` |
| 合併 | 把分段合成 MP4 | `MediaMerger` |
| 監控 | 無人值守的分類追蹤 | `Watcher` |
| 字幕軌 | 一條 SRT／VTT 字幕 | `SubtitleTrack` |
| 提示 | 字幕中的一句 | `Cue` |
| 辨識 | 語音轉文字 | `AsrEngine` |
| 翻譯 | 日文轉英文／繁中 | `Translator` |
| 驗證 | 檢查下載或合併結果是否完整 | `Verification` |
