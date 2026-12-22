# CI/CD 設計

對應 ADR-011。CI 已實作於 `.github/workflows/ci.yml`；Release 流程在桌面 App 骨架出現後接上。

## 持續整合（已實作）

| Job | Runner | 內容 |
|---|---|---|
| `rustfmt` | ubuntu-latest | `cargo fmt --all -- --check` |
| `clippy + test` | windows-latest | `cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --all-targets` |

- Rust 快取：`Swatinem/rust-cache@v2`（workspaces: `. -> target`）。
- 工具鏈：`dtolnay/rust-toolchain@stable`。
- 同一個 PR 的新 push 會取消舊的執行（concurrency）。

## 發佈（設計完成，待 App 骨架）

觸發：推送 `v*` tag（例如 `v0.1.0`）。
1. `windows-latest`，checkout、`rust-toolchain`、`rust-cache`。
2. 前端：`npm ci`、`npm run build`（Tauri 前端）。
3. `tauri-apps/tauri-action@v0`：
   - `projectPath` 指向 Tauri 專案。
   - 產出 NSIS（`.exe`）與 MSI（`.msi`）。
   - 產生 updater 產物與簽章（`latest.json`）。
   - 建立 GitHub Release，附上所有產物。
4. 環境變數（GitHub Secrets）：
   - `TAURI_SIGNING_PRIVATE_KEY`（私鑰；本機備份在 `C:\Users\CPXru\.thumb-secrets\javdl-updater.key`，絕不進 repo）
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`（目前金鑰沒有密碼，留空）
   - `GITHUB_TOKEN`（Actions 內建）
5. `includeUpdaterJson: true`：Release 會附上 `latest.json`，App 的更新檢查就是讀它。
6. App 內「更新檢查網址」填 `https://github.com/<owner>/<repo>/releases/latest/download/latest.json`。
7. 版本：**tag 是唯一來源**，建置前由 `scripts/set-version.mjs --tag <tag>` 注入到
   `Cargo.toml`、`tauri.conf.json`、`rust/javdl-desktop/package.json`（含 lock）與
   `packaging/npm/package.json`；CI 另以 `--check` 驗證各檔案版本一致。
   npm 發佈在同一個 tag 觸發（`publish.yml`），已存在的版本會自動略過。

## 之後可加

- `cargo deny`（授權與安全公告）與 `cargo audit`。
- 前端 lint／typecheck／測試。
- macOS（arm64、x86_64）與 Linux matrix；目前 Windows 優先。
- Authenticode 程式碼簽章（需要憑證，屬使用者決定）。
- 分支保護：要求 `rustfmt` 與 `clippy + test` 全綠。

## 原則

- 憑證只放 GitHub Secrets，不進 repo、不寫進日誌。
- 快取只快取 registry 與編譯結果，不快取簽章產物。
- Release 產物一律可重現：tag 對應唯一版本。
