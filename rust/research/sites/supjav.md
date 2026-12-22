# SupJav 站點調查（Python → Rust 移植前研究）

調查日期：2026-12-21
調查範圍：`upstream/UAV-Downloader` 與 `upstream/FetchJAV_Public` 的 SupJav 轉接器、其基底類別與相關測試。
本文件只做調查，不修改任何程式碼。

## 引用簡寫

為避免兩個 repo 都有 `supjav.py` / `SiteSupJav.py` 造成歧義，以下簡寫都指專案內的相對路徑：

| 簡寫 | 實際檔案 |
|---|---|
| `UAV/supjav.py` | `upstream/UAV-Downloader/src/uav_downloader/sites/supjav.py` |
| `UAV/base.py` | `upstream/UAV-Downloader/src/uav_downloader/sites/base.py` |
| `UAV/config.py` | `upstream/UAV-Downloader/src/uav_downloader/core/config.py` |
| `UAV/missav.py` | `upstream/UAV-Downloader/src/uav_downloader/sites/missav.py` |
| `UAV/browse.py` | `upstream/UAV-Downloader/src/uav_downloader/apps/browse.py` |
| `UAV/hanime1.py` | `upstream/UAV-Downloader/src/uav_downloader/sites/hanime1.py` |
| `UAV/hls_cache.py` | `upstream/UAV-Downloader/src/uav_downloader/core/hls_cache.py` |
| `UAV/sites_init.py` | `upstream/UAV-Downloader/src/uav_downloader/sites/__init__.py` |
| `UAV/test_supjav.py` | `upstream/UAV-Downloader/tests/test_supjav.py` |
| `UAV/test_supjav_fst.py` | `upstream/UAV-Downloader/tests/test_supjav_fst.py` |
| `UAV/test_supjav_browser_errors.py` | `upstream/UAV-Downloader/tests/test_supjav_browser_errors.py` |
| `FJ/SiteSupJav.py` | `upstream/FetchJAV_Public/M3U8Sites/SiteSupJav.py` |
| `FJ/M3U8Crawler.py` | `upstream/FetchJAV_Public/M3U8Sites/M3U8Crawler.py` |
| `FJ/config.py` | `upstream/FetchJAV_Public/config.py` |
| `FJ/SiteHanime1.py` | `upstream/FetchJAV_Public/M3U8Sites/SiteHanime1.py` |
| `FJ/test_supjav.py` | `upstream/FetchJAV_Public/tests/test_supjav.py` |

## 0. 結論摘要

- SupJav 的影片頁形式固定為 `https://supjav.com/[{zh|ja}/]{數字}.html`，數字是站內貼文 ID，不是 JAV 番號（`UAV/supjav.py:338-339`、`FJ/SiteSupJav.py:261-262`）。
- 轉接器從影片頁只抽 **標題** 與 **播放來源（m3u8 / Streamtape MP4）**；封面設為 `None`，演員、分類、日期在影片頁完全不解析（`UAV/supjav.py:441-445`、`FJ/SiteSupJav.py:375-379`）。
- 播放來源掛在 `a.btn-server[data-link]`，`data-link` 會被**反轉**後送到 `supremejav.com` 的 gateway 解析（`UAV/supjav.py:29,349-352`、`FJ/SiteSupJav.py:25,41-67`）。
- 主要難題不是 HTTP，而是 **不執行遠端 JavaScript 的前提下解讀播放器資料**：Dean Edwards packer、FST 的 `links.hlsN || ...`、VOE 的多層編碼、Streamtape 的 `substring` 拼接（第 7 節）。
- SupJav 的 HLS 片段是 **假 PNG 標頭包住的 MPEG-TS**，必須找到 188-byte 步長的第一個 `0x47` 同步點（`UAV/supjav.py:67-81`、`FJ/SiteSupJav.py:92-106`）。
- 兩份 repo 高度同源，但 UAV 版本明顯較新且較防禦；建議 **以 UAV 為主**，選擇性吸收 FetchJAV 的 gateway 主機清單、鏡像網域與 FST 品質探測（第 6 節）。

---

## 1. 接受的 URL 形式（含鏡像）與影片頁判定

### 1.1 轉接器接受的 URL

兩個版本的類別常數完全相同：

- `website_pattern = r'https://supjav\.com/(?:(?:zh|ja)/)?\d+\.html$'`（`UAV/supjav.py:338`、`FJ/SiteSupJav.py:261`）
- `website_dirname_pattern = r'https://supjav\.com/(?:(?:zh|ja)/)?(\d+)\.html$'`（`UAV/supjav.py:339`、`FJ/SiteSupJav.py:262`）

`validate_url()` 用 `re.match(..., flags=re.I)` 對 `website_dirname_pattern` 取 group 1 當作 `_dirName`（`UAV/base.py:689-694`、`FJ/M3U8Crawler.py:503-508`）。因此：

- 接受：`https://supjav.com/433866.html`、`https://supjav.com/zh/12345.html`、`https://supjav.com/ja/12345.html`（測試：`UAV/test_supjav.py:75-78`）。
- 拒絕：`https://supjav.com/433866.html/x`（`$` 錨定，`UAV/test_supjav.py:79`）、其他站點網址（`UAV/test_supjav.py:80`）。
- `re.I` 讓主機與 `.HTML` 大小寫不敏感，但 **不接受 `www.supjav.com`**；只有瀏覽器 UI 的連結分類用 `(?:www\.)?supjav\.com`（`UAV/browse.py:4743,4749`）。
- `_dirName`（數字 ID）同時是預設下載資料夾與檔名模板的 `code` 後備值（`UAV/base.py:753-760,774-781,101-119`）。

### 1.2 鏡像

| repo | `MIRRORS['supjav']` |
|---|---|
| UAV | `['supjav.com']`（`UAV/config.py:15-19`） |
| FetchJAV | `['supjav.com', 'supjav.net', 'supjav.org']`（`FJ/config.py:12-19`） |

`fetch_with_mirrors()` 會把原 URL 的主機替換成鏡像主機，保留 path/query（`UAV/base.py:163-165,188-204`、`FJ/M3U8Crawler.py:138-140,159-172`）；順序是「原始主機（若在允許清單）→ 上次成功的主機（sticky）→ 其餘鏡像」。重導向若落到允許清單外會被拒絕（`UAV/base.py:239-244`、`FJ/M3U8Crawler.py:205-210`）。注意 `validate_url` 只認 `supjav.com`，所以 `.net`/`.org` 只是同 path 的備援主機，使用者不能直接貼 `.net` URL。

### 1.3 語言前綴

`zh` / `ja` 前綴由 UI 的 `supjav_lang` 決定：中文介面 `zh`、日文 `ja`、英文與其他語言空字串（`upstream/UAV-Downloader/src/uav_downloader/i18n/locales.py:410,805,1594,1782`）。`_with_lang()` 只在 `https://supjav.com/` 開頭時插入語言段（`UAV/supjav.py:795-806`、`FJ/SiteSupJav.py:694-705`）。

### 1.4 影片頁 vs 清單頁

- 影片頁：符合 1.1 的 `\d+\.html`，UI 的 `_is_listing_url()` 明確把它判為非清單（`UAV/browse.py:4739-4750`，測試 `UAV/test_supjav.py:83-89`）。
- 清單頁：其餘 `supjav.com` URL（首頁、`/popular`、`/category/...`、`/?s=...`、`/page/N`）。
- 執行期影片頁驗證很寬鬆：只檢查回應內文含 `data-link`（`UAV/supjav.py:407-409`、`FJ/SiteSupJav.py:279-281`）。這不是結構化驗證，任何含 `data-link` 的頁面都會通過；移植時建議改成檢查 `a.btn-server[data-link]` 或 `<h1>`。

---

## 2. 影片頁欄位抽取

### 2.1 欄位一覽

| 欄位 | 是否抽取 | 做法與引用 |
|---|---|---|
| 標題 | 是 | 第一個 `<h1>` 的純文字；沒有 `h1` 就用 `<title>`；最後 `html.unescape`（`UAV/supjav.py:62-64,441-442`、`FJ/SiteSupJav.py:87-89,375-376`）。測試：`UAV/test_supjav.py:118-125`。 |
| 番號 / code | 否（只有站內 ID） | URL 的數字 ID 當 `_dirName`（`UAV/base.py:753-760`）。`code-only` 檔名模式取標題第一個空白前的 token；模板模式下若該 token 含數字就當 `code`，否則用 `dirname`（`UAV/base.py:87-98,101-119`）。沒有真正的 JAV 番號解析。 |
| 封面 | 否 | `self._imageUrl = None`（`UAV/supjav.py:443`、`FJ/SiteSupJav.py:377`），因此不會下載封面。清單頁的縮圖另外提供給 UI 佇列（`UAV/browse.py:4840`）。 |
| 演員 | 否 | 影片頁沒有解析。 |
| 分類 | 否（只有靜態導覽） | 分類是固定的 `CATEGORIES` 清單（`UAV/supjav.py:772-783`、`FJ/SiteSupJav.py:671-682`），不是影片 metadata。 |
| 日期 | 只有清單頁 | 從 `div.meta` 文字抓 `20\d{2}/\d{1,2}/\d{1,2}`（`UAV/supjav.py:321-325,331`、`FJ/SiteSupJav.py:245-249,255`）。影片頁沒有日期。 |
| m3u8 / MP4 | 是 | 見 2.2。 |

**移植警示**：若 Rust 版想要番號、封面、演員、分類、日期，必須新增解析，不能期望從現有 Python 轉接器搬過來。

### 2.2 m3u8 來源的尋找方式

1. 影片頁解析所有 `a.btn-server[data-link]`，文字轉大寫當名稱，同名稱只取第一個：
   `{SERVER_NAME: data_link}`（`UAV/supjav.py:84-94`、`FJ/SiteSupJav.py:109-119`，測試 `UAV/test_supjav.py:270-278`）。
2. 每個 `data-link` 是 **反轉後的 token**，送到 gateway：
   - UAV：`https://lk1.supremejav.com/supjav.php?c={quote(link[::-1], safe='')}`（`UAV/supjav.py:29,349-352`）。
   - FetchJAV：先試 `lk1`、`lk2`、`supremejav.com` 的 `?c=<reversed>`，再試同樣三個主機的 `?l=<raw>`（`FJ/SiteSupJav.py:41-67`）。
3. gateway 回應是各播放器的嵌入頁，再依播放器解析出 HLS master 或直接 MP4（第 4.4 節）。
4. 伺服器名稱集合：
   - UAV：`EVS, FST, VAS, LUC, VOE, TV, ST`（`UAV/supjav.py:422`）。
   - FetchJAV：`FST/FAST/FPLAYER/FC2STREAM`、`ST/STREAMTAPE/STPLAYER`、`TV/FAV/FAVJAV`（`FJ/SiteSupJav.py:295-297`）。

HLS 內的「變體」不是 SupJav 專屬：master playlist 會依解析度偏好挑 variant（`UAV/base.py:499-525,896-901`）。FST 的變體則由播放器宣告的 `links.hls2/hls3/hls4` OR 鏈決定（`UAV/supjav.py:203-226`）。簽章的 m3u8 query（例如 `t=`、`s=`）必須原樣保留，測試明確認這種情況（`UAV/test_supjav.py:298-307`）。

---

## 3. Headers / Cookies / Referer / User-Agent / 特殊簽章

### 3.1 預設 User-Agent

- 兩邊的 `config.headers` 都是 Chrome 131 on Windows 10 的 UA 字串（`UAV/config.py:11-13`、`FJ/config.py:8-10`）。
- 基底類別的 `_m3u8_headers()` 會合併 `{**headers, **self._extra_headers}`，所以 m3u8、金鑰、片段請求都帶這個 UA（`UAV/base.py:850-852`、`FJ/M3U8Crawler.py:646`）。
- **FetchJAV 的 SupJav 覆寫了 `_m3u8_headers()`，只回 `_extra_headers`**，媒體請求因此不帶預設 UA（`FJ/SiteSupJav.py:381-382`）；UAV 沒有這個覆寫。
- 兩邊優先用 `curl_cffi` 的 `impersonate='chrome'`，並在送請求時 **移除 User-Agent 標頭**，讓 impersonation 自己帶 UA/TLS 指紋（`UAV/supjav.py:38-42`、`UAV/base.py:664-672`、`FJ/M3U8Crawler.py:478-492`）。沒有 curl_cffi 才退回 cloudscraper。

### 3.2 Referer / Origin

| 情境 | Headers | 引用 |
|---|---|---|
| gateway 請求 | `Referer: https://supjav.com/` | `UAV/supjav.py:350-352`、`FJ/SiteSupJav.py:56-59` |
| TV 播放器 | `Referer: https://supjav.com/` | `UAV/supjav.py:394-395`、`FJ/SiteSupJav.py:318-327` |
| FST / VAS / VOE / EVS / LUC | `Referer: <最終嵌入頁 URL>`、`Origin: <scheme://host>` | `UAV/supjav.py:371-374,375-400`、`FJ/SiteSupJav.py:299-316` |
| Streamtape 直接 MP4 | `Referer: <嵌入頁 URL>` | `UAV/supjav.py:429-431`、`FJ/SiteSupJav.py:341-343` |
| 預設/無來源 | `Referer: https://supjav.com/` | `UAV/supjav.py:341,445`、`FJ/SiteSupJav.py:379,382,425` |
| 縮圖下載（UI） | `Referer: https://supjav.com/`＋可選 `cf_clearance`（domain `.supjav.com`） | `UAV/browse.py:1486-1513` |

### 3.3 Cookies / Cloudflare

- 不需要登入 cookie。
- 唯一 cookie 是 **cf_clearance**（加上搭配的 UA），由使用者在設定中提供，按主機存放（`UAV/base.py:206-214,239-244`、`UAV/config.py:788-837`、`FJ/M3U8Crawler.py:174-182`、`FJ/config.py:627-676`）。`fetch_with_mirrors` 會先試「override + cf_clearance」，再試乾淨請求；驗證失敗可退回普通請求（測試 `UAV/test_supjav_browser_errors.py:41-48`）。
- 若 `curl_cffi` 不可用，用 `cloudscraper.create_scraper(...)`（`UAV/supjav.py:38-42`、`FJ/SiteSupJav.py:34-38`）。
- 媒體 CDN（m3u8/片段）不使用頁面的 cf_clearance；遇到 CF 封鎖直接報 `MirrorsBlockedError`（`UAV/base.py:633-656,863-873`）。

### 3.4 特殊簽章

沒有密碼學簽章或登入流程。只有兩層「看起來像簽章」的東西：

1. `data-link` 反轉 + URL 編碼（`UAV/supjav.py:349-352`、`FJ/SiteSupJav.py:45-53`）。這是混淆，不是驗章。
2. m3u8 URL 自帶的 query token。UAV 宣告 `playlist_auth_params = ('t', 's')`，只供 HLS 快取指紋忽略這兩個參數（`UAV/supjav.py:337`、`UAV/hls_cache.py:20-33,36-47`），真正的請求仍保留完整 query。

---

## 4. 特殊流程

### 4.1 清單、分頁、搜尋、分類

- 分類是固定 10 項（最近更新、熱門總榜、本週、本月、無碼、有碼、素人、中英字幕、破壞版）：`UAV/supjav.py:772-783`、`FJ/SiteSupJav.py:671-682`；名稱經 i18n（`UAV/supjav.py:809-812`、`FJ/SiteSupJav.py:708-711`）。
- 搜尋：`https://supjav.com/{lang/}?s=<percent-encoded>`（`UAV/supjav.py:847-853`、`FJ/SiteSupJav.py:740-746`）。
- 分頁規則（`UAV/supjav.py:836-845`、`FJ/SiteSupJav.py:729-738`，測試 `UAV/test_supjav.py:92-98`）：
  - `page <= 1`：原 URL。
  - 搜尋（`?s=` 或 `&s=`）：`https://supjav.com/page/N/?s=...`。
  - 其他 query：`...&page=N`。
  - 路徑型：`.../page/N`。
- 清單頁解析：`div.post` → 第一個 `a[href*=".html"]`；標題取 `title` 屬性或文字；縮圖依序 `data-original` → `data-src` → `src`（排除 `data:`）；日期取自 `div.meta`；以 URL 去重；`duration` 固定空字串（`UAV/supjav.py:303-333`、`FJ/SiteSupJav.py:227-257`，測試 `UAV/test_supjav.py:128-149`）。
- UI 掃清單時逐頁抓，遇空頁或「整頁 URL 集合重複」就停（`UAV/browse.py:4771-4815`）。

### 4.2 Cloudflare 繞過與鏡像輪替

- 指紋層：`curl_cffi impersonate='chrome'`（首選）或 cloudscraper（`UAV/supjav.py:38-42`、`FJ/SiteSupJav.py:34-38`）。
- Cookie 層：cf_clearance + 對應 UA 的 per-host override（第 3.3 節）。
- 主機層：`fetch_with_mirrors` 輪替鏡像、記住成功主機、拒絕 off-allowlist 重導向（`UAV/base.py:177-272`、`FJ/M3U8Crawler.py:152-233`）。
- 429：UAV 對 `supjav` 設 `RATE_LIMIT_WAITS = (10, 20)` 秒；實測約「10 秒內 10 次搜尋」會被 CF 429，影片頁與清單頁不受限；`fetch_with_mirrors` 收到 429 會依序等待 10、20 秒後在同一主機重試（`UAV/config.py:21-27`、`UAV/base.py:215,228-230`）。FetchJAV 沒有這套等待邏輯（`FJ/M3U8Crawler.py:186-193`）。
- FetchJAV 的 `fetch_with_mirrors` 會跑兩輪，兩輪之間清掉 scraper 的 cookies（`FJ/M3U8Crawler.py:170,221-231`）。

### 4.3 影片頁 → 來源解析

UAV（`UAV/supjav.py:402-445`）：

1. `fetch_with_mirrors(..., validate='data-link' in text)`；`blocked` → `MirrorsBlockedError`，其他失敗 → 通用例外。
2. `_server_links()`；空 → 「沒有可用的伺服器來源」。
3. 依序嘗試 `EVS, FST, VAS, LUC, VOE, TV, ST`，每個來源獨立 try/except，單一來源失敗不影響其他來源（`UAV/supjav.py:422-436`，測試 `UAV/test_supjav.py:485-502`）。
4. HLS 來源以 URL 去重後存進 `_hls_sources`；Streamtape 存成 `_direct_url` + `_direct_referer`（`UAV/supjav.py:429-433`）。
5. 若 HLS 與 direct 都沒有 → 例外並列出頁面上的伺服器名稱（`UAV/supjav.py:437-439`）。

FetchJAV（`FJ/SiteSupJav.py:275-379`）：

1. 同樣經 `fetch_with_mirrors` 與 `data-link` 驗證。
2. Streamtape 一律先解析（即使 HLS 可用），以便 HLS 失敗時降級（`FJ/SiteSupJav.py:334-347`）。
3. 下載模式：FST 優先；拿到 m3u8 後用 `_probe_m3u8()` 實際載入 master，失敗才退 TV（`FJ/SiteSupJav.py:349-369,196-224`，測試 `FJ/test_supjav.py:619-643`）。
4. 播放模式（`prefer_site_default=True`）：TV 優先，因為站上播放器預設 TV；FST 只當後備（`FJ/SiteSupJav.py:269-273,349-360`，測試 `FJ/test_supjav.py:685-700`）。

### 4.4 各播放器來源的解析方式

| 來源 | UAV | FetchJAV |
|---|---|---|
| EVS / LUC | `_extract_packed_m3u8()`：解 packer 後找 m3u8（`UAV/supjav.py:118-132,400`）。 | 不支援（只處理 FST/ST/TV）。 |
| FST | `_extract_fc2stream_links()`：讀 `var links={...}` JSON，依播放器宣告的 `links.hlsN || ...` 順序取值；`type:"hls"` 時允許 `.txt`/無副檔名；相對 URL 以最終嵌入頁解析（`UAV/supjav.py:175-227`，測試 `UAV/test_supjav_fst.py:27-142`）。 | `_extract_packed_m3u8()`：直接 regex → 解 packer → `file/src/source/urlPlay` → `_extract_m3u8`（`FJ/SiteSupJav.py:143-170`）。 |
| VAS | 取嵌入路徑最後一段 `filecode`（英數），確認頁面含 `/api/stream`；對同源 `/api/stream`（保留原 query，去掉 `filecode`）POST JSON `{filecode, device:'web', codecs:[]}`，`allow_redirects=False`，讀 `streaming_url`（`UAV/supjav.py:377-391`，測試 `UAV/test_supjav.py:362-378`）。 | 不支援。 |
| VOE | 解 `<script type="application/json">` 內的編碼：ROT13 → 移除噪音字串 → Base64 → 每字元 -3 → 反轉 → Base64 → JSON，取 `source`（`UAV/supjav.py:253-277`，測試 `UAV/test_supjav.py:381-392`）。另有已知的 JS 重導向 `window.location.href='https://.../e/<alnum>'`，最多跟 2 跳且每跳都檢查公開 HTTPS（`UAV/supjav.py:355-370`）。 | 不支援。 |
| TV | `_extract_m3u8()`：優先用 `urlPlay` 後的 URL，否則找第一個 `.m3u8`（`UAV/supjav.py:53-59,394-395`）。 | 相同（`FJ/SiteSupJav.py:78-84,318-327`）。 |
| ST（Streamtape） | 從嵌入頁的 `#robotlink` JS 重組：前綴 + 後綴的 `substring()` 運算，忽略靜態假 token；結果須含 `get_video`（`UAV/supjav.py:97-115`，測試 `UAV/test_supjav.py:281-295`）。 | 相同（`FJ/SiteSupJav.py:122-140`）。 |

UAV 的 `_fetch_embed()` 對 gateway 回應 **手動處理重導向**：每一跳都驗證公開 HTTPS、`allow_redirects=False`、最多 6 跳（`UAV/supjav.py:230-250`，測試 `UAV/test_supjav.py:428-455`）。FetchJAV 的 gateway 直接用 `allow_redirects=True`，沒有逐跳驗證（`FJ/SiteSupJav.py:54-64`）。

### 4.5 多來源下載與 HLS 金鑰

UAV：

- `start_download()` 依序對每個 `_hls_sources` 呼叫基底下載；單一來源失敗就換下一個，全部失敗才落到 Streamtape direct MP4（`UAV/supjav.py:454-478`，測試 `UAV/test_supjav.py:458-482`）。每個來源有自己的 playlist-bound 快取。
- `_create_m3u8()` 支援 **逐片段金鑰**（`EXT-X-KEY` 的作用範圍到下一個宣告），只接受 `AES-128` + `keyformat` 為 `identity`/空，金鑰必須 16 bytes，IV 必須是 `0x` 開頭的十六進位；同一 URI 的金鑰只抓一次（`UAV/base.py:903-943`）。
- 沒顯式 IV 時，IV = 片段 media sequence（含 `#EXT-X-MEDIA-SEQUENCE` 起始值），以 16-byte big-endian 表示（`UAV/base.py:903-905,945-961`）。
- 金鑰請求沿用 m3u8 的 Referer/Origin；金鑰回應若被 CF 阻擋會轉成 `MirrorsBlockedError`（`UAV/base.py:924-935`）。
- 解密後才做 `_transform_segment()`（去假 PNG 標頭），再驗證 TS，最後視需要移除 CBC padding（`UAV/base.py:1194-1211`）。

FetchJAV：

- `start_download()`：先 HLS，失敗且存在 Streamtape 才 `cleanup_temp()` 後降級 direct MP4（`FJ/SiteSupJav.py:391-404`）。
- `_create_m3u8()` **只取第一個金鑰**（`for key in m3u8obj.keys` 後 `break`），沒有 method/keyformat/長度/IV 格式檢查（`FJ/M3U8Crawler.py:691-709,726-737`）。多金鑰播放清單會用錯金鑰。
- **先 `_transform_segment()` 再 AES 解密**（`FJ/M3U8Crawler.py:905-908`），與 UAV 相反。UAV 的註解明確指出 LUC 是整段加密，先剝殼會毀掉所有有效片段（`UAV/base.py:1198-1200`）。
- 沒有 CBC padding 移除。

共同點：

- 假的 PNG 標頭：從第一個 `0x47` 開始，往後每 188 bytes 檢查 5 次同步；找不到就回空 bytes（`UAV/supjav.py:67-81`、`FJ/SiteSupJav.py:92-106`，測試 `UAV/test_supjav.py:152-170`）。
- 片段驗證：非空、長度 ≥188、第一 byte 為 `0x47`（`UAV/base.py:324-325`）。
- 最後輸出 `.mp4`（`UAV/base.py:834-835`）。

### 4.6 Streamtape 直接 MP4 下載

- 先 `Range: bytes=0-0` 探測是否回 206 且 `Content-Range` 正確；支援就切成最多 4 段並行下載（`UAV/supjav.py:550-587`、`FJ/SiteSupJav.py:458-492`）。
- 每段最多重試 4 次、延遲 1s × 次數；失敗就整體退回單連線續傳（`UAV/supjav.py:593-687,510-525`、`FJ/SiteSupJav.py:501-590,428-440`）。
- 單連線：用 `.part` 大小續傳，要求 206 且起點吻合，支援 200 全量；完成前檢查 ≥98% 才算成功（`UAV/supjav.py:689-765,536-538`、`FJ/SiteSupJav.py:592-664,447-449`）。
- FetchJAV 在 `_download_direct()` 開頭把 `self._cancel_job = False`（`FJ/SiteSupJav.py:417`），會清掉取消旗標；這是 bug，移植時不要照搬。UAV 沒有這行（`UAV/supjav.py:488-495`）。

---

## 5. 錯誤處理與邊界

| 情況 | UAV | FetchJAV |
|---|---|---|
| CF 阻擋頁面 | `reason == 'blocked'` → `MirrorsBlockedError`（`UAV/supjav.py:410-411`） | 相同（`FJ/SiteSupJav.py:282-283`） |
| 頁面無法辨識/改版 | 例外「頁面解析失敗（版面改版或影片不存在）」（`UAV/supjav.py:412-413`） | 相同（`FJ/SiteSupJav.py:284-285`） |
| 沒有 server anchor | 例外「沒有可用的伺服器來源」（`UAV/supjav.py:417-418`） | 相同（`FJ/SiteSupJav.py:289-290`） |
| 所有來源失效 | 例外並列出 server 名稱（`UAV/supjav.py:437-439`） | 例外「無可用下載來源（FST/TV...）」（`FJ/SiteSupJav.py:371-373`） |
| 單一來源失敗 | 吞掉，繼續下一個（`UAV/supjav.py:434-436`） | 依 fallback 流程處理（`FJ/SiteSupJav.py:299-369`） |
| m3u8 非 200 | 例外（`UAV/base.py:861-865`） | 例外（`FJ/M3U8Crawler.py:648-654`） |
| m3u8 是 CF 封鎖 | `MirrorsBlockedError`（`UAV/base.py:863-864,872-873`） | `MirrorsBlockedError`（`FJ/M3U8Crawler.py:661-662`） |
| m3u8 內容不是播放清單 | 例外「可能被阻擋或改版」（`UAV/base.py:867-874`） | 相同（`FJ/M3U8Crawler.py:663`） |
| 播放清單零片段 | 例外（`UAV/base.py:939-940`） | 例外（`FJ/M3U8Crawler.py:723-724`） |
| 403 / 429 | 頁面層：429 等 10/20 秒重試；403 只在有 CF 證據時視為阻擋（`UAV/base.py:167-175,228-230`） | `_is_cf_interstitial()` 把任何 403/429/503 都當 CF 阻擋（`FJ/M3U8Crawler.py:142-150`）；`fetch_with_mirrors` 不檢查其他 4xx/5xx（`FJ/M3U8Crawler.py:196-219`） |
| 傳輸錯誤 | 每主機 1 次重試；全失敗丟 `RuntimeError`（`UAV/base.py:219-227,257-271`） | 每主機 1 次重試；最後可能回 `blocked`（`FJ/M3U8Crawler.py:186-194,233`） |
| 清單頁抓不到 | `fetch_page` 拋 `RuntimeError`（`UAV/supjav.py:826-834`，測試 `UAV/test_supjav_browser_errors.py:51-55`） | `fetch_page` 回 `[]`（`FJ/SiteSupJav.py:718-727`） |
| 清單頁是合法空搜尋 | 以 `body.search-no-results` / `section.no-results` 判定為空，不回錯誤（`UAV/supjav.py:816-819,821-825`，測試 `UAV/test_supjav_browser_errors.py:64-70`） | 沒有這個判定 |
| 缺少標題 | `<title>` 後備；最後可空（`UAV/supjav.py:62-64`） | 相同（`FJ/SiteSupJav.py:87-89`） |
| 目標名為空 | 用 `_dirName` 清理後的值，否則 `'video'`（`UAV/base.py:777-781`） | 相同邏輯（`FJ/M3U8Crawler.py:574-578`） |
| 片段失敗 | 6 輪重試、延遲 1.5s 起、上限 6s；記錄失敗原因（`UAV/base.py:685-687,1132-1143,1299-1338`） | 同輪數設定（`FJ/M3U8Crawler.py:499-501`），單片段失敗直接回 `False`（`FJ/M3U8Crawler.py:933-934`） |
| 直接下載不完整 | <98% 就刪 `.part` 並報錯；儲存裝置錯誤會保留 partial（`UAV/supjav.py:526-538`） | <98% 刪檔報錯；例外一律刪 `.part`（`FJ/SiteSupJav.py:441-449`） |

其他邊界：

- `fetch_with_mirrors` 的 `validate()` 例外會被當成 False，不中斷其他嘗試（`UAV/base.py:249-252`）。
- UAV 對 `data-link` 驗證失敗但頁面「真的存在」時回 `'empty'`，全都被 CF 攔截時才回 `'blocked'`（`UAV/base.py:272`）。
- FetchJAV 的驗證器只看 `div.post a[href*=".html"]`，不檢查 HTTP 狀態，因此 500 但內容像清單頁時仍可能被接受（`FJ/SiteSupJav.py:715-719`）；UAV 有 2xx 檢查（`UAV/supjav.py:821-825`）。

---

## 6. 兩份 repo 的差異與建議以哪份為準

### 6.1 差異表

| 項目 | UAV | FetchJAV | 移植取向 |
|---|---|---|---|
| 鏡像網域 | 只有 `supjav.com`（`UAV/config.py:18`） | `.com/.net/.org`（`FJ/config.py:15`） | 採用 FetchJAV 的三個網域 |
| Gateway 主機 | 只有 `lk1` + `?c=`（`UAV/supjav.py:29`） | `lk1`/`lk2`/`supremejav.com` + `?c=`、`?l=`（`FJ/SiteSupJav.py:41-53`） | 採用 FetchJAV 的多主機 |
| 來源涵蓋 | EVS/FST/VAS/LUC/VOE/TV/ST（`UAV/supjav.py:422`） | FST/ST/TV（含別名）（`FJ/SiteSupJav.py:295-297`） | 採用 UAV |
| FST 解析 | 靜態 `links` JSON + 播放器 OR 鏈（`UAV/supjav.py:175-227`） | 通用 regex / packer（`FJ/SiteSupJav.py:143-170`） | 採用 UAV |
| 是否探測 FST | 否 | `_probe_m3u8`，失敗退 TV（`FJ/SiteSupJav.py:196-224,364-367`） | 可選擇性移植 |
| 播放模式 TV 優先 | 否 | `_prefer_site_default`（`FJ/SiteSupJav.py:269-273,357-360`） | 若要「預覽播放」可移植 |
| 429 等待 | 有 `(10, 20)` 秒（`UAV/config.py:25-27`、`UAV/base.py:228-230`） | 無 | 採用 UAV |
| CF 判定 | 看 marker/cf-ray，不只看狀態碼（`UAV/base.py:167-175`） | 403/429/503 一律視為 CF（`FJ/M3U8Crawler.py:142-150`） | 採用 UAV |
| 重導向/SSRF 防護 | 逐跳驗證公開 HTTPS、上限 6 跳（`UAV/supjav.py:135-167,230-250`，測試 `UAV/test_supjav.py:395-455`） | 無（`FJ/SiteSupJav.py:54-64`） | 採用 UAV |
| 逐片段金鑰 | 有（`UAV/base.py:903-943`） | 只取第一個（`FJ/M3U8Crawler.py:691-709`） | 採用 UAV |
| 解密/去殼順序 | 先解密再 `_transform_segment`（`UAV/base.py:1194-1211`） | 先去殼再解密（`FJ/M3U8Crawler.py:905-908`） | 採用 UAV |
| CBC padding 處理 | 有（`UAV/base.py:1205-1211`） | 無 | 採用 UAV |
| 清單頁錯誤語意 | 拋錯；辨識真正空搜尋（`UAV/supjav.py:814-834`） | 失敗回 `[]`（`FJ/SiteSupJav.py:713-727`） | 採用 UAV |
| HLS 快取授權參數 | `playlist_auth_params=('t','s')`（`UAV/supjav.py:337`） | 無 | 採用 UAV（若 Rust 版有續傳快取） |
| 檔名模板 | 支援 `filename_template`（`UAV/base.py:737-739,767-773`） | 不支援（`FJ/M3U8Crawler.py:510-559`） | 視 Rust 需求 |
| 解析度偏好 | 每個 job 的 `self._resolution_pref`（`UAV/base.py:740-745,899`） | 模組全域 `_resolution_pref`（`FJ/M3U8Crawler.py:352,687`） | 採用 UAV（避免並行 job 互相影響） |
| 媒體請求 UA | `_m3u8_headers()` 合併預設 UA（`UAV/base.py:850-852`） | SupJav 覆寫成只有 `_extra_headers`（`FJ/SiteSupJav.py:381-382`） | 採用 UAV |
| 直接下載的取消旗標 | 尊重 `_cancel_job`（`UAV/supjav.py:488-548`） | 開頭重設 `_cancel_job=False`（`FJ/SiteSupJav.py:417`） | 避開 FetchJAV 的 bug |
| 清單抓取重試 | 單輪 | 兩輪、中間清 cookie（`FJ/M3U8Crawler.py:170,221-231`） | 不必要，可略 |

### 6.2 建議

**以 UAV 為主要移植基準。** 理由：

- 它是兩者中較新的演進版，涵蓋 2026 年新增的 EVS/VAS/LUC/VOE 來源（`UAV/supjav.py:84-86`）。
- 它對「多金鑰 HLS」、「解密後再去殼」、「重導向驗證」、「429 等待」都有正確處理，且測試覆蓋明確（`UAV/test_supjav.py`、`UAV/test_supjav_fst.py`）。
- FetchJAV 的優勢集中在：多 gateway 主機、三個鏡像網域、FST 品質探測、播放模式 TV 優先。前兩項建議直接吸收；後兩項依 Rust 版是否需要「播放」或「保證 1080p」再決定。

不建議以 FetchJAV 為主，因為它的「先去殼再解密」（`FJ/M3U8Crawler.py:905-908`）、「只取第一個金鑰」（`FJ/M3U8Crawler.py:691-709`）與「重設 cancel 旗標」（`FJ/SiteSupJav.py:417`）都會造成實際錯誤。

---

## 7. 難以直接移植的動態 code

以下都是「不執行遠端 JavaScript、只用 Python 靜態解讀」的邏輯，Rust 版必須逐一重寫並保留相同的防護。

1. **Dean Edwards packer 解包** `_unpack_js_eval()`（`UAV/missav.py:20-45`）
   - 以 regex 取出 `p,a,c,k,keys`，自建 base-a 數字系統的 lookup，再做 token 替換。
   - 防護：`base` 必須 2..62、`c` 上限 200000，避免無限迴圈/巨量配置（`UAV/missav.py:29-33`）。
   - SupJav（`UAV/supjav.py` 的 `_extract_packed_m3u8`、`_extract_fc2stream_links`）與 Hanime1 都共用它；`UAV/hanime1.py:403` 繼承 `SiteSupJav`，`FJ/SiteHanime1.py:377` 也繼承 SupJav，移植時要把它做成可重用的模組。

2. **FST 播放器選擇邏輯** `_extract_fc2stream_links()`（`UAV/supjav.py:175-227`）
   - 不是單純找 `.m3u8`：要先找到 `var/let/const links = <JSON>`，再找 `sources:[{... file: links.hls4 || links.hls3 || ... type:"hls"}]`，最後依 OR 鏈順序取值。
   - 需要處理 `type` 在 `file` 前後、單/雙引號、`//cdn...` 相對 URL、JSON 內含 `{}`、非字串值。測試 `UAV/test_supjav_fst.py:27-142` 是很好的規格書。
   - 明確禁止執行 `fetch(...)` 之類的動態資料（`UAV/test_supjav_fst.py:129-142`）。

3. **VOE 解碼鏈** `_extract_voe_m3u8()`（`UAV/supjav.py:253-277`）
   - `ROT13 → 移除 8 種噪音字串 → Base64 → 每字元 -3 → 反轉 → Base64 → JSON`。
   - 必須嚴格驗證 Base64、限制 JSON 型別，失敗就跳過，不能 panic。

4. **Streamtape `#robotlink` 重組** `_streamtape_direct_url()`（`UAV/supjav.py:97-115`）
   - 解析 `innerHTML = 'PREFIX' + ('SUFFIX').substring(a).substring(b)`，依序套用 substring 偏移，最後要求含 `get_video`。
   - 這是算術，不是 eval；Rust 版可照抄語意。

5. **VAS 同源 API**（`UAV/supjav.py:377-391`）
   - 從嵌入 URL 取 `filecode`，保留原 query 但移除 `filecode`，POST JSON。要防止把本機/私有位址當成 API 端點（`UAV/supjav.py:135-167`、測試 `UAV/test_supjav.py:411-417`）。

6. **Gateway token 反轉**（`UAV/supjav.py:349-352`、`FJ/SiteSupJav.py:45-53`）
   - `data-link[::-1]` 再 percent-encode；不是加密。

7. **HTML 依賴**：整個轉接器靠 `div.post`、`div.meta`、`a.btn-server[data-link]`、`h1` 等 CSS selector。站方改版就整組失效，Rust 版應把 selector 集中成常數並準備 fallback。

8. **死碼**：`_extract_tv_link()` 只在測試被引用，正式流程用 `_server_links()`（`UAV/supjav.py:45-50,416`、`FJ/SiteSupJav.py:70-75,288`）。移植時可省略，但若要維持測試相容可保留。

9. **m3u8 base URI 細節**：UAV 保留最終回應 URL 當 child URI 的解析基準，避免 query-only 片段解析錯誤（`UAV/base.py:875-891`）；Rust 的 HLS parser 要重現這個行為。

---

## 8. Rust 移植的最小驗收清單

1. URL：`supjav.com`（不分大小寫）＋可選 `zh/ja`＋`\d+.html`，錨定結尾；`www` 與 `.net/.org` 的行為需明確定義（建議解析時允許鏡像、儲存時正規化到 `.com`）。
2. 影片頁：抓到 `a.btn-server[data-link]`、`h1` 標題、標題 HTML entity 解碼。
3. Gateway：反轉 token，多主機（`lk1`,`lk2`,`supremejav.com`），`?c=` 與 `?l=` 兩種形式。
4. 播放器解析：TV、FST（靜態 links + OR 鏈）、VOE、VAS、EVS/LUC（packer）、ST。
5. 安全：只接受公開 HTTPS、拒絕私有/本機位址、逐跳重導向驗證、最多 6 跳。
6. HLS：master variant 選擇、逐片段 `EXT-X-KEY`（AES-128/identity）、16-byte key、IV 與 media sequence、假 PNG 去殼（解密後）、CBC padding、TS 驗證。
7. 重試：頁面 429 等待、片段 6 輪、直接下載 range 4 段 + 4 次重試 + 單連線續傳。
8. 錯誤：CF 阻擋、改版、缺欄位、無來源要有可區分的錯誤型別，不要把「抓取失敗」誤報成「空清單」。
9. 測試：以 `UAV/test_supjav.py`、`UAV/test_supjav_fst.py`、`UAV/test_supjav_browser_errors.py` 的案例為 Rust 測試藍本。
