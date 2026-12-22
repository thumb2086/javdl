# npm 發佈準備

查詢日期：2026-12-21。`javdl`、`javdl-cli`、`@javdl/cli`、`@javdl/desktop`、`@javdl/downloader` 在 npm registry 上都還沒有人使用。

## 建議包名

- 主套件：**`@thumb2087/javdl`**（已於 2026-12-22 發佈 0.1.0）。`javdl` 這個未限定名稱被 npm 以「與現有套件 jade 太相似」拒絕（403），scoped 名稱不受此限制，指令仍是 `javdl`。
- 平台 binary：`@thumb2087/javdl-win32-x64` 等（之後需要時再建）。

**注意**：npm 名稱只有在第一次 publish 之後才算保留。若擔心被別人搶走，先在 npm 帳號下發一個 `0.0.1` 佔位版。

## 發佈方式（之後由使用者執行）

1. 建 npm 帳號並登入：`npm login`。
2. 建置 Windows binary：`cargo build --release -p javdl-app`。
3. 把 `target\release\javdl.exe` 複製到 `packaging\npm\native\win32-x64\javdl.exe`。
4. `npm publish`（在 `packaging\npm` 底下）。

目前 `package.json` 沒有列 `optionalDependencies`，等平台套件真的存在再加，避免安裝時去抓不存在的套件。

桌面 App 不會發佈到 npm；`rust/javdl-desktop` 的套件是 `private`。
