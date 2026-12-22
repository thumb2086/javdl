# Huangguo（黃果短劇／漫劇）站點 adapter 調查

調查日期：2026-12-21。只做調查，不改程式碼。

來源（UAV 專案內相對路徑）：

- `upstream/UAV-Downloader/src/uav_downloader/sites/huangguo.py`（站點 adapter 本體，755 行）
- `upstream/UAV-Downloader/src/uav_downloader/apps/huangguo_collection.py`（作品合集建置）
- `upstream/UAV-Downloader/src/uav_downloader/sites/base.py`（`M3U8Crawler` 基底）
- `upstream/UAV-Downloader/src/uav_downloader/core/video_identity.py`、`core/config.py`、`core/hls_cache.py`
- `upstream/UAV-Downloader/src/uav_downloader/apps/watch.py`、`apps/browse.py`、`apps/watch_categories.py`、`apps/downloads.py`
- `upstream/UAV-Downloader/tests/test_huangguo.py`、`tests/test_huangguo_collection.py`（離線 fixture，等於行為規格）
- FetchJAV：`upstream/FetchJAV_Public/`（沒有對應 adapter，詳見第 6 節）

---

## 0. 結論摘要

| 主題 | 結論 |
|---|---|
| 站點性質 | 純 HTTP 的公開短劇站，不需要瀏覽器、帳號、JS 執行或 challenge 破解 |
| URL 身分 | `/video/{series}/` 與 `/video/{series}/ep-{n}/`；根頁就是 EP1，`ep-1` 正規化回根頁 |
| 主要資料 | 頁面內 `script#videoInitialData` JSON；集數清單從 `[data-web-play]` 的錨點展開 |
| 播放來源 | JSON 的 `videoSrc`；若為空，POST 匿名端點 `/api/videos/{id}/episodes/{ep}/playback` 取 `streams.main` |
| 驗證 | 無登入、無 cookie 依賴；送出 `Referer`／`Origin`，某些 CDN 資源外加 `x-cdn-auth`／`x-cdn-app` |
| 媒體格式 | 只支援一般 HLS + MPEG-TS 分段；明確拒絕 fMP4（`#EXT-X-MAP`／`.m4s`／`.mp4`）與 DASH |
| 特殊功能 | 列表展開成全集、日期基準篩選、EP1…N 合集合併（`build_collection`）、多層快取與續傳 |
| FetchJAV | 沒有 Huangguo adapter（grep `huangguo|黃果|黄果` 無結果）；這是 UAV 獨有站點 |
| 移植難點 | BeautifulSoup 選擇器語意、`requests` 例外分類、thread-local 控制狀態、metadata 快取去重、m3u8 套件的隱含 key／IV 行為、Watcher 的合集流程 |

---

## 1. 接受的 URL 形式與判定

### 1.1 作品頁／分集頁

- 站點根：`https://huangguoai.com`；允許 `huangguoai.com` 與 `www.huangguoai.com`（`huangguo.py:34-35`）。
- 分集路徑的正式 regex：`/video/([1-9][0-9]*)(?:/ep-([1-9][0-9]*))?/?`（`huangguo.py:36`）。
  - series id 必須是不含前導 0 的正整數；`ep` 可省略（代表第 1 集）。
  - `ep-0`、`ep-03` 都不符合。
- `_parts()` 先拒絕含空白、反斜線、控制字元的字串，長度上限 8192；只接受 `https`、無 userinfo、port 只能是 `None` 或 443（`huangguo.py:191-204`）。
- `_video_parts()` 再要求：`huangguo_video_code(url)` 非空、hostname 在 `_HOSTS`、且沒有 query／fragment、路徑符合 `_VIDEO_PATH`（`huangguo.py:207-216`）。因此 `?ep=3`、`?utm_source=...`、`#player` 全部不接受。
- 身分碼由 `video_identity.huangguo_video_code()` 產生：`huangguo-{series}-ep-{n}`，根頁視為 EP1；它也重複同一套 https／host／port／無 query／fragment 檢查（`video_identity.py:103-125`）。
- `SiteHuangguo.validate_url()` 直接回傳上述身分碼（`huangguo.py:541-543`）；`website_pattern` 與 `website_dirname_pattern` 是同一條分集 regex（`huangguo.py:538-539`）。
- 正規化 `canonical_url()`：統一成非 www 根網域，且 `ep-1` 會被省略（`huangguo.py:219-225`）。測試明確驗證 `https://www.huangguoai.com/video/42/ep-3/` → `https://huangguoai.com/video/42/ep-3/`，`ep-1` → 根頁（`tests/test_huangguo.py:20-30`）。
- 拒絕案例（http、子網域詐騙、userinfo、非 443 port、`ep-0`、`ep-03`、額外路徑、query、fragment、換行、`%2e%2e`、反斜線、`/newest`）列在 `tests/test_huangguo.py:33-55`。

### 1.2 列表頁（頻道／搜尋）

- `_LIST_PATH`：`/(?:ai-duanju|ai-manju)(?:/[1-9][0-9]*)?/?` 或 `/search/video/[^/]+(?:/[1-9][0-9]*)?/?`（`huangguo.py:37-39`）。
- `HuangguoBrowser.is_listing_url()` 要求 https、hostname 在 `_HOSTS`、無 query／fragment、路徑符合上述 regex（`huangguo.py:643-647`）。
- 只有兩個頻道：`AI 短劇` → `/ai-duanju/`、`AI 漫劇` → `/ai-manju/`（`huangguo.py:637-640`、`watch_categories.py:255-260`）。
- 分頁 URL 規則：`page_url(base, page)` 先去掉既有的頁碼段，再對 page>1 接上 `/{page}/`；搜尋路徑是 5 段，頻道是 3 段，避免把數字搜尋詞誤認成頁碼（`huangguo.py:734-744`）。
- 搜尋 URL：`/search/video/{quote(query, safe='')}/`；空查詢回第一個頻道（`huangguo.py:746-751`）。

---

## 2. 從頁面抽取的欄位

| 欄位 | 來源 | 位置 |
|---|---|---|
| 標題 | `videoInitialData.title`，經 `_clean` 空白壓縮並截斷 1000 字 | `huangguo.py:449-452`、`567-570` |
| 作品 id／集數 | 由 URL 取得，並與 JSON 的 `id`／`ep` 交叉驗證 | `huangguo.py:360-373` |
| 集數清單 | 作品頁 `[data-web-play] a.hg-web-play__ep[data-ep-id][href]` | `huangguo.py:679-696` |
| 封面 | **刻意不取**：站方縮圖走另一套加密圖片協定，adapter 設 `_imageUrl = None` | `huangguo.py:571-573` |
| 更新日期（列表） | 卡片 `[data-ep-at]`（epoch 秒），轉台北時區日期 | `huangguo.py:521-522`、`460-471` |
| 更新日期（詳情） | `script[type="application/ld+json"]` 中 `WebPage`／`VideoObject` 的 `dateModified` | `huangguo.py:474-497` |
| m3u8 來源 | JSON `videoSrc`，或匿名 playback 端點的 `streams.main` | `huangguo.py:376-446`、`549-586` |
| CDN 授權 | playback `cdn.authKey`／`authValue`／`app`／`m3u8Enabled`／`otherEnabled` | `huangguo.py:555-583` |
| 檔名 | `{huangguo-…-ep-n} {title}` | `huangguo.py:570` |

### 2.1 頁面 JSON 的驗證

- 只認 `script#videoInitialData[type="application/json"]`，內容上限 1 MiB，且必須是合法 JSON（`huangguo.py:360-366`）。
- JSON 的 `id` 必須等於 URL 的 series、`ep` 必須等於 URL 的集數；否則一律 `ValueError('Huangguo public episode metadata is invalid')`（`huangguo.py:367-373`）。測試涵蓋 `id` 不符、`ep` 不符、`ep: True`、`ep: 1.5`（`tests/test_huangguo.py:103-106`）。
- 內嵌 script **只當 JSON 解析，絕不執行**；`window.attack()` 會被當成無效 JSON 拒絕（`tests/test_huangguo.py:109-113`）。

### 2.2 集數展開

- 只接受同時具備 `data-ep-id` 與 `href` 的 `<a class="hg-web-play__ep">`（`huangguo.py:679`）。
- 每個錨點 URL 先正規化，再要求：可解析、series 與目前作品相同、`data-ep-id` 與 URL 的集數相同、不重複（`huangguo.py:681-685`）。
- 標題固定是 `{作品標題} - EP {n}`；item 另外帶 `episode`、`series_id`、`_source_listing_url`（`huangguo.py:689-693`）。
- 完全沒有可播連結 → `ValueError('Huangguo has no public playable episode links')`（`huangguo.py:694-695`）。
- 上限 1000 集（`huangguo.py:43`、`687-688`）。
- **注意**：`episode` 存的是字串，最後 `sorted(..., key=item['episode'])` 是字串排序（`huangguo.py:692`、`696`），所以顯示順序會是 `1, 10, 2, …`。合集流程之後會轉 int 重排（`huangguo_collection.py:47-48`、`78`），但純瀏覽／下載佇列會看到這個字串序。移植時要決定是否保留原行為。

### 2.3 更新日期

- `_date()`（`huangguo.py:460-471`）：
  - bool、0、負數 → 空字串（不當成 1970-01-01）。測試：`tests/test_huangguo.py:365-367`。
  - 數字或純數字字串 → 當 epoch 秒，轉 `Asia/Taipei`（UTC+8，`huangguo.py:41`）的日期。
  - 其他字串 → `datetime.fromisoformat`，有 tz 就轉台北，沒有就原樣取日期。
- 詳情頁 `_detail_date()` 只接受 `WebPage`／`VideoObject` 的 `dateModified`（含 `@graph` 巢狀），不採用 `datePublished`，也不採用 `WebSite`（`huangguo.py:474-497`；測試 `tests/test_huangguo.py:370-374`）。
- 註解明說 initial payload 的 `time` 是「作品建立時間」而不是分集時間，所以完全不使用（`huangguo.py:474-476`）。
- `_revision()` 只接受純數字（1–20 位）的 `data-ep-at`，作為列表資料的版本鍵（`huangguo.py:455-457`）。

### 2.4 m3u8 來源與匿名播放取址

`SiteHuangguo.get_url_infos()`（`huangguo.py:545-586`）流程：

1. `self._url = canonical_url(self._url)`，重置 `_m3u8url`、`_cdn`（`huangguo.py:546-548`）。
2. 抓作品頁 HTML，解析 initial JSON（`huangguo.py:549-550`）。
3. 若 JSON 含 `videoApi`／`videoKey`／`videoIv` → 私密播放器，直接拒絕（`huangguo.py:551-552`）。
4. 若沒有 `videoSrc` → 呼叫 `_playback_data()`（`huangguo.py:553-562`）。
5. 來源必須是公開 https，且路徑以 `.m3u8` 結尾（`huangguo.py:563-566`）。
6. 標題必填，否則報錯（`huangguo.py:567-569`）。
7. 只在使用 `cdnAuthKey == 'x-cdn-auth'`（不分大小寫）、value／app 有值、長度與控制字元檢查都通過時才建立 `_cdn`；若 flag 為真但 metadata 無效則報錯（`huangguo.py:574-583`）。
8. 記錄 media origin（hostname, port）與 `_m3u8url`（`huangguo.py:584-586`）。

`_playback_data()`（`huangguo.py:376-446`）的細節：

- 端點：`{root}/api/videos/{series}/episodes/{ep}/playback`（`huangguo.py:390`）。
- 先驗證 series 長度 ≤19、≤ i64 max，集數 ≤ i32 max（`huangguo.py:387-389`）。
- 使用獨立 session，並在請求前後 `session.cookies.clear()`（`huangguo.py:391-392`、`446`）。
- 整個操作有 25 秒 deadline（`huangguo.py:395`），POST body 是 `{}`，`allow_redirects=False`、`stream=True`（`huangguo.py:399-404`）。
- 請求標頭只有 `User-Agent`（來自 config）、`Referer`（目前分集頁）、`Origin`（站點根）（`huangguo.py:402-403`）。
- 先做公開目的地驗證（DNS 解析後拒絕非全域 IP）（`huangguo.py:396`、`242-253`）。
- `cf-mitigated: challenge` → `MirrorsBlockedError`（`huangguo.py:406-407`）。
- 401／403 → 匿名播放被拒；408/425/429/500/502/503/504 → `HuangguoTransientError`（附 `Retry-After`）；其他非 200 → 一般錯誤（`huangguo.py:408-414`）。
- 回應上限 256 KiB（`huangguo.py:415-420`）。
- wrapper 必須是 dict，且 `status == 1` **或** `code == 200`（`huangguo.py:426-428`）。
- `data` 必須是 dict，`id`／`ep` 與請求一致，`manifest_method == 'GET'`，`streams` 與 `cdn` 都是 dict（`huangguo.py:429-435`）。

---

## 3. Headers／Cookies／Referer／User-Agent／簽章

- 全域預設標頭只有 Chrome 131 的 `User-Agent`（`config.py:11-13`）。
- 一般頁面／媒體請求：`_get()` 以 `config.headers` 為底，再套 `header_factory`（`huangguo.py:275-277`）。
- 媒體標頭（`SiteHuangguo._media_headers`，`huangguo.py:588-600`）：
  - 一律帶 `Referer: {分集頁 URL}`、`Origin: https://huangguoai.com`（`huangguo.py:592`）。
  - 只有當資源的 (hostname, port) 等於來源 m3u8 的 origin，且：
    - 資源是 `.m3u8` 且 `m3u8Enabled` 為真，或
    - 資源是 `.ts`／`.m4s`／`.key` 且 `otherEnabled` 為真
  - 才額外帶 `x-cdn-auth: {authValue}`、`x-cdn-app: {app}`（`huangguo.py:593-600`）。
  - 測試：manifest 有授權、其他網域沒有、`.ts/.key/.m4s` 在 flag 關閉時沒有、`.jpg` 永遠沒有（`tests/test_huangguo.py:244-253`）。
- Cookies：**不依賴**。頁面 session 用 `trust_env = False`，避免讀使用者的 netrc（`huangguo.py:255-263`）；playback session 前後都清 cookie（`huangguo.py:391-392`、`446`）。
- 簽章：沒有自行計算任何簽章。m3u8 URL 的 `sig` 是伺服器給的短命參數（`huangguo.py:6`、`208-218` 測試 fixture）。`playlist_auth_params = ('sig',)` 只是告訴 HLS 快取：在 `.m3u8` URL 上，當 `sig` 是完整簽章元組之一時，fingerprint 可以忽略它，避免簽章輪替造成不必要的快取失效（`huangguo.py:537`；`hls_cache.py:20-33`、`44-47`）。**它不會把 `sig` 從實際請求移除**。
- 代理：所有請求都套 `config.proxy_request_kwargs()`，代理設定也會進入 metadata 快取鍵（`huangguo.py:97-103`、`78`）。
- 沒有 `Cookie`、`Authorization`、`cf_clearance` 需求；遇到 Cloudflare challenge 只會回報「需要手動驗證」，不會嘗試破解（`huangguo.py:301-303`、`349-351`）。

---

## 4. 特殊流程

### 4.1 列表 → 作品 → 全集展開

- `fetch_page()` 只處理合法列表 URL；其他 URL 回空清單（`huangguo.py:698-704`）。
- `_fetch_page()`：抓列表 HTML → `_parse_videos()` 取得作品卡片 → 對每個作品呼叫 `fetch_episodes()`，把分集行攤平，依 URL 去重（`huangguo.py:706-724`）。
- 展開上限：每頁 5000 集、整個展開 120 秒（`huangguo.py:44-45`、`702-703`、`718-719`）。
- 列表日期會覆蓋分集日期（若卡片有日期），並同步覆蓋 `_date_kind`（`huangguo.py:720-722`）。
- `fetch_page()` 回傳 `_EpisodePage`（list 子類），額外帶 `has_next`；只有在 latest 分頁器的第二個箭頭是 disabled `<button>` 時才視為最後一頁（`huangguo.py:622-632`）。UI 分頁會讀這個屬性（`browse.py:3565`、`3959`、`4851`）。
- 列表解析只取 latest 面板：`[data-channel-panel="latest"]` 或 `template[data-panel-cards="latest"]`；只有在完全沒有 latest 面板時才退回無 `data-channel-panel` 的 `.hg-card-grid`（`huangguo.py:505-511`）。原因寫在註解：首頁現在把 Hot 直接渲染、Latest 放在惰性 template，不能把看得到的 Hot 當成最新（`huangguo.py:505-507`；測試 `tests/test_huangguo.py:116-136`）。
- 卡片解析：`a.hg-drama-card__cover-link[href]` → 正規化 URL；重複略過；每頁最多 100 個作品（`huangguo.py:512-519`）。標題取 `.hg-drama-card__title a`；日期取 `[data-ep-at]`（`huangguo.py:520-529`）。
- 「空」與「壞」的區分：若沒有影片，但有以下任一情況 → 報錯而不是回空：有卡片、面板 `data-panel-total` 是有效數字、或根本沒有面板卻有卡片（`huangguo.py:530-532`）。完全沒有卡片的合法空列表則回 `[]`（測試 `tests/test_huangguo.py:325-331`）。

### 4.2 Metadata 快取與去重

`_metadata()`（`huangguo.py:129-188`）：

- 鍵是 `(代理設定的 sha256, 作品根 URL)`（`huangguo.py:131`）。
- TTL 120 秒；上限 128 個作品、4000 集、2 MiB；LRU 淘汰（`huangguo.py:46-49`、`165-175`）。
- `revision` 參數可要求特定版本；Watcher 在合集刷新時傳 `str(time.time_ns())` 來繞過 TTL，而不清掉別人的快取（`watch.py:2056-2060`）。
- 同一 `(key, revision)` 的併發請求由 in-flight 表合併，只有 owner 真正抓取；其他等待者透過 `Event` 等結果，並傳播取消／錯誤（`huangguo.py:142-156`、`176-188`）。
- 只快取「已解析的公開分集資料」，不快取 HTML、播放 URL 或憑證（`huangguo.py:130`、`160-162`）；回傳一律 deep copy（`huangguo.py:141`、`156`）。
- 手動清除：`HuangguoBrowser.clear_metadata_cache()`（`huangguo.py:656-659`）。

### 4.3 日期篩選（Watcher）

- 列表卡片日期是 `YYYY-MM-DD`，以 UTC 午夜解析（`watch.py:1237-1245`）。
- 分集若沒有列表日期 → 呼叫 `fetch_video_date()`（其實就是 `fetch_episodes()` 後取第一筆日期）並依作品快取（`watch.py:1247-1256`、`1620-1634`；`huangguo.py:726-732`）。
- 日期未知或早於 baseline → 跳過；**未知日期不會猜成今天**。註解明說 ISO 日期缺漏要保守確認（`watch.py:1607-1608`、`1635-1641`）。
- 作品層級：同一作品的分集共用日期與跳過預算；跳過的作品進 `skipped_series`，連續 10 個作品被跳過就換分類（`watch.py:1620-1653`、`1661-1663`）。
- 合集模式下，即使「本頁全部看過」也不提前停止（`watch.py:1670-1674`）。

### 4.4 EP 合併（合集）

入口：`huangguo_collection.build_collection()`（`huangguo_collection.py:330-420`），由 Watcher 的 `_download_huangguo_collection()` 呼叫（`watch.py:1997-2079`）。

- 合集行必須是同一作品、EP1…N 連續，否則等到完整清單（`huangguo_collection.py:65-81`）。
- 分集身分由 `huangguo_video_code()` + `huangguo-{series}-ep-{n}` 驗證，集數上限 1000（`huangguo_collection.py:40-57`）。
- 狀態檔 `.uav-huangguo/{series}/state.json`（schema 1），保存檔名、各解析度下每個分集的 `{size, sha256, path}` receipt，以及 `pending`／`complete` 發布 receipt（`huangguo_collection.py:198-245`、`181-196`）。
- 每集先下載到 `parts/{resolution}/ep-{n}/attempt-*` 隔離目錄，驗證是完整 MP4（`inspect_mp4`）後才算快取（`huangguo_collection.py:372-395`）。
- 全部集數依數字順序用 `concat_mp4` 合併到 `build-{uuid}.mp4`，驗證後寫入 `pending`，再原子發布成 `HG{series} - {title} - Collection.mp4`（`huangguo_collection.py:396-411`、`170-173`）。
- 發布使用 hardlink（Windows FAT 不支援時退回 `os.rename`）／`os.replace`；既有輸出必須符合舊 receipt，否則拒絕覆蓋（`huangguo_collection.py:284-327`）。
- 每個作品有 `collection.lock`（Windows `msvcrt.locking`／POSIX `flock`），避免兩個 Watcher 同時建置（`huangguo_collection.py:248-281`）。
- 支援解析度集合：`highest/lowest/1080/720/480/360`（`huangguo_collection.py:24`）。
- 合集簽章是 `sha256(resolution + 有序分集 URL)`；簽章相同且輸出 receipt 相符時直接重用（`huangguo_collection.py:176-178`、`362-369`）。
- 公開集數變少時保留舊合集不覆蓋（`huangguo_collection.py:360-361`；`watch.py:2065-2069`）。
- 合集的字幕／後處理在 series lock 內、receipt 寫入後執行（`watch.py:2007-2037`、`337-339`）。
- 合集行不會進入一般「已看過」歷史；Watcher 明確把 `_huangguo_collection` 分流（`watch.py:1684-1698`、`1817-1818`）。

### 4.5 重試與退避

- 頁面／媒體 HTTP（`huangguo.py:266-324`）：
  - 重定向最多 6 跳，逐跳重新驗證目的地並重建標頭（`huangguo.py:270-277`、`313-319`）。
  - 可重試狀態：408、425、429、500、502、503、504（`huangguo.py:304`）。
  - `Retry-After` 解析成秒（上限 86400）或 HTTP-date（`huangguo.py:116-126`）。
  - 頁面請求最多重試 2 次（等待 1、2 秒或伺服器指定秒數）；若伺服器要求等待 >10 秒則直接回報暫時錯誤。媒體請求不重試（`huangguo.py:292-312`）。
  - 網路 timeout／connection error：頁面重試，媒體直接 `HuangguoTransientError`（`huangguo.py:288-296`）。
- 分集 metadata：`HuangguoTransientError` 由上層 UI 重畫頁面時再試；metadata deadline 是每個呼叫者自己的 `_MetadataDeadline`，不算站點故障（`huangguo.py:64-65`、`93-94`）。
- 分段下載：基底類別 `segment_retry_rounds = 6`，延遲 1.5 秒 × 輪數，上限 6 秒（`base.py:685-687`、`1308-1351`）。失敗片段保留在 pending，最後回報每種失敗原因與數量（`base.py:1467-1481`）。
- 續傳：分段以「playlist 索引」命名為 `000000.mp4`…，已存在且可用的分段不再下載（`base.py:963-969`、`1361-1368`）。

### 4.6 多來源

- **沒有 mirror 網域輪替**。`_HOSTS` 只有主網域與 www（`huangguo.py:35`）。
- 有兩個內容頻道（AI 短劇／AI 漫劇）與搜尋（`huangguo.py:637-640`、`746-751`）。
- CDN 層面有兩個開關：`m3u8Enabled`（manifest）與 `otherEnabled`（分段／金鑰），決定是否附加 CDN 標頭（`huangguo.py:555-583`、`593-600`）。
- playback 的 `streams` 是 dict，但 adapter 只取 `streams.main`（`huangguo.py:559`），其他串流條目被忽略。

### 4.7 HLS 金鑰與 MPEG-TS 分段

主要來自 `base.py`，Huangguo 只覆寫 `_media_get` 與 `_load_m3u8`：

- 只接受 identity 的 AES-128：`key.method == 'AES-128'`、有 `key.uri`、`keyformat` 為 `None` 或 `identity`（`base.py:916-919`）。
- IV：`#EXT-X-KEY` 有 IV 就照用（格式必須是 `0x` + 1–32 hex）；沒有 IV 時，依 HLS 規格用「segment media sequence + playlist 索引」當 16-byte big-endian IV（`base.py:903-905`、`920-923`、`945-961`）。
- 金鑰 URL 用 `_media_get` 抓，因此一樣帶 Referer／Origin，且 `.key` 在 `otherEnabled` 時會帶 `x-cdn-auth`／`x-cdn-app`（`base.py:924-936`；`huangguo.py:593-599`）。金鑰長度必須正好 16 bytes（`base.py:929-930`）。
- `EXT-X-KEY` 只對其後、下一個宣告前的分段有效；每個分段各存 `(material, iv)`，並為每個分段建立新的 cipher（`base.py:907-912`、`941`、`945-961`）。
- 分段內容必須通過 TS 驗證（`base.py:1194-1204`）；AES-CBC padding 只有在去除後能恢復 188-byte TS 邊界時才移除（`base.py:1205-1211`）。
- Huangguo 覆寫 `_load_m3u8()`：基底解析器若有任何 `init_section` 或分段路徑以 `.m4s`／`.mp4` 結尾 → 明確拒絕「fragmented MP4 HLS is not supported; MPEG-TS is required」（`huangguo.py:606-619`）。測試 `tests/test_huangguo.py:377-383`。
- 基底錯誤訊息含 URL，Huangguo 會改寫成不含簽章參數的通用錯誤（`huangguo.py:611-614`；測試 `tests/test_huangguo.py:316-322`）。
- 合成：先把所有 TS 分段串成 `merged.ts`，再用 ffmpeg `-c copy -movflags +faststart -avoid_negative_ts make_zero` 重封裝成 MP4；沒有 ffmpeg 或重封裝失敗時，直接以原始合併檔當 `.mp4` 發布（`base.py:1006-1071`、`1073-1130`）。Huangguo 沒有覆寫 `_transform_segment`，所以是 identity（`base.py:816-818`）。
- HLS 分段快取以 playlist fingerprint 綁定（包含分段 URL、key 雜湊、IV、media sequence 等），避免換了播放清單卻重用舊分段（`hls_cache.py:36-47`；`base.py:943`、`1427-1429`）。

---

## 5. 錯誤處理與邊界

| 情境 | 行為 | 位置 |
|---|---|---|
| Cloudflare challenge（`cf-mitigated` 含 challenge） | `MirrorsBlockedError`（要求手動驗證） | `huangguo.py:301-303`、`406-407` |
| challenge 頁（title `just a moment` 或 `#challenge-form`） | 同上 | `huangguo.py:349-351` |
| 頁面 HTTP 403 | `RuntimeError('… access was refused (HTTP 403)')` | `huangguo.py:320-322` |
| playback 401／403 | 匿名播放被拒 | `huangguo.py:409-410` |
| 408/425/429/5xx | 可重試錯誤，帶 `Retry-After` | `huangguo.py:304-312`、`411-412` |
| 重定向到非站內頁面 | 拒絕（即使是公開主機） | `huangguo.py:272-273`；測試 `tests/test_huangguo.py:295-305` |
| 重定向到私有 IP／localhost | DNS 解析後拒絕（SSRF 防護） | `huangguo.py:228-253`；測試 `tests/test_huangguo.py:308-313` |
| HTML > 4 MiB | `ValueError('… page exceeds metadata limit')` | `huangguo.py:340-345`；測試 `tests/test_huangguo.py:357-362` |
| initial JSON > 1 MiB | `ValueError` | `huangguo.py:364-365` |
| playback 回應 > 256 KiB | `ValueError` | `huangguo.py:415-420` |
| JSON 不是 dict／id 或 ep 不符 | `ValueError('… metadata is invalid')` | `huangguo.py:368-373` |
| playback wrapper 被拒 | `ValueError('… was refused')` | `huangguo.py:426-435` |
| 私密播放器（`videoApi`／`videoKey`／`videoIv`） | 不支援，明確報錯 | `huangguo.py:551-552` |
| 沒有公開 https m3u8 | 明確報錯 | `huangguo.py:563-566` |
| CDN flag 不是 bool 或授權 metadata 無效 | 明確報錯／不附加標頭 | `huangguo.py:556-558`、`582-583` |
| 列表改版（缺 `main .hg-list-page`） | `ValueError('… layout is unrecognized')` | `huangguo.py:502-504` |
| latest 面板損壞 | `ValueError('… latest listing unavailable…')`，不當成成功空掃 | `huangguo.py:530-532`；測試 `tests/test_huangguo.py:139-148` |
| 作品頁沒有可播集數 | `ValueError` | `huangguo.py:694-695` |
| fMP4／DASH 風格 HLS | 明確拒絕 | `huangguo.py:615-619` |
| 超過安全上限 | 明確報錯，不回部分結果 | `huangguo.py:42-45`、`518-519`、`687-688`、`718-719` |
| 展開逾時 | `TimeoutError`，不回部分成功 | `huangguo.py:702-703`；測試 `tests/test_huangguo.py:386-392` |
| 缺少欄位 | 標題、id、ep、m3u8、CDN metadata 各自有明確驗證 | 見第 2 節 |
| 封面 | 永遠沒有；下游必須接受 `_imageUrl is None` | `huangguo.py:571-573` |

其他邊界：

- URL 長度上限：`_parts` 8192（`huangguo.py:193`）、`huangguo_video_code` 2048（`video_identity.py:110`）。
- series／episode 數值範圍：series ≤19 位且 ≤ i64 max、episode ≤ i32 max（`huangguo.py:387-389`）。
- 標題截斷 1000 字，避免 1000 集共用惡意長標題放大快取（`huangguo.py:449-452`）。
- 下載端的分段失敗不會靜默成功：未完成就丟 `DownloadIncompleteError`（`base.py:1467-1481`）。
- 頁面請求成功但內容是 challenge 頁時，一樣回報 blocked（`huangguo.py:349-351`）。

---

## 6. 與 FetchJAV 的差異

- **FetchJAV 沒有 Huangguo adapter**：在 `upstream/FetchJAV_Public` 全樹 grep `huangguo|黃果|黄果` 沒有任何結果。
- FetchJAV 的站點註冊表只有 JableTV、MissAV、SupJav、Hanime1、HanimeTV、TnaFlix、91Porn 系列與 JavDB 系列（`upstream/FetchJAV_Public/M3U8Sites/__init__.py:4-43`）；其中列表型來源只有 JableTV 一項（`M3U8Sites/__init__.py:45-47`）。
- FetchJAV 的模型是「單一 JAV 影片 → 抓 m3u8 → 下載」，沒有 Huangguo 的「作品頁 → 分集展開 → 合集」概念，也沒有 `_EpisodePage.has_next`、頻道列表、metadata 快取、collection state/receipt 這些結構。
- 因此 Huangguo 的 Rust 移植只能以 UAV 為來源，FetchJAV 無可參考或對照的實作。

---

## 7. 動態 code 與難以直接移植的地方

1. **HTML 選擇器**：大量依賴 BeautifulSoup／CSS 選擇器（`huangguo.py:361`、`477`、`502`、`507-513`、`520-521`、`627-628`、`679`）。Rust 需要等價的 DOM 解析器（例如 `scraper`／`select`），並保留「只取 latest 面板」「template 內卡片也算」的細節。
2. **`requests` 例外分類**：`Timeout`、`ConnectionError`、`SSLError`、其他 `RequestException` 各有不同處理（`huangguo.py:288-299`、`437-442`）。Rust 的 HTTP client 錯誤階層不同，必須重新建立錯誤分類與重試判斷。
3. **thread-local 控制狀態**：`_operation()` 用 `_local.control` 疊加 cancel check、deadline 與代理設定（`huangguo.py:68-99`）。Rust 要用 async cancellation token／deadline 與 per-request 設定重寫。
4. **in-flight 去重快取**：`_metadata()` 同時是 LRU、TTL、revision 驗證與 single-flight（`huangguo.py:129-188`）。Rust 需要等價的鎖與等待機制，還要保留「只快取已解析資料、回傳 deep copy」的語意。
5. **JSON-LD 多層結構**：`@graph`、`@type` 可能是字串或陣列（`huangguo.py:477-497`）；Rust 的 serde 模型要能容忍多型。
6. **playback wrapper 多型**：`status == 1` 或 `code == 200` 都算成功（`huangguo.py:426-428`）；欄位可能缺漏，需以 value 而非型別判斷。
7. **m3u8 套件的隱含行為**：Python `m3u8` 套件會自動把 `EXT-X-KEY` 套用到後續分段、處理 media sequence、提供 `seg.key`／`init_section`／`byterange`（`base.py:859-880`、`903-943`）。Rust parser 必須自己補「key 延續」與「隱含 IV」。
8. **HLS 分段快取指紋**：需要重現 `hls_cache` 對 URL query 的忽略規則（包含 `sig` 這類站點宣告參數）與指紋欄位（`hls_cache.py:16-47`），否則續傳會失效或誤用舊分段。
9. **Windows 檔案語意**：合集流程有 hardlink／`os.replace`／`msvcrt.locking`／symlink 與 junction 檢查（`huangguo_collection.py:108-126`、`248-281`、`284-305`）。Rust 移植要保留同樣的原子性與拒絕覆蓋行為。
10. **UI／流程編排**：日期篩選、作品跳過預算、合集模式開關、字幕後處理都在 Tkinter Watcher（`watch.py`）。這不是單一 adapter 能搬完的；Rust 版本需要先定義清楚的 collection service 介面。
11. **沒有 JS 引擎需求**：內嵌 script 只做 JSON 解析（`huangguo.py:360-373`；測試 `tests/test_huangguo.py:109-113`），playback endpoint 直接以 HTTP 呼叫，不執行 `services/playback.js`（`huangguo.py:376-382`）。這是相對好移植的部分。
12. **縮圖協定刻意不做**：若未來要封面，需要另案研究站方的加密圖片協定，不能拿現有 bytes 假裝成 `.jpg`（`huangguo.py:571-573`）。
