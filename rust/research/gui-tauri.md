# GUI 研究：Tauri 2（Windows 11）

> 查證日期：2026-12-21
> 範圍：Windows 11、`x86_64-pc-windows-msvc`、Tauri **2.x 穩定線**（3.0 目前只有 alpha）
> 原則：只採一手來源（tauri.app、docs.rs、crates.io、WebView2 官方文件、各專案官方 repo）。
> 標示「**待實測**」的項目，是我在官方文件裡找不到明確保證、必須用小型 spike 驗證的結論，不是事實。

---

## 0. 版本快照

| 元件 | 查證版本 | 來源 |
|---|---|---|
| `tauri`（Rust crate） | **2.13.1**（2026-12-12） | [crates.io/tauri](https://crates.io/crates/tauri)、[Tauri 官方 release 總表](https://v2.tauri.app/release/) |
| `tauri-cli` | 2.13.1 | [release 總表](https://v2.tauri.app/release/) |
| `@tauri-apps/cli`（npm） | 2.13.1 | [release 總表](https://v2.tauri.app/release/)、[npm registry](https://registry.npmjs.org/@tauri-apps/cli/latest) |
| `@tauri-apps/api`（npm） | 2.13.0 | [release 總表](https://v2.tauri.app/release/) |
| `wry`（WebView 抽象層） | 0.58.2 | [crates.io/wry](https://crates.io/wry) |
| `tauri-plugin-single-instance` | 2.5.5 | [crates.io](https://crates.io/crates/tauri-plugin-single-instance) |
| `tauri-plugin-updater` | 2.14.1 | [crates.io](https://crates.io/crates/tauri-plugin-updater) |
| `create-tauri-app` | 4.8.1 | [release 總表](https://v2.tauri.app/release/) |
| Rust MSRV | `tauri` 2.13.1 的 `rust-version` = **1.92**；部分 plugin 文件頁寫 **1.94** | [crates.io/tauri](https://crates.io/crates/tauri)、[single-instance 文件](https://v2.tauri.app/plugin/single-instance/)、[updater 文件](https://v2.tauri.app/plugin/updater/) |
| Node | 官方只建議 LTS；`@tauri-apps/cli` 的 `engines.node` 實際寫 `>= 10` | [Prerequisites](https://v2.tauri.app/start/prerequisites/)、[npm registry](https://registry.npmjs.org/@tauri-apps/cli/latest) |
| WebView2 | Windows 11 內建 Evergreen Runtime；本機 2026-12-21 為 **159.0.4402.72**（HKLM per-machine） | [WebView2 發行文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)、本機 registry 實查 |
| 本機工具鏈 | rustc 1.97.1、cargo 1.97.1、Node 24.13.0、npm 11.8.0 | 本機 `--version` 實查 |

注意：crates.io 上 `tauri` 的 `newest_version` 已是 **3.0.0-alpha.7**，但 `max_stable_version` 是 2.13.1（[crates.io/tauri](https://crates.io/crates/tauri)）。本專案照 ADR-002 走 2.x，不要被 alpha 版號誘惑。

---

## 1. Windows 11 的專案結構、依賴與 WebView2

### 1.1 必要依賴

官方列出三類（[Tauri Prerequisites](https://v2.tauri.app/start/prerequisites/)）：

1. **系統依賴**
   - **Microsoft C++ Build Tools**：安裝時勾「Desktop development with C++」。
   - **WebView2 Runtime**：Windows 10（1803 起）與 Windows 11 已內建；否則裝 Evergreen Bootstrapper。
   - **VBSCRIPT**（只有要產 MSI 時需要）：Windows 選用功能，若 `light.exe` 失敗就是這個原因。
2. **Rust**：用 `rustup` 安裝。本專案目標 `x86_64-pc-windows-msvc`（ADR-007）。
3. **Node.js**：**只有使用 JavaScript 前端框架時才需要**，官方建議 LTS（[Prerequisites](https://v2.tauri.app/start/prerequisites/)）。如果前端是純 HTML/CSS/JS 或事先建置好的靜態檔，Rust 端可以用 `cargo tauri` 或 npm 的 CLI 二選一。

> 本機 rustc 1.97.1、Node 24.13.0，均高於目前需求；但 CI 仍應釘住版本（見 §7 版本陷阱）。

### 1.2 WebView2 需求（Windows 專屬）

- WebView2 是 Tauri 在 Windows 唯一的 WebView 引擎，底層就是 Microsoft Edge 的 Chromium（[Process Model](https://v2.tauri.app/concept/process-model/)、[WebView2 簡介](https://learn.microsoft.com/en-us/microsoft-edge/webview2/)）。
- **正式版只能使用 WebView2 Runtime，不能依賴使用者安裝的 Edge Stable**（[WebView2 發行文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)）。
- Windows 11 已隨附 Evergreen Runtime；舊 Windows 10 可能沒有，安裝器需處理（見 §3.4）。
- **Runtime 更新要重啟 App 才生效**：如果 App 常駐（下載器就是），這段時間仍跑舊版 WebView2，有安全意義（[WebView2 發行文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)）。

### 1.3 專案結構

官方標準佈局（[Project Structure](https://v2.tauri.app/start/project-structure/)）：

```text
.
├── package.json
├── index.html
├── src/                    # 前端原始碼
├── src-tauri/
│   ├── Cargo.toml
│   ├── build.rs            # tauri_build::build()
│   ├── tauri.conf.json     # Tauri CLI 靠這個檔找 Rust 專案
│   ├── src/
│   │   ├── main.rs         # 桌面入口，呼叫 lib 的 run()
│   │   └── lib.rs          # 主要邏輯 + #[cfg_attr(mobile, tauri::mobile_entry_point)]
│   ├── icons/
│   ├── capabilities/       # 權限檔（*.json / *.toml）
│   └── gen/schemas/        # tauri-build 產生的 ACL schema（通常 gitignore）
```

**套到本專案**：官方明講「只想寫 Rust 的話，可以把 `src-tauri/` 當頂層專案，或當 Rust workspace 的一員」（[Project Structure](https://v2.tauri.app/start/project-structure/)）。本 repo 已是 workspace（根 `Cargo.toml`，members 是 `rust/crates/*` 與 `rust/app`），所以合理做法是：

- `rust/app` = Tauri 的 Rust crate（含 `tauri.conf.json`、`build.rs`、`capabilities/`、`icons/`）。
- 前端放在另一個目錄（例如 `rust/app/ui` 或 `ui/`），由 `tauri.conf.json` 的 `build.frontendDist` 指向建置產物；不引入 Node 也能用純靜態檔。
- 下載、HLS、佇列、字幕全留在 workspace 的其他 crate，`javdl-app` 只做「命令層 + 視窗 + tray」。

### 1.4 `tauri.conf.json` 關鍵欄位

| 欄位 | 用途 | 備註 |
|---|---|---|
| `identifier` | App 唯一識別碼（例 `com.example.javdl`） | Single-instance、安裝器、AppData 路徑都用它 |
| `productName` / `version` | 顯示名與版本 | updater 比對版本 |
| `build.frontendDist` | 打包的前端靜態目錄 | 也可指向 `http://localhost:5173` 之外的相對路徑 |
| `build.devUrl` | 開發時載入的 dev server | 不用 dev server 可省略 |
| `build.beforeDevCommand` / `beforeBuildCommand` | 前端建置命令 | 純靜態時可省略 |
| `app.windows[]` | 主視窗（label、大小、可見性） | 關窗轉 tray 的邏輯在 Rust |
| `app.security.csp` | CSP；**沒設就沒有 CSP 保護** | 見 §7 安全陷阱 |
| `app.security.assetProtocol` | 本機檔案協定（預設關閉） | 需要 `enable: true` + `scope` |
| `bundle.targets` | `"msi"`、`"nsis"`、`"all"` | 兩種安裝器行為不同，見 §3.4 |
| `plugins.updater` | pubkey / endpoints / installMode | 見 §3.3 |

（設定 schema：[tauri.conf.json 參考](https://v2.tauri.app/reference/config/)、[config.schema.json](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-schema-generator/schemas/config.schema.json)）

### 1.5 Cargo 依賴與 feature flags

`tauri` 的 default features 已含 wry runtime（[crates.io features](https://docs.rs/crate/tauri/latest/features)）。本 App 需要的：

```toml
[dependencies]
tauri = { version = "2", features = ["tray-icon", "protocol-asset"] }
tauri-plugin-single-instance = "2"
tauri-plugin-updater = "2"
tauri-plugin-process = "2"     # updater 安裝後 relaunch 用
```

- `tray-icon` 是系統匣 API 的 feature（[System Tray](https://v2.tauri.app/learn/system-tray/)）。
- `protocol-asset` 提供 asset protocol 的 HTTP Range 支援（`http-range`），本機影片 seek 需要（[tauri features](https://docs.rs/crate/tauri/latest/features)、[asset.rs](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/protocol/asset.rs)）。

### 1.6 建置流程

```powershell
# 方式 A：npm CLI
npm install -D @tauri-apps/cli@latest
npx tauri dev
npx tauri build

# 方式 B：Cargo CLI
cargo install tauri-cli --version "^2"
cargo tauri dev
cargo tauri build
```

（[Create a Project](https://v2.tauri.app/start/create-project/)、[CLI 參考](https://v2.tauri.app/reference/cli/)）

---

## 2. 影片播放：可行方案與取捨

需求是「**下載前即時預覽**」：來源是各站的 HLS（`.m3u8` + TS/fMP4 分段），不需要 DRM。

### 2.1 三個候選

| 方案 | 主要元件 | 能做什麼 | 主要限制 |
|---|---|---|---|
| **A. Web 播放器** | `<video>` + MSE + [hls.js](https://github.com/video-dev/hls.js) | HLS VOD/Live、TS→fMP4 轉封裝、畫質切換、字幕、時間軸 | 需要 CORS；codec 受 WebView2/Windows 限制；Chromium 桌面沒有原生 HLS |
| **B. 原生嵌入** | [mpv / libmpv](https://mpv.io/manual/stable/) + `--wid=HWND` | 幾乎所有格式、硬解、字幕、HLS | 原生子視窗疊在 WebView 上；z-order／DPI／輸入都要自己處理；體積與授權成本 |
| **C. 外部播放器** | [`tauri-plugin-opener`](https://v2.tauri.app/plugin/opener/) 或 sidecar mpv | 用系統播放器開 URL/檔案 | 不在 App 內，只能當逃生口 |

### 2.2 各方案的事實依據

**A. hls.js + MSE**

- hls.js 用 [HTML5 video] + [MediaSource Extensions] 實作 HLS client；fMP4 直接送 MSE，MPEG-2 TS 與 Packed Audio 會先轉封裝成 fMP4（有 Web Worker 時在 worker 做）。官方支援清單包含 **Edge for Windows 10+**（[hls.js README](https://github.com/video-dev/hls.js#compatibility)）。
- TS 內可處理 H.264、ADTS AAC、MP3；**H.265（HEVC）與 AC-3 只在 full build**，`light` build 不含（[hls.js README](https://github.com/video-dev/hls.js)）。
- fMP4 的 HEVC／AV1／VP9／Dolby Vision 等「**取決於執行環境**」（subject to runtime support，[hls.js README](https://github.com/video-dev/hls.js)）。
- **所有 HLS 資源都必須帶 CORS header**，允許 `GET`（[hls.js README, CORS](https://github.com/video-dev/hls.js#cors)）。
- WebView2 是 Chromium/Edge，桌面 Chromium 沒有原生 HLS；只有 Safari 系列原生支援（[hls.js README](https://github.com/video-dev/hls.js)）。所以在 WebView2 內播 HLS 基本就是 hls.js。

**B. mpv / libmpv**

- mpv 支援極廣的容器／codec／字幕（[mpv 手冊](https://mpv.io/manual/stable/)）。
- 嵌入的官方建議是 libmpv（C API），文件集中在 `include/mpv/client.h`、手冊與官方 examples（[mpv 手冊「EMBEDDING INTO OTHER PROGRAMS (LIBMPV)」](https://mpv.io/manual/stable/)）。
- 視窗嵌入：`--wid=<ID>`。**在 win32，ID 被解讀為 HWND，必須以 `uint32_t` 傳入**；mpv 會自己建一個子視窗，把給定的 window 當 parent，並縮放到整個 parent（[mpv 手冊 `--wid`](https://mpv.io/manual/stable/)）。ID `0` 是特例：畫在桌布上、圖示下方，且桌布輪播可能讓 Windows 把視窗毀掉。
- Tauri 在 Windows 可取得 HWND：`WebviewWindow::hwnd()` 回傳 `HWND`（[tauri 原始碼](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/webview/webview_window.rs)）。
- 嵌入時可用 `--input-vo-keyboard=no` 關掉 mpv 子視窗的鍵盤輸入（手冊明言「Generally useful for embedding only」）。
- **授權**：mpv 預設是 **GPLv2+**；只有在 `-Dgpl=false` 建置時才是 LGPLv2.1+，而且官方說 LGPL 模式的預期用途是 libmpv（[mpv Copyright](https://github.com/mpv-player/mpv/blob/master/Copyright)）。本專案是 Apache-2.0，若要散布 mpv 必須先做授權審查。

**C. 外部播放器**

- `tauri-plugin-opener`（官方 plugin，2.7.3）可開 URL 或檔案給系統預設程式（[Opener](https://v2.tauri.app/plugin/opener/)、[release 總表](https://v2.tauri.app/release/)）。

### 2.3 建議

**App 內預覽用 A（hls.js），搭配 Rust 本機代理；B 只當相容性後備；C 當逃生口。**

理由：

1. 預覽只有在「下載前先看」才有價值，UI 必須能重疊控制列、時間軸、字幕與卡片版面；原生子視窗做不到 DOM 疊層。
2. 來源站的 HLS 通常需要 `Referer`／`User-Agent`／Cookie 等防盜鏈條件，而 hls.js 的預設 loader 無法任意改這些 header。**Rust 端代理可以把 header 補齊、改寫 playlist、順便做快取**，這也是本專案既有的 `preview-server` 單元在做的事（`MAP.md`）。
3. 預覽抓過的分段可以直接寫進下載用的 HLS 快取，**預覽即預熱，不浪費頻寬**。
4. HEVC／MKV／AC-3 這類 WebView2 不保證能播的素材，再呼叫 mpv（sidecar 或系統安裝）開啟。

### 2.4 建議資料流

```text
前端 <video> + hls.js
        │  http://127.0.0.1:<port>/preview/<job>/*
        ▼
Rust 預覽代理（axum / hyper / 自訂 URI scheme）
        │  補 UA / Referer / Cookie，改寫 m3u8 內的 URL
        ▼
來源站 HLS（m3u8 + TS/fMP4）
        │  分段同時寫入 HLS 快取
        ▼
下載引擎（與一般下載共用快取）
```

本機已下載檔案則走 **asset protocol**：`convertFileSrc()` → `http://asset.localhost/...`，Tauri 內建的 asset 協定原生支援 Range，適合 `<video>` seek（[Asset protocol scope](https://v2.tauri.app/security/asset-protocol/)、[asset.rs](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/protocol/asset.rs)）。但 `<video>` 能否解碼仍取決於容器／codec，MKV 或 HEVC 一樣要 mpv 後備。

### 2.5 實作注意

- hls.js 用 **UMD build**（worker 已內嵌）或 ESM build 並設 `workerPath`，否則轉封裝會跑在主執行緒（[hls.js README](https://github.com/video-dev/hls.js)）。
- 代理要回 `Access-Control-Allow-Origin` 給 WebView 的 origin（預設 `http://tauri.localhost`，見 §7）。
- 代理的 playlist 改寫：相對 URL 要轉成代理路徑；`#EXT-X-KEY` 若為 AES-128 也要代理 key URI（hls.js 支援 AES-128 解密，[hls.js README](https://github.com/video-dev/hls.js)）。
- 不要用 IPC 把影片位元組送到前端（見 §5）。
- 若不想開本機 TCP 埠，可用 Tauri 自訂 URI scheme（`register_uri_scheme_protocol`）代替；兩者都是 `http://<scheme>.localhost` 形式（[config.schema.json 的 `useHttpsScheme` 說明](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-schema-generator/schemas/config.schema.json)）。**埠與防火牆行為待實測**。

---

## 3. 系統匣、單一實例、自動更新、安裝包

### 3.1 系統匣（Tray）

- **Cargo feature**：`tauri = { features = ["tray-icon"] }`（[System Tray](https://v2.tauri.app/learn/system-tray/)）。
- **官方 API**：Rust 的 `tauri::tray::TrayIconBuilder`／`TrayIcon`，JS 的 `TrayIcon.new`（`@tauri-apps/api/tray`）與 `Menu`（`@tauri-apps/api/menu`）。
- 選單事件：Rust 用 `on_menu_event`，或用 JS 的 menu item `action`。
- 預設左右鍵都會彈選單；可用 `show_menu_on_left_click(false)`（Rust）／`showMenuOnLeftClick: false`（JS）改成左鍵不彈。
- 事件型別：`Click`、`DoubleClick`、`Enter`、`Move`、`Leave`；Linux 不支援部分事件（文件明列），Windows 正常。
- 常駐模式：攔截 `WindowEvent::CloseRequested`（`api.prevent_close()`）改為 `hide()`，tray 的「結束」才呼叫 `app.exit(0)`。否則預設關窗就是結束行程。
- 參考範例（示意，實際簽名以 docs.rs 為準）：

```rust
use tauri::{menu::{Menu, MenuItem}, tray::TrayIconBuilder, Manager};

let show = MenuItem::with_id(app, "show", "顯示主視窗", true, None::<&str>)?;
let quit = MenuItem::with_id(app, "quit", "結束", true, None::<&str>)?;
let menu = Menu::with_items(app, &[&show, &quit])?;

TrayIconBuilder::new()
    .menu(&menu)
    .show_menu_on_left_click(false)
    .on_menu_event(|app, event| match event.id.as_ref() {
        "show" => {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.set_focus();
            }
        }
        "quit" => app.exit(0),
        _ => {}
    })
    .build(app)?;
```

（[System Tray](https://v2.tauri.app/learn/system-tray/)、[`TrayIconBuilder` docs.rs](https://docs.rs/tauri/latest/tauri/tray/struct.TrayIconBuilder.html)）

### 3.2 單一實例（Single instance）

- **Crate**：`tauri-plugin-single-instance`（2.5.5）。
- **官方要求：必須是第一個註冊的 plugin**，否則其他 plugin 可能先搶到資源（[Single Instance](https://v2.tauri.app/plugin/single-instance/)）。
- `init()` 的 closure 收到 `(app, args, cwd)`：第二個實例被關掉時，在已執行的實例裡執行。典型用途是聚焦主視窗：

```rust
let mut builder = tauri::Builder::default();
builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}));
```

- 此 plugin 目前沒有 JS API，所以不需要 capability（[Single Instance](https://v2.tauri.app/plugin/single-instance/)）。
- `args` 也可用來處理「使用者雙擊檔案／URL 開啟 App」的參數。

### 3.3 自動更新（`tauri-plugin-updater`）

- **Crate**：`tauri-plugin-updater`（2.14.1）；重新啟動用 `tauri-plugin-process`。
- **簽章不可關閉**：先 `tauri signer generate` 產生公／私鑰。公鑰（內容，不是路徑）放 `tauri.conf.json` 的 `plugins.updater.pubkey`；私鑰用環境變數 `TAURI_SIGNING_PRIVATE_KEY`（可加 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`），`.env` 無效（[Updater](https://v2.tauri.app/plugin/updater/)）。
- `bundle.createUpdaterArtifacts: true` 才會產生 `.sig` 與 updater bundle（[Updater](https://v2.tauri.app/plugin/updater/)）。
- Endpoint 可用 `{{current_version}}`、`{{target}}`、`{{arch}}` 變數；靜態 JSON 或動態伺服器（無更新回 `204`，有更新回 `200` + JSON）（[Updater](https://v2.tauri.app/plugin/updater/)）。
- **Windows 專屬**：安裝更新時 Tauri 會自動結束 App（Windows installer 的限制）。需要收尾請用 `on_before_exit`（[Updater](https://v2.tauri.app/plugin/updater/)）。
- `installMode`（Windows）：`passive`（預設，小進度窗、免互動）、`basicUi`、`quiet`（`quiet` 無法自行提權，只適合 per-user 安裝或 App 本身已提權）（[Updater](https://v2.tauri.app/plugin/updater/)）。
- Capability 要加 `updater:default`（含 check／download／install／download-and-install）（[Updater](https://v2.tauri.app/plugin/updater/)）。
- 私鑰遺失 = 已安裝的使用者永遠收不到更新（[Updater](https://v2.tauri.app/plugin/updater/)）。

### 3.4 安裝包（MSI / NSIS）

- Windows 只有兩種官方 bundle：**MSI（WiX Toolset v3）** 與 **NSIS `-setup.exe`**；`.msi` **只能在 Windows 上建置**（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)）。
- `bundle.targets` 設 `"msi"`、`"nsis"` 或 `"all"`。
- MSI 需要 Windows 的 **VBSCRIPT** 選用功能；`light.exe` 失敗通常就是它（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)、[Prerequisites](https://v2.tauri.app/start/prerequisites/)）。
- WebView2 安裝模式（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)）：

| `webviewInstallMode` | 需要網路 | 安裝器增加大小 | 適用 |
|---|---|---|---|
| `downloadBootstrapper`（預設） | 是 | 0 MB | 一般情況 |
| `embedBootstrapper` | 是 | ~1.8 MB | 舊 Windows 7 的 MSI |
| `offlineInstaller` | 否 | ~127 MB | 離線環境 |
| `fixedVersion` | 否 | ~180 MB | 要鎖定 WebView2 版本 |
| `skip` | 否 | 0 MB | **不建議**：沒 Runtime 直接不能跑 |

- `minimumWebview2Version` 預設 `null`；若用到較新的 WebView2 功能（例如自訂 URI scheme）才需要設（[config.schema.json](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-schema-generator/schemas/config.schema.json)、[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)）。
- NSIS 預設 **per-user**，安裝到 `%LOCALAPPDATA%`，不需管理員；`installMode: "perMachine"` 或 `"both"` 才需要提權（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)）。
- NSIS 支援 installer hooks（`NSIS_HOOK_PREINSTALL` 等）、多語系、`displayLanguageSelector`（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)）。
- 程式碼簽章：見 [Windows signing](https://v2.tauri.app/distribute/sign/windows/)。

**建議**：先出 NSIS（per-user，安裝快、可自動更新），MSI 留給需要群組原則派送的場合；兩者都開 updater artifacts 會讓產物變多，CI 要分清楚。

---

## 4. 長時間背景工作（下載佇列）與 UI 的通訊

### 4.1 官方原語與適用場景

| 需求 | 官方原語 | 依據 |
|---|---|---|
| 使用者操作：加入佇列、暫停、取消、排序、改設定 | **Command**（`invoke`） | 有回傳值、參數／錯誤可型別化，可注入 `State`（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)） |
| 下載進度、日誌、串流輸出 | **Channel** | 官方明言 channel 是 streaming data（HTTP response、child process output、WebSocket）的推薦機制（[Calling Frontend](https://v2.tauri.app/develop/calling-frontend/)） |
| 全域狀態通知（佇列總數、tray 提示、設定變更） | **Event**（`emit` / `emit_to`） | fire-and-forget、可廣播（[Calling Frontend](https://v2.tauri.app/develop/calling-frontend/)） |
| 長期非同步工作 | `async` command 或 `tauri::async_runtime::spawn` | Tauri 內建 Tokio runtime（[async_runtime](https://docs.rs/tauri/latest/tauri/async_runtime/index.html)） |
| 阻塞式工作（解壓、雜湊、ffmpeg） | `spawn_blocking` 或獨立執行緒 | 避免佔住 async worker（[async_runtime](https://docs.rs/tauri/latest/tauri/async_runtime/index.html)） |

### 4.2 官方明確的規則

- **非 async command 跑在主執行緒**，除非標 `#[tauri::command(async)]`；重活一律用 async（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。下載 command 若同步跑，整個 UI 會凍住。
- async command **不能帶 borrowed 參數**（`&str`、`State<'_, T>`），除非回傳 `Result`；這是已知限制 [tauri#2533](https://github.com/tauri-apps/tauri/issues/2533)（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
- **Event 不適合低延遲／高吞吐**，payload 一定是 JSON 字串，且 event 沒有 capabilities 細控（[Calling Frontend](https://v2.tauri.app/develop/calling-frontend/)）。
- **Channel 保證順序**：每則訊息帶索引，JS 端會緩衝亂序訊息；Channel 可 clone、可存進 state、可從其他執行緒送（[`Channel` docs.rs](https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html)）。
- Channel 要送二進位時用 `Channel<InvokeResponseBody>` 或 `Response`，JS 收到 `ArrayBuffer`；`Channel<Vec<u8>>` **不會**走 raw，而是 JSON 數字陣列（[`Channel` docs.rs](https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html)、[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
- 一般 command 的回傳值是 JSON；大檔／HTTP response 要用 `tauri::ipc::Response` 才能避免 JSON 序列化成本（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
- 事件系統底層仍是 command，雙向都可送；webview-specific event 不會送到全域 listener，反之亦然（[Calling Frontend](https://v2.tauri.app/develop/calling-frontend/)）。

### 4.3 建議架構：Rust 是唯一真相，前端只是視圖

```text
┌──────────────────────── Rust core ────────────────────────┐
│ DownloadService (actor)                                  │
│  ├─ mpsc::Sender<JobCommand>  ← commands                 │
│  ├─ SQLite（佇列／歷史／設定）                              │
│  ├─ Semaphore（並行上限）                                  │
│  └─ progress aggregator（每 100 ms 或 1% 合併一次）          │
│         │ Channel<DownloadEvent>（每個視窗一份）            │
│         │ Event（全域：完成、失敗、tray 數字）               │
└─────────┼──────────────────────────────────────────────────┘
          ▼
  前端（DOM 只 patch 可見列）
```

- Command 只做「送指令 + 回傳目前快照」，不等待下載完成。
- 啟動時前端先 `invoke("snapshot")` 拿完整狀態，再訂閱 channel；**不要依賴 event 重播**。
- 每個視窗訂閱自己的 `Channel`；關窗時 Channel drop，Rust 的 `send` 會回 `Err`，背景工作可據此停止送進度（不停止下載）。
- 進度節流：Rust 端合併。10 MB/s 的下載若每個 chunk 都送 event，WebView 會被訊息淹沒。
- 佇列持久化在 SQLite；App 重啟後恢復。
- Tray 與視窗共用同一個 service；關窗只 `hide()`，下載照跑。

建議事件型別（示意）：

```rust
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase", tag = "type")]
enum DownloadEvent {
    Snapshot { jobs: Vec<JobView> },
    Progress { id: u64, downloaded: u64, total: Option<u64>, speed_bps: u64, eta_secs: Option<u64> },
    StateChanged { id: u64, state: JobState },
    Log { id: u64, line: String },
}
```

### 4.4 狀態管理

- `app.manage(AppState { ... })`；command 用 `tauri::State<'_, AppState>` 取用（[State Management](https://v2.tauri.app/develop/state-management/)）。
- 可變狀態用 `std::sync::Mutex` 或 `tokio::sync::Mutex`；只有在需要跨 `await` 持有 guard 時才用 async mutex（[State Management](https://v2.tauri.app/develop/state-management/)）。
- `State` 本身已包 `Arc`，**不要**再寫 `Arc<Mutex<T>>`（[State Management](https://v2.tauri.app/develop/state-management/)）。
- 型別不符**不是編譯錯誤**，是執行時 `state not managed for field ...`（[State Management](https://v2.tauri.app/develop/state-management/)）。用 type alias 統一。

---

## 5. 效能注意事項

### 5.1 IPC

- Command 參數／回傳一律 JSON。大 payload 會慢，優先用 `tauri::ipc::Response` 回 `ArrayBuffer`（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
- 進度串流用 Channel，不用 Event；Channel 有序且可走 raw payload（[Calling Frontend](https://v2.tauri.app/develop/calling-frontend/)、[`Channel` docs.rs](https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html)）。
- **影片／圖片不要走 IPC**。影片走 asset protocol 或本機代理；圖片走 asset protocol。
- Event 是全域廣播：多視窗時每個 listener 都收得到，用 `emit_to` 限縮（[Calling Frontend](https://v2.tauri.app/develop/calling-frontend/)）。

### 5.2 媒體與圖片

- asset protocol 支援 **HTTP Range（206）**，`<video>` seek 必須有它（[asset.rs](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/protocol/asset.rs)、[Asset protocol scope](https://v2.tauri.app/security/asset-protocol/)）。
- 縮圖在 Rust 端縮小成 WebP/JPEG 並快取到磁碟，再由 asset protocol 載入；**不要**用 base64 data URL 走 JSON IPC（體積 +33%，還多一層 JSON 編碼）。
- `<img loading="lazy" decoding="async">` 避免一次解碼上千張圖（[MDN img](https://developer.mozilla.org/en-US/docs/Web/HTML/Element/img)）。

### 5.3 大量卡片

- 先做 **DOM 虛擬化**（只渲染可視範圍 + 緩衝區）。這是前端技巧，不是 Tauri API。
- 不想自己寫虛擬清單時，CSS `content-visibility: auto` + `contain-intrinsic-size` 可讓瀏覽器跳過畫面外元素的 layout/paint（[MDN content-visibility](https://developer.mozilla.org/en-US/docs/Web/CSS/content-visibility)）；搭配 `contain: content` 隔離布局。
- 卡片固定尺寸／`aspect-ratio`，避免圖片載入造成 layout shift。
- 列表 keyed diff；進度更新只改文字節點，不要整列重建。

### 5.4 進度更新

- Rust 端合併（100 ms 或 1% 一次），前端用 `requestAnimationFrame` 批次套用（[MDN requestAnimationFrame](https://developer.mozilla.org/en-US/docs/Web/API/Window/requestAnimationFrame)）。
- 不要對隱藏的分頁／視窗送完整進度；切回前景時再拉 snapshot。
- 每次更新只碰一個元素的 textContent，避免讀寫交錯造成 forced reflow。

### 5.5 多程序與量測

- Tauri 是多程序架構：Core（Rust）管視窗與 IPC，WebView 是另一個程序（[Process Model](https://v2.tauri.app/concept/process-model/)）。大量 JS 只會卡 WebView，不會卡 Rust 下載；反之亦然。
- Debug build 可用 WebView2 DevTools；Release 需要 `devtools` feature 才會開啟（[tauri 原始碼](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/webview/mod.rs)）。
- Rust 端用 `tracing` feature / `tracing-subscriber`；前端用 Performance 面板量長任務。

---

## 6. Tauri 2 / egui / Slint / iced 的取捨

Tauri 2（[tauri.app](https://tauri.app/)）用系統 WebView 換取最成熟的版面、樣式與生態，代價是 IPC 邊界與 WebView2 的行為差異；egui（[repo](https://github.com/emilk/egui)）是立即模式純 Rust，寫工具型面板很快，但複雜卡片／表格／佇列與細緻外觀要自己堆；Slint（[slint.dev](https://slint.dev)）有宣告式 UI 語言與編譯期檢查，適合桌面與嵌入式，生態與現成元件相對小；iced（[iced.rs](https://iced.rs)）走 Elm 式架構、純 Rust、型別安全，但大型自訂元件同樣要自己寫。對這個「大量卡片 + 下載佇列 + 影片預覽 + 設定頁」的 App，Tauri 2 的 Web UI 開發速度與外觀上限最高，且核心 crate 與 UI 解耦（ADR-002、ADR-004）；結論維持 Tauri 2，重點是把 IPC 設計薄、把重活留在 Rust。

---

## 7. 語意陷阱（版本差異、Windows 特有、WebView2 行為）

### A. 版本與建置

1. **3.0 已是 alpha，但不要用。** crates.io 的 `newest_version` 是 3.0.0-alpha.7，stable 仍是 2.13.1（[crates.io/tauri](https://crates.io/crates/tauri)）。Cargo 預設不會選 prerelease，但手動 `cargo add tauri@3` 或抄到 3.x 文件就會中。
2. **MSRV 不一致。** `tauri` 2.13.1 宣告 rust-version 1.92（[crates.io/tauri](https://crates.io/crates/tauri)），plugin 文件頁卻寫 Rust 至少 1.94（[single-instance](https://v2.tauri.app/plugin/single-instance/)、[updater](https://v2.tauri.app/plugin/updater/)）。用 `rust-toolchain.toml` 釘住 CI，不要靠「本機剛好比較新」。
3. **`engines.node: ">= 10"` 不是建議值。** npm metadata 只是下限；官方文件建議 LTS（[Prerequisites](https://v2.tauri.app/start/prerequisites/)、[npm registry](https://registry.npmjs.org/@tauri-apps/cli/latest)）。
4. **CLI 與 API 版本不同步。** `@tauri-apps/api` 2.13.0、`@tauri-apps/cli` 2.13.1、`tauri` crate 2.13.1 各自版本（[release 總表](https://v2.tauri.app/release/)）。
5. **`tauri` crate 本身是 edition 2024。** 本 workspace 也是 edition 2024（根 `Cargo.toml`），沒問題；但混到舊 crate 時要注意。

### B. Windows / WebView2

6. **WebView2 不能靠 Edge Stable。** 正式版只能用 WebView2 Runtime（[發行文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)）。
7. **Runtime 更新要重啟 App。** 常駐下載器會長時間跑舊版；可用 `NewBrowserVersionAvailable` 事件提示使用者（[發行文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)）。
8. **安裝器預設要連網。** `downloadBootstrapper` 是預設；離線環境要換 `offlineInstaller`（+127 MB）（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)）。
9. **MSI 只能在 Windows 建，且要 VBSCRIPT。** `light.exe` 錯誤先查這個（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)、[Prerequisites](https://v2.tauri.app/start/prerequisites/)）。
10. **`useHttpsScheme` 預設 false。** Windows 的 App origin 是 `http://tauri.localhost`；改成 https 會改變 localStorage／IndexedDB／cookie 的位置，舊資料救不回，且 https 頁面不能 mixed content 抓 http（[config.schema.json](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-schema-generator/schemas/config.schema.json)）。這直接影響對來源站與本機代理的 CORS／mixed content 策略。
11. **`additional_browser_args` 會整個覆蓋 wry 預設值。** wry 預設傳 `--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection`，且 `autoplay` 為 true 時再加 `--autoplay-policy=no-user-gesture-required`（[wry webview2 原始碼](https://github.com/tauri-apps/wry/blob/dev/src/webview2/mod.rs)、[tauri webview 原始碼](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/webview/mod.rs)）。一旦你呼叫 `additional_browser_args`，這些都要自己補。
12. **autoplay 預設被 wry 放行**（同上），但這是 Chromium 的 `--autoplay-policy`；若日後改參數，靜音播放才保險。
13. **Fixed Version Runtime 不能放 UNC／網路磁碟**，且 Win10 上 ≥120 版需要 `icacls` 授權；Windows 11 不受此限（[WebView2 發行文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)）。

### C. IPC / 非同步

14. **同步 command 在主執行緒跑。** 任何檔案 IO、解壓、雜湊都可能凍 UI（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
15. **async command 不能帶 `&str`／`State<'_, T>`**，除非回傳 `Result`（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
16. **參數預設是 camelCase。** Rust 的 `invoke_message` 對應 JS 的 `invokeMessage`；要 snake_case 得加 `rename_all = "snake_case"`（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
17. **State 型別錯了是執行時錯誤**，不是編譯錯誤（[State Management](https://v2.tauri.app/develop/state-management/)）。
18. **Event payload 一定是 JSON 字串**，且 event 沒有 capabilities 細控（[Calling Frontend](https://v2.tauri.app/develop/calling-frontend/)）。
19. **`listen()` 回傳 Promise。** 沒 `await` 就呼叫 `unlisten()` 會拿到 Promise 而不是函式（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
20. **async listener 可能亂序。** 官方建議高吞吐／要求順序時改用 Channel（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
21. **`Channel<Vec<u8>>` 不是 raw。** 要 `Channel<InvokeResponseBody>` 或 `Response` 才是 ArrayBuffer（[`Channel` docs.rs](https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html)）。
22. **`invoke_handler` 只能呼叫一次。** 多次呼叫只有最後一次生效；所有 command 要放進同一個 `generate_handler!`（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。
23. **command 名稱全域唯一**，模組前綴不參與名稱；`lib.rs` 根模組的 command 不能 `pub`（[Calling Rust](https://v2.tauri.app/develop/calling-rust/)）。

### D. 安全 / CSP / asset

24. **自訂 command 預設對所有視窗開放**；plugin command 則預設被 capability 擋住（[Capabilities](https://v2.tauri.app/security/capabilities/)）。
25. **CSP 沒設就等於沒有 CSP。** 有設時 Tauri 會自動加 nonce／hash；但 `media-src`、`connect-src` 要自己放行 asset／代理／`ipc:`（[CSP](https://v2.tauri.app/security/csp/)）。
26. **asset protocol 預設關閉。** 要 `app.security.assetProtocol.enable = true` 且設 `scope`；路徑不在 scope 會報 "asset protocol not configured to allow the path"（[Asset protocol scope](https://v2.tauri.app/security/asset-protocol/)）。
27. **asset scope 在 Linux 對 `<video>`／`<audio>` 不生效**（GStreamer 直接讀檔），Windows 則受 scope 管制。跨平台時不要假設行為一致（[config.schema.json](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-schema-generator/schemas/config.schema.json)）。
28. **`.cache` 這類 dot 目錄在 Unix 預設不被 glob 匹配**，但在 Windows 不是問題；若日後跨平台要記得 `requireLiteralLeadingDot`（[Asset protocol scope](https://v2.tauri.app/security/asset-protocol/)）。

### E. 影片

29. **WebView2 桌面沒有原生 HLS**，一定要 hls.js 或 mpv（[hls.js README](https://github.com/video-dev/hls.js)）。
30. **hls.js 需要 CORS。** 來源站不會為 `http://tauri.localhost` 加 header，所以必須經 Rust 代理或自行改 loader（[hls.js README](https://github.com/video-dev/hls.js)）。
31. **hls.js ESM build 不含 worker**，轉封裝跑主執行緒；要設 `workerPath` 或用 UMD build（[hls.js README](https://github.com/video-dev/hls.js)）。
32. **HEVC 在 WebView2 不保證。** hls.js 說 codec 支援取決於執行環境，且 TS 的 HEVC 只在 full build；Windows 端還牽涉系統 HEVC 解碼器與硬體。列為**待實測**，不要先設計成一定能播（[hls.js README](https://github.com/video-dev/hls.js)）。
33. **MKV／AC-3／部分字幕格式 `<video>` 不支援。** 下載成品若是 MKV，預覽要用 mpv（[mpv 手冊](https://mpv.io/manual/stable/)）。
34. **`--wid` 是原生子視窗，蓋在 WebView 上。** 它會縮放到整個 parent；若只要一塊影片區域，得自己建 Win32 child HWND，並在 resize／DPI 變化時同步位置。DOM 控制列無法疊在上面（[mpv 手冊](https://mpv.io/manual/stable/)）。
35. **`--wid` 的 HWND 要轉 `uint32_t`**，負值不被接受；`0` 是桌布特例，桌布輪播可能導致 mpv 退出（[mpv 手冊](https://mpv.io/manual/stable/)）。
36. **mpv 授權。** 預設 GPLv2+；LGPL 模式僅在 `-Dgpl=false` 且官方說主要給 libmpv（[mpv Copyright](https://github.com/mpv-player/mpv/blob/master/Copyright)）。散布前要法律審查；當成獨立程式執行（sidecar）與連結 libmpv 是不同情境。

### F. 更新器 / 安裝包

37. **updater 私鑰丟了就不能再更新。** 公鑰是「內容」不是路徑；私鑰只能放環境變數，`.env` 無效（[Updater](https://v2.tauri.app/plugin/updater/)）。
38. **Windows 安裝更新會自動結束 App。** 要收尾用 `on_before_exit`（[Updater](https://v2.tauri.app/plugin/updater/)）。
39. **`createUpdaterArtifacts` 在 v3 會移除。** v2 先留著，但別把它當永久 API（[Updater](https://v2.tauri.app/plugin/updater/)）。
40. **NSIS 預設 per-user。** updater 的 `quiet` 模式不能提權；per-machine 安裝要管理員（[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)、[Updater](https://v2.tauri.app/plugin/updater/)）。
41. **single-instance 必須是第一個 plugin**（[Single Instance](https://v2.tauri.app/plugin/single-instance/)）。
42. **tray 要開 feature。** 沒加 `tray-icon` feature，API 根本不存在（[System Tray](https://v2.tauri.app/learn/system-tray/)）。
43. **關窗 ≠ 結束。** 若要常駐必須攔 `CloseRequested`；不攔的話預設就是結束行程，tray 圖示也會消失。

---

## 8. 待實測清單（建議的小型 spike）

| # | Spike | 通過標準 |
|---|---|---|
| 1 | WebView2 + hls.js full build 播一個 TS/H.264 的 m3u8（經本機代理） | 可播、可 seek、CPU 可接受 |
| 2 | 同上但換 HEVC TS | 能播，或明確得到 `MEDIA_ERR_SRC_NOT_SUPPORTED` 並記錄 |
| 3 | mpv `--wid` 嵌入 Tauri 視窗的影片區域 | resize／DPI 縮放／點擊其他 UI 都正常，沒有黑塊或搶焦 |
| 4 | 本機代理 vs 自訂 URI scheme | 不觸發防火牆提示、Range／m3u8 改寫正確 |
| 5 | 5000 張卡片 + 縮圖 + 每秒 20 次進度更新 | UI 不掉幀、記憶體穩定 |
| 6 | Channel 進度吞吐 | 合併後每秒 ≤ 10 則，前端無長任務 |
| 7 | NSIS per-user + updater | 更新後重啟、設定與佇列保留 |

---

## 9. 來源

**Tauri 官方**
- [Prerequisites](https://v2.tauri.app/start/prerequisites/)
- [Create a Project](https://v2.tauri.app/start/create-project/)
- [Project Structure](https://v2.tauri.app/start/project-structure/)
- [Frontend Configuration](https://v2.tauri.app/start/frontend/)
- [Architecture](https://v2.tauri.app/concept/architecture/)
- [Process Model](https://v2.tauri.app/concept/process-model/)
- [Inter-Process Communication](https://v2.tauri.app/concept/inter-process-communication/)
- [Calling Rust from the Frontend](https://v2.tauri.app/develop/calling-rust/)
- [Calling the Frontend from Rust](https://v2.tauri.app/develop/calling-frontend/)
- [State Management](https://v2.tauri.app/develop/state-management/)
- [Capabilities](https://v2.tauri.app/security/capabilities/)
- [Asset protocol scope](https://v2.tauri.app/security/asset-protocol/)
- [Content Security Policy](https://v2.tauri.app/security/csp/)
- [System Tray](https://v2.tauri.app/learn/system-tray/)
- [Single Instance](https://v2.tauri.app/plugin/single-instance/)
- [Updater](https://v2.tauri.app/plugin/updater/)
- [Windows Installer](https://v2.tauri.app/distribute/windows-installer/)
- [Release 總表](https://v2.tauri.app/release/)

**Tauri／Wry 原始碼（dev 分支，對應 2.x）**
- [tauri webview_window.rs（`hwnd`）](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/webview/webview_window.rs)
- [tauri webview/mod.rs（`additional_browser_args`）](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/webview/mod.rs)
- [tauri protocol/asset.rs（Range）](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri/src/protocol/asset.rs)
- [tauri config.schema.json](https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-schema-generator/schemas/config.schema.json)
- [wry webview2/mod.rs（autoplay 參數）](https://github.com/tauri-apps/wry/blob/dev/src/webview2/mod.rs)

**API 文件（docs.rs）**
- [`tauri::ipc::Channel`](https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html)
- [`tauri::async_runtime`](https://docs.rs/tauri/latest/tauri/async_runtime/index.html)
- [`tauri` feature flags](https://docs.rs/crate/tauri/latest/features)
- [`TrayIconBuilder`](https://docs.rs/tauri/latest/tauri/tray/struct.TrayIconBuilder.html)

**套件版本**
- [crates.io: tauri](https://crates.io/crates/tauri)
- [crates.io: wry](https://crates.io/crates/wry)
- [crates.io: tauri-plugin-single-instance](https://crates.io/crates/tauri-plugin-single-instance)
- [crates.io: tauri-plugin-updater](https://crates.io/crates/tauri-plugin-updater)
- [npm: @tauri-apps/cli](https://registry.npmjs.org/@tauri-apps/cli/latest)
- [npm: @tauri-apps/api](https://registry.npmjs.org/@tauri-apps/api/latest)

**WebView2（Microsoft）**
- [WebView2 簡介](https://learn.microsoft.com/en-us/microsoft-edge/webview2/)
- [發行 WebView2 Runtime](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)
- [Edge 與 WebView2 的差異](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/browser-features)

**影片**
- [hls.js README](https://github.com/video-dev/hls.js)
- [mpv 手冊](https://mpv.io/manual/stable/)
- [mpv Copyright（授權）](https://github.com/mpv-player/mpv/blob/master/Copyright)
- [libmpv client API](https://github.com/mpv-player/mpv/blob/master/include/mpv/client.h)
- [libmpv examples](https://github.com/mpv-player/mpv-examples/tree/master/libmpv)

**前端效能（Web 平台官方參考）**
- [MDN: content-visibility](https://developer.mozilla.org/en-US/docs/Web/CSS/content-visibility)
- [MDN: img（loading / decoding）](https://developer.mozilla.org/en-US/docs/Web/HTML/Element/img)
- [MDN: requestAnimationFrame](https://developer.mozilla.org/en-US/docs/Web/API/Window/requestAnimationFrame)

**框架比較**
- [Tauri](https://tauri.app/)
- [egui](https://github.com/emilk/egui)
- [Slint](https://slint.dev)
- [iced](https://iced.rs)
