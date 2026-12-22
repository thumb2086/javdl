# 媒體、OCR 與雜項依賴研究

日期：2026-12-21
範圍：媒體處理、HTML 解析、OCR、系統匣／通知、日誌與崩潰記錄、i18n、自動更新、Windows 語意陷阱。
方法：只採用一手來源（docs.rs、crate 官方 repo、Microsoft Learn、MDN、Rust 官方文件／原始碼）。每個論點附來源連結；沒有來源的推測會標成「待驗證」。

## 0. 上游實際用途（先看程式碼用了什麼）

| 上游用途 | 實際 API | 主要檔案 |
|---|---|---|
| 封面縮圖、GUI 圖示、頭像圓形遮罩 | Pillow `Image.open/resize/thumbnail/convert`、`ImageTk`、`ImageDraw` | `upstream/FetchJAV_Public/gui_modern.py`、`browser.py`、`ui_theme.py` |
| 截圖（文件用） | Pillow `ImageGrab` | `upstream/UAV-Downloader/tools/take_screenshots.py` |
| 硬字幕 OCR 前處理 | Pillow `ImageEnhance/ImageFilter/ImageOps/ImageChops` | `upstream/FetchJAV_Public/video_ocr.py` |
| 網頁解析 | BeautifulSoup（`html.parser`） | `upstream/UAV-Downloader/src/uav_downloader/sites/*.py`、`apps/watch.py`、`upstream/FetchJAV_Public/metadata_fetcher.py` |
| OCR 後端 | RapidOCR(ONNX)、Windows 原生 OCR、EasyOCR、Tesseract | `upstream/FetchJAV_Public/video_ocr.py`、`config.py` |
| 系統匣 | pystray | `upstream/FetchJAV_Public/gui_modern.py` |
| 崩潰記錄 | `sys.excepthook`＋`faulthandler`＋`MessageBoxW` | `upstream/FetchJAV_Public/crashlog.py`、`upstream/UAV-Downloader/src/uav_downloader/core/crashlog.py` |
| i18n | 自製字典（en/zh/zh-Hans/ja/ko） | `upstream/FetchJAV_Public/locales.py`、`upstream/UAV-Downloader/src/uav_downloader/i18n/` |
| 自動更新 | GitHub Releases API＋下載替換 exe | `upstream/FetchJAV_Public/updater.py`、`upstream/UAV-Downloader/src/uav_downloader/core/updater.py` |
| 簡繁轉換（字幕） | OpenCC `s2twp` | `upstream/UAV-Downloader/src/uav_downloader/subtitles/engine.py:3864` |

依賴清單來源：`upstream/FetchJAV_Public/requirements.txt`、`upstream/UAV-Downloader/requirements.txt`。

---

## 1. 圖片處理：`image` 能否取代 Pillow？

### 結論

**大部分可以，但 Pillow 不是單一 crate 的角色，要拆成三層：**

1. 解碼／縮圖／基本濾鏡 → `image`
2. 在圖片上畫字、畫圖示 → `imageproc`（drawing + text）
3. 螢幕截圖 → `xcap`（`image` 本身不做截圖）

### 證據

- `image` 提供「native rust implementations of image encoding and decoding as well as some basic image manipulation functions」，核心是 `ImageBuffer`／`DynamicImage`。
  來源：<https://docs.rs/image/latest/image/>
- 支援格式包含 PNG、JPEG、GIF、WebP、ICO、BMP、TIFF、AVIF（AVIF 解碼需 `avif-native`，會用到 libdav1d）；**WebP 只支援無損編碼**。
  來源：<https://docs.rs/image/latest/image/codecs/index.html>
- `imageops` 已有 `resize`、`thumbnail`、`crop`、`blur`、`overlay`、`rotate90`、`flip`、`gradient` 等，縮放濾波器含 `Lanczos3`、`CatmullRom`、`Triangle`、`Gaussian`、`Nearest`。
  來源：<https://docs.rs/image/latest/image/imageops/index.html>
- GUI 圖示的「畫圓、畫線、寫字」屬於 `imageproc`：它有 `drawing` 模組與 `text` feature（文字繪製）。
  來源：<https://docs.rs/imageproc/latest/imageproc/>
- 截圖：`xcap` 是跨平台螢幕擷取 crate，Windows ≥ 8.1 支援螢幕與視窗截圖（回傳 `image` 型別）。
  來源：<https://docs.rs/xcap/latest/xcap/>、<https://github.com/nashaofu/xcap>
- 應用程式圖示不需要自己縮圖：Tauri CLI 的 `tauri icon` 會從一張 PNG/SVG 產生 `icon.ico`、各尺寸 PNG 等。
  來源：<https://v2.tauri.app/develop/icons/>

### 注意

- `image` 的 WebP **編碼只有無損**；若要輸出有損 WebP，需要另一個 crate（待選型）。
- AVIF 解碼是 C 依賴（libdav1d），若不需要 AVIF 可關閉 feature 以減少打包體積。
- Pillow 的 `ImageGrab` 對應的是 `xcap`，不是 `image`。
- `image` 只做像素運算；向量圖示（SVG）需要 `resvg` 之類的渲染器（待選型）。

---

## 2. HTML 解析：`scraper`、`quick-xml`、`tl` 選哪個？

### 結論

**用 `scraper` 取代 BeautifulSoup。`quick-xml` 只留給真正的 XML（sitemap、RSS、OFD 類）；`tl` 只在不追求標準相容、且已用測試鎖住行為時考慮。**

### 證據

- `scraper` 的定位是「HTML parsing and querying with CSS selectors」，底層是 Servo 的 `html5ever` 與 `selectors`，文件明說提供 browser-grade parsing。
  來源：<https://docs.rs/scraper/latest/scraper/>
- `selectors` 是 Servo／Stylo 的 CSS 選擇器引擎（repo 已移至 `servo/stylo` 的 `selectors` 目錄）。
  來源：<https://docs.rs/selectors/latest/selectors/>、<https://github.com/servo/rust-selectors>
- `quick-xml` 是「High performance XML reader/writer」，提供 StAX 式串流 API，不是 HTML 解析器。
  來源：<https://docs.rs/quick-xml/latest/quick_xml/>
- XML 要求 well-formed（標籤必須正確閉合）；真實網站 HTML 常有缺閉合、錯誤巢狀。XML 與 HTML 是不同語法家族，不該把網站 HTML 丟給 XML parser。
  來源：<https://developer.mozilla.org/en-US/docs/Web/XML/Guides/XML_introduction>
- `tl` 文件自己承認「does not strictly follow the full specification of the HTML standard」，並建議需要標準相容時改用 `html5ever`、`lol-html` 或 `html5gum`。
  來源：<https://docs.rs/tl/latest/tl/>

### CSS selector 支援度

`scraper` 的選擇器語法由 `selectors` crate 決定；它支援標準 CSS selector 解析與匹配，但**個別 Level 4 pseudo-class（例如 `:has()`）不能憑印象承諾**。做法：把上游每個 `soup.select(...)`／`find(...)` 的選擇器整理成測試案例，逐條對 `scraper` 驗證；不足的部分改用 DOM 走訪或 `html5ever` 事件補。

### 實作注意

- `scraper::Html::parse_document` 吃 `&str`；HTTP 回應是 bytes，需先依 `Content-Type`／`<meta charset>` 解碼。`encoding_rs` 是 Firefox 的編碼實作，可作為解碼層（<https://docs.rs/encoding_rs/latest/encoding_rs/>）。
- BeautifulSoup 的 `html.parser` 是寬鬆解析；`scraper`（html5ever）依 WHATWG 演算法處理錯誤，行為通常更接近瀏覽器，但**樹狀結果可能與 BeautifulSoup 不同**（例如多餘標籤的搬移）。這是等價性測試要涵蓋的地方。

---

## 3. OCR：RapidOCR 的 Rust 方案、paddleocr-rs、tesseract-rs？

### 上游行為

`video_ocr.py` 以 ffmpeg 抽樣影片幀（預設 2 fps、裁下方 22%），再依序嘗試 RapidOCR → EasyOCR → Tesseract → Windows 原生 OCR（`_detect_backend`）。也就是說 OCR 是「多後端、以 RapidOCR 為預設」。

### 各方案的一手事實

| 方案 | 事實 | 來源 |
|---|---|---|
| **RapidOCR 官方** | 官方模型是 PaddleOCR 轉 ONNX；官方語言元件是 Python、C++、Java、C#（README 列出的 porting 語言），**沒有官方 Rust** | <https://github.com/RapidAI/RapidOCR> |
| **`rapidocr-core`（社群）** | Rust ONNX OCR pipeline，模型佈局相容 RapidOCR；`ort` 後端；Apache-2.0；支援模型下載／預置、DirectML、取消、Tokio；README 自述有 parity gaps | <https://docs.rs/rapidocr-core/latest/rapidocr_core/>、<https://github.com/White-NX/rapidocr-rs> |
| **`paddle-ocr-rs`** | 「Use Rust to call Paddle OCR models via ONNX Runtime for image text recognition」 | <https://docs.rs/paddle-ocr-rs/latest/paddle_ocr_rs/> |
| **`tesseract`** | Rust 綁定 libtesseract 的高階 API | <https://docs.rs/tesseract/latest/tesseract/> |
| **`tesseract-rs`** | 綁定 Tesseract/Leptonica，可內建編譯 C++ 函式庫 | <https://docs.rs/tesseract-rs/latest/tesseract_rs/> |
| **`tesseract-plumbing`** | 底層綁定預設要求 Tesseract ≥ 5.2.0 | <https://docs.rs/tesseract-plumbing/latest/tesseract_plumbing/> |
| **Windows 原生 OCR** | `Windows.Media.Ocr` 只支援**具 package identity 的桌面應用**（即 MSIX 安裝）；`TryCreateFromLanguage` 在裝置沒有該 OCR 語言時回傳 null | <https://learn.microsoft.com/en-us/uwp/api/windows.media.ocr>、<https://learn.microsoft.com/en-us/uwp/api/windows.media.ocr.ocrengine.trycreatefromlanguage> |
| **`ocrs`** | 純 Rust OCR engine crate | <https://docs.rs/ocrs/latest/ocrs/> |

### Windows 上哪個最實際？

**首選：RapidOCR 的 ONNX 模型＋`ort`（可評估 `rapidocr-core` 或自己組 pipeline）。**

理由（全部有事實依據）：

1. 上游預設就是 RapidOCR（`video_ocr.py`），用同一組模型最容易做行為等價。
2. RapidOCR 模型是 Apache-2.0 的 ONNX（上游 PaddleOCR 模型權重屬 Baidu／PaddleOCR 權利人）。
   來源：<https://github.com/RapidAI/RapidOCR>（License／Models 段）
3. `ort` 是 ONNX Runtime 的 Rust 綁定。
   來源：<https://docs.rs/ort/latest/ort/>
4. 以 `ort` 的 prebuilt binaries 或 `load-dynamic` 部署時，Windows 只需帶 `onnxruntime.dll` 與模型檔，不需要 C++ 編譯器。

**次選：`tesseract-rs`。** 優點是可在 Rust 專案內建編譯 Tesseract/Leptonica（不必系統預裝 C++ 函式庫）；缺點是 C++ 建置時間長、要另外帶 language traineddata，且對影片硬字幕的準確率通常不如 PaddleOCR 系模型（此點需用專案自己的樣本 benchmark，不要憑宣稱）。

**不建議：Windows 原生 OCR。** Tauri 預設的 NSIS/MSI 安裝是 unpackaged app，而 `Windows.Media.Ocr` 明文要求 package identity；除非整個產品改成 MSIX。語言包也是另一個限制。

**EasyOCR：** 上游是 Python 套件；本次 crates.io 查詢到的 Rust OCR crates 是 RapidOCR／PaddleOCR／Tesseract 系，未見到官方 EasyOCR Rust 版本。

### 部署建議

- 模型（數十 MB）不要塞進 binary；用 Tauri resource 或首次啟動下載到 app data。`rapidocr-core` 的 `ModelCache` 已處理下載、SHA-256 驗證與 `.part` 原子改名。
  來源：<https://github.com/White-NX/rapidocr-rs>
- `onnxruntime.dll` 與 DirectML 的版本要匹配。`rapidocr-rs` README 明確提醒：它 pin 住 ONNX Runtime API 1.24，而 `ort` 預設下載可能不同版本；多個 crate 共用 `ort` 時 feature 會被合併。
  來源：<https://github.com/White-NX/rapidocr-rs>
- 若不想依賴 ORT DLL，才考慮 Tesseract；不要同時帶兩套 OCR 引擎，除非有明確 fallback 需求。

---

## 4. 系統匣與通知

### 系統匣

**用 Tauri 內建的 tray API，不要直接拉 `tray-icon`。**

- Tauri 2 的 tray 文件：`tauri = { version = "2", features = ["tray-icon"] }`，用 `TrayIconBuilder`、`Menu`，事件可從 JS 或 Rust 接。
  來源：<https://v2.tauri.app/learn/system-tray/>
- `tray-icon` 是底層 crate；文件提醒 Windows 上必須有 event loop 在該執行緒，並示範用 `EventLoopProxy` 喚醒事件迴圈。
  來源：<https://docs.rs/tray-icon/latest/tray_icon/>
- Tauri 已經幫你管 event loop，所以用 Tauri 的 wrapper 才是正確做法；直接開 `tray-icon` 會多一套事件迴圈。

實作：關閉視窗時隱藏到 tray（`window.hide()`），menu 提供「顯示主視窗／暫停佇列／離開」。tray 圖示用 RGBA 原始像素，PNG 先用 `image` 解碼。

### 通知

- 官方插件是 `tauri-plugin-notification`，JS 與 Rust 都能用；流程是 `isPermissionGranted` → `requestPermission` → `sendNotification`。
  來源：<https://v2.tauri.app/plugin/notification/>
- Windows 注意（官方文件明寫）：「Only works for installed apps. Shows powershell name & icon in development.」也就是開發模式下通知會顯示 PowerShell 的名稱／圖示。
  來源：<https://v2.tauri.app/plugin/notification/>
- 建議：批次完成、下載錯誤、「需要 Cloudflare 驗證」這類事件發通知；同時在 UI 內保留 in-app toast，因為系統通知可能被使用者關閉或勿擾模式抑制（後者需實測，不列為已證實）。

---

## 5. 日誌與崩潰記錄

### 建議組合

| 層次 | 選擇 | 理由／來源 |
|---|---|---|
| 結構化日誌 API | `tracing` | span 有開始／結束、可帶 fields，適合非同步下載管線。<https://docs.rs/tracing/latest/tracing/> |
| 輸出／過濾 | `tracing-subscriber`（`fmt`＋`EnvFilter`＋可選 JSON） | 官方說明 `EnvFilter`、`fmt`、`json` feature。<https://docs.rs/tracing-subscriber/latest/tracing_subscriber/> |
| 檔案輪替 | `tracing-appender` | `RollingFileAppender`（每分／時／日）＋非阻塞 writer；`WorkerGuard` 要持有到程式結束才能 flush。<https://docs.rs/tracing-appender/latest/tracing_appender/> |
| Panic | `std::panic::set_hook` | hook 在 panic runtime 之前執行，可取得 `PanicHookInfo`（payload、位置）。<https://doc.rust-lang.org/std/panic/fn.set_hook.html> |
| 前端 JS 日誌 | 可選 `tauri-plugin-log` | 官方 Tauri logging 插件，基於 `log`／`fern`；若主體用 `tracing`，不必為了 UI 日誌硬綁它。<https://docs.rs/tauri-plugin-log/latest/tauri_plugin_log/> |
| 原生崩潰 | `minidump-writer` 產生 dump、`minidump` 解析 | `minidump` 是 minidump 格式 parser；`minidump-writer` 是 Breakpad `minidump_writer` 的 Rust 重寫。<https://docs.rs/minidump/latest/minidump/>、<https://docs.rs/minidump-writer/latest/minidump_writer/> |
| 雲端回報 | `sentry`（可選，需明示同意） | `sentry` 預設有 panic integration；`minidump` feature 支援 Windows 原生崩潰。<https://docs.rs/sentry/latest/sentry/> |

### 取捨

- **本地優先**：這個 App 會處理成人內容網址與本機檔名，日誌／dump 預設只存本機，不要自動上傳。Sentry 只能做成使用者勾選的 opt-in，且要說清楚上傳內容。
- **`tracing` vs `log`**：Tauri 插件與部分生態用 `log`。`tracing` 可消費 `log`（`tracing-log`），也可輸出 `log`（feature `log`），不需要二選一。
  來源：<https://docs.rs/tracing/latest/tracing/>（log Compatibility 段）
- **panic hook 能做什麼**：panic hook 只看得到 Rust panic，看不到 ACCESS_VIOLATION 等原生錯誤；原生崩潰要靠 minidump／Sentry 的 native integration。
- **minidump 的範圍**：只記錄崩潰的那個 process。若 ffmpeg 是子行程，要另外處理它的 exit code／stderr，不要把子行程崩潰當成主程式 minidump。
- **磁碟空間**：日誌輪替與 dump 保留策略（例如保留 7 天、最多 200 MB）要先定好。

---

## 6. i18n：`rust-i18n`、Fluent、或前端 i18next？

### 事實

- `rust-i18n`：YAML/JSON/TOML 在編譯期載入，`t!` 巨集、fallback locale 鏈、格式化參數、`cargo i18n` 抽取未翻譯字串。
  來源：<https://docs.rs/rust-i18n/latest/rust_i18n/>
- `fluent`：Project Fluent 的 Rust 實作，FTL 語法、`FluentBundle` 是低階 API，官方文件說高階 ergonomics 仍在成熟中。
  來源：<https://docs.rs/fluent/latest/fluent/>
- `i18next`：前端 JS 函式庫，支援資源字典、interpolation、plural、context、namespace、TypeScript typed keys。
  來源：<https://www.i18next.com/overview/getting-started>

### 建議

**前後端分開，但共用同一份 locale JSON。**

- UI 字串（Tauri webview）→ **i18next**。UI 是最多字、最常改的地方，前端用 i18next 可直接熱更新、支援 plural/interpolation。
- Rust 後端、CLI、錯誤訊息、日誌 → **`rust-i18n`**。它直接吃 JSON，可與前端共用同一批檔案。
- **Fluent 只在需要複雜文法（斯拉夫語系 plural、gender）時才值得**；目前語系是 en/zh-Hant/zh-Hans/ja/ko，CJK 沒有 plural 變化，Fluent 的優勢不明顯，且低階 API 較費工。
- 不要在前端用 Rust 的 i18n：UI 在 webview，跨 IPC 拿翻譯字串只增加延遲與複雜度。
- 語系清單沿用上游：en、zh（繁中）、zh-Hans、ja、ko。
  來源：`upstream/FetchJAV_Public/locales.py:5`

---

## 7. 自動更新：`tauri-plugin-updater` 與 GitHub Releases

### 做法

1. 用 Tauri CLI 產生簽章金鑰：`tauri signer generate`，public key 放 `tauri.conf.json`，private key 只放 CI secret。
2. `bundle.createUpdaterArtifacts: true`，建置時產生 `*-setup.exe.sig` 等簽章檔。
3. `plugins.updater.endpoints` 指向 GitHub Releases 的靜態 `latest.json`，例如：
   `https://github.com/<owner>/<repo>/releases/latest/download/latest.json`
4. 用 `tauri-action` 建置並上傳 artifacts；它預設 `uploadUpdaterJson: true`，會產生 updater 用的 `latest.json`。
   來源：<https://github.com/tauri-apps/tauri-action>
5. 前端／Rust 呼叫 `check()` → `downloadAndInstall()` → `relaunch()`。

### 官方文件的重要限制

- **簽章不能關閉**：public key 放設定，private key 遺失就無法再對已安裝用戶發更新。
  來源：<https://v2.tauri.app/plugin/updater/>
- endpoint 必須是 HTTPS（除非明確開啟 `dangerousInsecureTransportProtocol`）；Tauri 只在非 2xx 時才試下一個 URL。
  來源：<https://v2.tauri.app/plugin/updater/>
- Windows 的 `installMode` 有 `passive`（預設，小進度條、不需互動）、`basicUi`、`quiet`。
  來源：<https://v2.tauri.app/plugin/updater/>
- **Windows 安裝更新時 App 會被強制結束**；需要在結束前做事（flush 日誌、關閉下載檔）就用 `on_before_exit`。
  來源：<https://v2.tauri.app/plugin/updater/>
- `latest.json` 的 `platforms` key 格式是 `OS-ARCH`（例如 `windows-x86_64`），每筆要有 `url` 與 `signature`。
  來源：<https://v2.tauri.app/plugin/updater/>
- GitHub Releases 要公開，`releases/latest/download/...` 才抓得到；私有 repo 需在 Rust 端加 `Authorization` header（updater builder 支援 header）。
  來源：<https://v2.tauri.app/plugin/updater/>

### 與現有 updater 的差異

上游是自己打 GitHub API（`api.github.com/repos/.../releases/latest`）解析 assets 並替換 exe。
來源：`upstream/FetchJAV_Public/updater.py:15-87`

Tauri updater 改成「簽章過的安裝檔＋latest.json」，不自己覆寫 exe；這也避開執行中 exe 被鎖的問題（安裝器會在 App 結束後執行）。

---

## 8. Windows 語意陷阱

### 8.1 長路徑（MAX_PATH）

- 傳統上限是 **260**（MAX_PATH）；`\\?\` 前綴可到約 32,767 字元。Windows 10 1607 以後可透過 registry `LongPathsEnabled=1` **加上** manifest `longPathAware` 來全域開啟，但這必須應用程式自己 opt-in。
  來源：<https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation>
- `\\?\` 會**關閉所有字串解析**：不能用 `/`、`.`、`..`，也不能做正常的相對路徑解析。
  來源：<https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>（Win32 File Namespaces 段）
- Rust std 在 Windows 上會自動處理：`maybe_verbatim()` 呼叫 `get_long_path(path, true)`；短絕對路徑直接使用，其餘先用 `GetFullPathNameW` 正規化，因為檔案 API 傳入 `prefer_verbatim=true`，通常會再加上 `\\?\`（UNC 則是 `\\?\UNC\`）。所以 `std::fs` 大多能處理長路徑。
  來源：<https://github.com/rust-lang/rust/blob/master/library/std/src/sys/path/windows.rs>（`maybe_verbatim`／`get_long_path`）

**陷阱**：

- `std::fs::canonicalize()` 走 `GetFinalPathNameByHandleW`，在 Windows 回傳的通常是 `\\?\C:\...` 形式（同一份 std 原始碼的 `get_path_canonical`）。把這個字串直接傳給 ffmpeg／yt-dlp／7z，外部程式可能不認得 `\\?\`。
- 子行程（ffmpeg、yt-dlp、7z）不一定長路徑 aware；就算我們這端用了 `\\?\`，child process 仍可能失敗。
- 相對路徑永遠受限於 MAX_PATH（Microsoft 文件明文）。
- 建議：下載根目錄保持短（例如 `D:\javdl\`）、輸出路徑用 `dunce::simplified` 之類去前綴（待選型），並在 child process 面前使用非 verbatim 路徑。

### 8.2 非 ASCII 路徑

- Windows 路徑本質是 UTF-16；Rust 的 `OsString` 在 Windows 上是「arbitrary sequences of non-zero 16-bit values」，**不保證是合法 UTF-16**。
  來源：<https://doc.rust-lang.org/std/ffi/struct.OsString.html>
- 檔案系統把路徑視為不透明的 WCHAR 序列，Windows API 不做 Unicode 正規化；需要正規化時由應用程式自己做。
  來源：<https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>
- 保留字元 `< > : " / \ | ? *`、NUL、1–31、以及 `CON`、`NUL`、`COM1`…`LPT9` 都不能當檔名；結尾不能是空白或句點。
  來源：<https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>
- Windows 檔名預設不分大小寫。
  來源：<https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>

**實作規則**：

- 型別用 `PathBuf`／`OsString`，只在顯示或序列化時才 `to_string_lossy()`；**不要** `.to_str().unwrap()`。
- 傳給 `Command` 的參數用 `OsStr`，不要先轉 `String`。
- 片號／標題可能含 `:`、`/`、`?`、`*`、引號，寫檔前一定要 sanitize；也要處理結尾空白／句點與保留裝置名。
- 從網路磁碟或 macOS 來的檔名可能有 NFC/NFD 差異；Windows 不正規化，會出現「看起來一樣但打不開」的重複檔（需實測）。
- 非 ASCII 主控台輸出可能受 code page 影響（需實測）；日誌寫檔（UTF-8）較可靠。

### 8.3 檔案鎖（File locks）

- Windows 的分享模式是 per-handle：開啟檔案時要宣告 `FILE_SHARE_READ/WRITE/DELETE`。若另一個 process 沒分享 delete，你的 rename／delete 會得到 `ERROR_SHARING_VIOLATION`。
  來源：<https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew>（`dwShareMode`）
- Rust std 的 `OpenOptions` 預設 share mode 是 `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`（可由 `OpenOptionsExt::share_mode` 覆寫）。
  來源：<https://github.com/rust-lang/rust/blob/master/library/std/src/sys/fs/windows.rs>（`OpenOptions::new`）
- 但**別的程式**（播放器、防毒、索引器、ffmpeg 子行程）不一定分享 delete。剛下載完的檔案被 Defender 掃描時尤其容易短暫鎖住。

**做法**：寫入 `.part` → flush/close → rename；rename 失敗時對 `ERROR_SHARING_VIOLATION`／`ERROR_ACCESS_DENIED` 做指數退避重試；刪除前確認 ffmpeg 已結束；更新 exe 交給安裝器（Tauri updater 已處理「安裝前結束 App」）。

### 8.4 DLL 相依

- **WebView2**：Tauri 在 Windows 需要 Microsoft Edge WebView2 Runtime；Windows 10 1803 以後通常已內建，否則安裝器要 bootstrapper。
  來源：<https://v2.tauri.app/start/prerequisites/>
- **ONNX Runtime**：OCR 用 `ort` 時要帶 `onnxruntime.dll`（及 DirectML 時的 `DirectML.dll`）。`ort` 支援下載 binaries 或 `load-dynamic` 由應用程式指定路徑（`ORT_DYLIB_PATH`）。
  來源：<https://docs.rs/ort/latest/ort/>、<https://github.com/White-NX/rapidocr-rs>
- **DLL 搜尋順序**：unpackaged app 的標準搜尋順序包含 application folder、system32、Windows、current folder、PATH；current folder 在 safe search 下排很後面。
  來源：<https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order>
- **MSVC runtime**：Rust 的 `x86_64-pc-windows-msvc` 目標依賴 MSVC CRT；發佈前要確認安裝器是否包含 VC++ runtime（打包檢查項，實際行為需在乾淨機器驗證）。

### 8.5 打包資源

- Tauri 的 `bundle.resources` 會把檔案放進 `$RESOURCE`，保留相對目錄結構；執行時用 `app.path().resolve(..., BaseDirectory::Resource)` 取得路徑。
  來源：<https://v2.tauri.app/develop/resources/>
- `$RESOURCE` 在開發模式與安裝後位置不同；**不要用相對路徑猜**。
  來源：<https://v2.tauri.app/develop/resources/>
- 可寫資料（設定、SQLite、下載紀錄、模型快取）要放 app data／app local data，不是 `$RESOURCE`（Program Files 通常不可寫）。
- ONNX 模型若放 resource，會被 updater 的安裝檔一起替換；若想獨立更新模型，放 app data 並用版本化目錄。
- 前端 locale JSON 屬於 `frontendDist`（編譯進 binary），不是 `bundle.resources`；若要讓使用者自訂語系檔才需放 resource。
- 大型 binary（ffmpeg、onnxruntime.dll）優先考慮 Tauri sidecar／resource，並注意授權（ffmpeg 的 LGPL/GPL 取決於 build）。
  來源：<https://v2.tauri.app/develop/sidecar/>

### 8.6 其他容易忽略的行為差異

- **Console 子系統**：GUI app 沒有 console；若同一支 exe 也要當 CLI，需 `AttachConsole`／`AllocConsole` 或拆成兩個 binary。跑 ffmpeg 子行程時要隱藏視窗（Windows 的 `CREATE_NO_WINDOW`），否則會閃黑窗。
- **防毒／SmartScreen**：未簽章的 exe 會被 SmartScreen 警告；下載量大時建議做程式碼簽章（Tauri 有 Windows signing 指南：<https://v2.tauri.app/distribute/sign/windows/>）。
- **檔案時間戳**：合併／複製後是否保留 mtime 會影響佇列去重；`std::fs` 有 `FileTimes`，但要在 rename 前設定（待實作驗證）。

---

## 9. 決策摘要

| 主題 | 建議 | 主要替代 | 備註 |
|---|---|---|---|
| 圖片解碼／縮圖 | `image` | `fast_image_resize` | WebP 編碼只無損 |
| 圖示繪製 | `imageproc`（drawing/text） | `tiny-skia` | 向量圖示另用 `resvg` |
| 截圖 | `xcap` | `screenshots` crate | Windows ≥ 8.1 |
| HTML | `scraper` | `tl`（需測試鎖定） | `quick-xml` 僅 XML |
| OCR | RapidOCR ONNX＋`ort` | `tesseract-rs` | Windows 原生 OCR 需 MSIX |
| 系統匣 | Tauri tray（`tray-icon` feature） | 直接 `tray-icon` | 不要自建事件迴圈 |
| 通知 | `tauri-plugin-notification` | 自畫 in-app toast | 開發模式顯示 PowerShell |
| 日誌 | `tracing`＋`tracing-subscriber`＋`tracing-appender` | `tauri-plugin-log` | 前端日誌可另接 |
| Panic | `std::panic::set_hook` | `color-eyre` | 原生崩潰另用 minidump |
| 崩潰回報 | 本機 minidump（預設） | Sentry（opt-in） | 隱私優先 |
| i18n | 前端 i18next＋後端 `rust-i18n` | Fluent | 共用 JSON |
| 更新 | `tauri-plugin-updater`＋`tauri-action` | 自寫 GitHub API updater | 簽章不可關 |
| 簡繁轉換 | 純 Rust OpenCC 實作（例如 `ferrous-opencc`） | OpenCC C++ binding | 需比對 `s2twp` 詞彙轉換結果 |

（OpenCC crate 清單來源：<https://crates.io/crates/ferrous-opencc>、<https://crates.io/crates/opencc-rust>、<https://crates.io/crates/opencc-jieba-rs>）

---

## 10. 待驗證清單（不要當成已確定）

1. `scraper` 對上游所有 BeautifulSoup 選擇器的支援度：逐條測試。
2. RapidOCR 模型在專案實際硬字幕樣本上的準確率與速度：與 Python RapidOCR 對照。
3. `image` 的縮圖濾鏡與 Pillow `LANCZOS` 的像素差異：用固定樣本比對。
4. 有損 WebP 需求是否存在；若存在需選型。
5. OpenCC `s2twp` 在 `ferrous-opencc` 上的等價性：用 `軟件和視頻` → `軟體和影片` 這類測試案例對照。
6. Tauri 通知在 Windows 勿擾模式下的行為。
7. 非 ASCII／長路徑＋ffmpeg 子行程的組合測試。
