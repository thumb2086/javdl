# Hanime1（hanime1.me）站點調查

本文件只做調查，不改程式碼。對象是兩個 upstream 的 Hanime1 adapter：

- UAV：`upstream/UAV-Downloader/src/uav_downloader/sites/hanime1.py`
- FetchJAV：`upstream/FetchJAV_Public/M3U8Sites/SiteHanime1.py`

兩份檔案幾乎逐行相同（同一個 docstring：「Hanime1.me direct-MP4 downloader and browse/search adapter」，UAV:3、FJ:3），差異集中在標題抽取、download 頁 fallback、解析度偏好來源與分類清單，詳見第 6 節。

> 注意：Hanime1（`hanime1.me`）與 HanimeTV（`hanime.tv`）是不同站點。`hanimetv_extractor.mjs` / `hanimetv_vendor.js` 屬於 HanimeTV（註冊於 `upstream/FetchJAV_Public/M3U8Sites/__init__.py:10,19`），與本文件無關。

## 0. 引用方式

| 縮寫 | 檔案 |
|---|---|
| `UAV:N` | `upstream/UAV-Downloader/src/uav_downloader/sites/hanime1.py` |
| `FJ:N` | `upstream/FetchJAV_Public/M3U8Sites/SiteHanime1.py` |
| `UAV-base:N` | `upstream/UAV-Downloader/src/uav_downloader/sites/base.py` |
| `UAV-supjav:N` | `upstream/UAV-Downloader/src/uav_downloader/sites/supjav.py` |
| `FJ-base:N` | `upstream/FetchJAV_Public/M3U8Sites/M3U8Crawler.py` |
| `FJ-supjav:N` | `upstream/FetchJAV_Public/M3U8Sites/SiteSupJav.py` |

其餘路徑一律寫完整相對路徑。

---

## 1. 接受的 URL 形式與影片頁判定

### 1.1 影片頁（watch）

正則是（UAV:404-405、FJ:378-379）：

- `website_pattern = r'https://(?:www\.)?hanime1\.me/watch\?v=\d+$'`
- `website_dirname_pattern = r'https://(?:www\.)?hanime1\.me/watch\?v=(\d+)$'`

判定邏輯在父類 `M3U8Crawler.validate_url`：`re.match(cls.website_dirname_pattern, url, flags=re.I)`，命中就回傳 `v` 的數字字串，否則 `None`（UAV-base:690-694、FJ-base:504-508）。

因此可接受的實際形式：

- `https://hanime1.me/watch?v=123`
- `https://www.hanime1.me/watch?v=123`
- scheme/host 因 `re.I` 而大小寫不敏感（`HTTPS://HANIME1.ME/watch?v=123` 也過），因為 `$` 錨定，**不接受**尾斜線、`?v=123&foo=1`、`&page=2` 之類的多餘參數（UAV-base:692、FJ-base:506）。
- `http://` 不接受（正則固定 `https://`）。
- 因為是 `re.I`，`V=` 大寫也會通過 `validate_url`；但後續 download URL 比對（UAV:243-249）與 queue 驗證（`web/queue.py:38-42`）都是大小寫敏感的小寫 `v`，所以實務上仍應視為只接受小寫。

站點註冊：UAV 列為 featured adapter（`upstream/UAV-Downloader/src/uav_downloader/sites/__init__.py:9-16`、`46-50`）；FetchJAV 也註冊（`upstream/FetchJAV_Public/M3U8Sites/__init__.py:18`），但 Hanime1 預設是**停用**的（`DEFAULT_INACTIVE_SITES = {'Hanime1', 'TnaFlix'}`，`upstream/FetchJAV_Public/config.py:251`）。UAV 則把它列在 `FEATURED_SITES`（`upstream/UAV-Downloader/src/uav_downloader/metadata.py:50`）。

主機辨識：

- `video_identity.py` 以 `hanime1.me` / `*.hanime1.me` 對應站名 `Hanime1`（`upstream/UAV-Downloader/src/uav_downloader/core/video_identity.py:96-97`）。
- 嚴格 trusted host 集合只有 `{hanime1.me, www.hanime1.me}`（同檔 54-56、175-176）。
- 遠端控制介面（web queue）更嚴：路徑不得含 `%`、`//`、`.`/`..`，query 必須只有一個數字 `v`，port 只能是 443/None，且不得有 fragment（`upstream/UAV-Downloader/src/uav_downloader/web/queue.py:38-44`）。

### 1.2 列表頁（browse）

`Hanime1Browser._listing_url_allowed` 只允許（UAV:555-566、FJ:518-529）：

- `https`
- 無 username/password
- host 為 `hanime1.me` 或 `www.hanime1.me`（casefold）
- 路徑 `rstrip('/')` 為 `''` 或 `'/search'`（即首頁與搜尋/篩選頁）

不在允許範圍的 URL，`fetch_page` 直接回傳空清單（UAV:569-571、FJ:532-534）。watch 頁不會被當成列表頁，`browse.py` 也用 `SiteHanime1.validate_url(url)` 明確把 watch URL 排除在列表之外（`upstream/UAV-Downloader/src/uav_downloader/apps/browse.py:4745-4750`）。

### 1.3 download 頁（內部後備）

格式固定為 `https://hanime1.me/download?v=<video_id>`（UAV:426、FJ:399）。UAV 會驗證最終 URL（含 redirect 後）必須同時符合（UAV:239-251）：

- scheme `https`、host `hanime1.me` / `www.hanime1.me`、port `None` 或 `443`
- 無 userinfo
- path 恰為 `/download`
- query 中 `v` 恰好出現一次且等於原影片 id

這是為了避免把別支影片或別的頁面的 metadata／來源混進同一支影片。

---

## 2. 影片頁抽取哪些欄位

### 2.1 影片 id（番號）

Hanime1 沒有 JAV 番號；身分就是 watch URL 的 `v=<數字>`。

- `validate_url` 回傳數字字串（UAV-base:690-694、FJ-base:504-508）。
- 列表卡片的連結會被正規化成 `https://hanime1.me/watch?v=<id>`（UAV:274-278、FJ:248-252）。
- 檔名：UAV 用標題，取不到時用 `Hanime1-<id>`（`f'Hanime1-{video_id}'`，UAV:447）；FetchJAV 標題取不到就丟例外（FJ:410-412）。
- 身份／去重優先序把 Hanime1 放在第 3（`video_identity.py:19-25`）。

### 2.2 標題

UAV（UAV:217-236）依序嘗試：

1. `h3.video-details-wrapper` 的文字（218-219）
2. `meta[property="og:title"][content]`（220-224）
3. `meta[name="twitter:title"][content]`（220-224）
4. `<title>`（225-226）

每個候選先 `_clean_text`（HTML unescape、NBSP 轉空白、壓縮空白，UAV:213-214），再剝除：

- 尾綴 ` - Hanime1.me`（230）
- 尾綴 ` - H動漫/裏番/線上看`（231）
- 若是 download 頁，開頭的 `下載|下载|Download`（232-233，原文含繁體與簡體兩種寫法）

最後排除黑名單值 `hanime1`、`hanime1.me`、`h動漫/裏番/線上看`（234-235）。

FetchJAV（FJ:214-225）簡化很多：先 `h3.video-details-wrapper`，否則 `og:title`（只剝 ` - Hanime1.me` 尾綴），最後退回 `<title>`，沒有 twitter meta、沒有 download 頁處理、沒有黑名單。

### 2.3 封面

`og:image`，沒有就 `video[poster]`，以 `https://hanime1.me/` 為 base 做 `urljoin`，最後只接受 `https`（UAV:254-264、FJ:228-238）。失敗回傳 `None`，不丟例外。

### 2.4 演員／作者

**watch 頁不解析演員。** 只有列表卡片有 `author` 欄位：`.subtitle a[href]` 的文字（UAV:297、305-306；FJ:271、279-280）。compact grid 卡片則固定填空字串（UAV:340-347、FJ:314-321）。

### 2.5 分類／標籤

**watch 頁不解析每支影片的分類或標籤。** 分類是瀏覽層的篩選詞彙（genres 與 240 個 tags，見 4.3），不是影片 metadata（UAV:40-119、FJ:37-116）。唯一的耦合是「中文字幕」tag 被 `video_identity.py` 當成字幕證據：列表 URL 是 `/search` 且 `tags[]` 含 `中文字幕` 時回傳 `hanime1-tag-chinese-subtitle`（`upstream/UAV-Downloader/src/uav_downloader/core/video_identity.py:217-223`、`252-260`）。

### 2.6 日期

有兩層：

- 列表卡片：`.subtitle-time` 的文字，去掉開頭的 `•`/`·`/`-`（UAV:294-296、FJ:268-270）。這是相對時間（例如「3 天前」）。
- watch 頁：`fetch_video_date` 讀 `.video-details-wrapper` 或 `time[datetime]`，用 `(?<!\d)(20\d{2})-(\d{2})-(\d{2})(?!\d)` 找 `YYYY-MM-DD`，再用 `datetime.date` 驗證是真實日期（UAV:354-368、FJ:328-342）。

`watch.py` 會先把列表的相對時間用 `_parse_relative_date` 解析（支援中文數字、`秒/分鐘/小時/天/星期/週/周/個月/年 前`，以及英文 `ago` 等形式，`upstream/UAV-Downloader/src/uav_downloader/apps/watch.py:1054-1142`）；解析不到時才去 watch 頁抓絕對日期（同檔 1225-1235、1604-1619），每次抓取之間有延遲（1619）。

### 2.7 MP4 來源（不是 m3u8）

`_extract_sources`（UAV:165-190、FJ:162-187）的流程：

1. 走 `source[src]`、`a[data-url]`、`a[href]`（UAV:182、FJ:179）。
2. 每個候選：HTML unescape、去空白、`\/` 還原成 `/`（UAV:171、FJ:168）。
3. 只接受：scheme 為 `https`、有 hostname、path 以 `.mp4` 結尾（不分大小寫）、且未重複（UAV:173-179、FJ:170-176）。
4. 高度推測：把元素文字 label 加上 URL，用 `(?<!\d)(\d{3,4})\s*p(?!\w)`（不分大小寫）抓 `1080p`、`720p` 之類（UAV:159-162、FJ:156-159）。
5. 保守後備：把整份 markup 當字串，regex 找 `https://[^\s'"<>]+?\.mp4(?:\?[^\s'"<>]*)?`（UAV:187-189、FJ:184-186）。這涵蓋內嵌 JSON/JavaScript 裡的簽名 URL。

**變體**：同一頁可能有多個不同高度的 MP4（簽名 URL）。`_select_source` 依偏好挑一個（UAV:193-210、FJ:190-207）：

- `lowest`：最低高度（無已知高度則第一個）
- `1080/720/480/360`：取 `<= target` 中最高的；若都超過 target 取最低
- 其他（預設 `highest`）：最高高度

**鏡像**：Hanime1 只有 `hanime1.me` 一個 mirror（`upstream/FetchJAV_Public/config.py:16` 的 `'hanime1': ['hanime1.me']`）。MP4 本身在 CDN 上（簽名 URL），不是站點 mirror。

`_m3u8url` 在 Hanime1 永遠是 `None`（UAV:412、FJ:386），因此不會走 HLS 分支。

---

## 3. Headers／Cookies／Referer／User-Agent／簽章

### 3.1 Metadata 請求

- `Referer: https://hanime1.me/`，每個 `_request` 都帶（UAV:141、FJ:138）。
- 連線由「有瀏覽器指紋的 session」發出（UAV:122-126、FJ:119-123）：
  - 優先 `curl_cffi.requests.Session(impersonate='chrome')`（UAV:124-125、FJ:121-122）
  - 沒有 curl_cffi 時 `cloudscraper.create_scraper(browser=request_headers, delay=10)`（UAV:126、FJ:123）
  - `request_headers = {'browser': 'firefox', 'platform': platform.system().lower()}`（UAV-base:57、FJ-base:54）
- **Cookies**：先 GET 首頁。註解明說 Hanime1 會在首頁發出 XSRF 與 session cookie（UAV:151-156、FJ:148-153）。所有 session 都先 `_prime_session` 才用（UAV:414-415、467-480；FJ:387-388、429-443）。
- `allow_redirects=True`（UAV:143、FJ:140）。
- 代理設定由 `config.proxy_request_kwargs()` 決定（UAV:144、FJ:141）：direct 模式會明確傳空 proxy 路由以覆蓋環境變數（`upstream/UAV-Downloader/src/uav_downloader/core/config.py:767-785`）。

### 3.2 媒體下載

- `_extra_headers = {'Referer': self._url}`（watch 頁 URL），並 `_direct_referer = self._url`（UAV:449-451、FJ:415-417）。
- `_direct_referer` 一定有值（watch 頁 URL），所以 fallback 不會用到；UAV 的 fallback 是 `direct_default_referer`（`UAV-supjav:506`，Hanime1 設為 `https://hanime1.me/`，UAV:407），FetchJAV 的 direct 下載 fallback 則硬寫 `https://supjav.com/`（`FJ-supjav:425`，對 Hanime1 是潛在 bug，但目前不會觸發）。
- FetchJAV 的 GUI 對 Hanime1/CDN host 也統一補 `Referer: https://hanime1.me/`（`upstream/FetchJAV_Public/gui_modern.py:1237-1239`）。
- UA 在媒體請求時由 curl_cffi 的 impersonation 提供；`_http_get` 會過濾掉呼叫端傳入的 `User-Agent`（`UAV-base:666-672`）。

### 3.3 簽章

Python 端**沒有自行計算任何簽章**。MP4 URL 是伺服器在頁面 markup 中發出的**已簽名 URL**（docstring：`fresh signed progressive-MP4 sources`，UAV:166、FJ:163），含有 query token，會過期。因此流程是「每次重新抓 watch 頁拿新 URL」，不是本地簽名。沒有 m3u8 AES key 流程（見 4.8）。

---

## 4. 特殊流程

### 4.1 分頁

`page_url(base, page)`（UAV:590-599、FJ:553-562）：

- `page <= 1`：原樣回傳
- 否則移除既有 `page` 參數，附加 `page=<n>`（保留其他參數與順序）

沒有「下一頁」按鈕解析；`browse.py` 的列表 crawl 迴圈逐頁呼叫 `Hanime1Browser.page_url` / `fetch_page`（`upstream/UAV-Downloader/src/uav_downloader/apps/browse.py:4784-4786`），遇到空頁或**整頁指紋重複**（URL 集合與前一頁相同）才停止（同檔 4807-4815）。FetchJAV 的 GUI 也走同樣的 `page_url`（`upstream/FetchJAV_Public/gui_modern.py:8923-8924`）。

### 4.2 搜尋

`search_url(query)` 就是 `filter_url(query=query)`（UAV:601-607、FJ:564-570），即 `https://hanime1.me/search?query=...`。GUI 的搜尋對 Hanime1 也走同一條路（`browse.py:4381-4384`、`gui_modern.py:8956-8958`、`11277-11278`）。

### 4.3 篩選器（240 個標籤）

- 靜態後備詞彙：`HANIME1_FILTER_TAG_GROUPS`（UAV:57-117、FJ:54-114），共 9 組：
  `features` 9、`relationships` 14、`roles` 19、`characters` 23、`appearance` 22、`clothing` 27、`locations` 25、`themes` 46、`acts` 55 = **240**。
  攤平成 `HANIME1_FILTER_TAGS`（UAV:118-119、FJ:115-116）。
  註解說明這是 2026-08-23 對 `/search` 驗證的快照，離線時仍可使用（UAV:53-56、FJ:50-53）。
- 測試斷言 `len(HANIME1_FILTER_TAGS) >= 240`（`upstream/FetchJAV_Public/tests/test_hanime1.py:134`）。
- 線上刷新：`_parse_filter_catalog`（UAV:371-389、FJ:345-363）從 `/search` HTML 解析：
  - `#genre-modal .genre-option[data-value]`（排除「全部」）
  - `#sort-modal .hentai-sort-options-wrapper[data-value]`
  - `#date-modal .hentai-date-options-wrapper[data-value]`
  - `#duration-modal .hentai-duration-options-wrapper[data-value]`
  - `input[type="checkbox"][name="tags[]"][value]`
- 合併策略：每個 key 取「線上值，空的話用後備」（UAV:511-526、FJ:473-488）。任何例外都默默回後備（UAV:521-522、FJ:483-484）。
- URL 組合：參數順序 `query, genre, sort, date, duration, tags[]`；`tags[]` 可重複；空值略過（UAV:392-400、528-543；FJ:366-374、490-505）。測試的完整期望 URL 見 `test_hanime1.py:121-130`。
- 測試解析到的 live 形狀見 `test_hanime1.py:93-120`。
- UI 分組展示在 `upstream/UAV-Downloader/src/uav_downloader/apps/watch_categories.py:240-252`；整個 Hanime1 目標數是 272（9 sorts + 9 genres + 6 dates + 8 durations + 240 tags），測試見 `upstream/FetchJAV_Public/tests/test_smalltool_categories.py:40-44`。
- 另有 6 個「feature tags」作為分類快捷：`中文字幕, 中文配音, 無碼, AI解碼, 1080p, 60FPS`（UAV:459、FJ:425）。

### 4.4 排序、時間、片長

這些都是 `/search` 的 query 參數，值是**中文標籤字串**，不是數字 id：

- 排序 9 種：`最新上市, 最新上傳, 本日排行, 本週排行, 本月排行, 觀看次數, 讚好比例, 時長最長, 他們在看`（UAV:36-39、FJ:33-36）
- 時間 6 種：`過去 24 小時, 過去 2 天, 過去 1 週, 過去 1 個月, 過去 3 個月, 過去 1 年`（UAV:44-47、FJ:41-44）
- 片長 8 種：`1 分鐘 +, 5 分鐘 +, 10 分鐘 +, 20 分鐘 +, 30 分鐘 +, 60 分鐘 +, 0 - 10 分鐘, 0 - 20 分鐘`（UAV:48-51、FJ:45-48）

UAV 的 `CATEGORIES` 把 9 sorts、9 genres、6 feature tags 都建成首頁分類（UAV:460-464）；FetchJAV 只建 9 sorts（FJ:426）。

### 4.5 Cloudflare 繞過

- 不是自己解挑戰，而是用能通過指紋檢查的 client：curl_cffi `impersonate='chrome'`（TLS/HTTP2 指紋）或 cloudscraper（可執行 JS 挑戰）（UAV:122-126、FJ:119-123）。
- 先拜訪首頁拿 cookie（UAV:151-156、FJ:148-153）。
- 封鎖判定（UAV:129-135、FJ:126-132）：HTTP 403/429/503，或 body 前 20000 字（casefold）含 `attention required`、`just a moment`、`cf-chl-`。
- 判定為封鎖就丟 `MirrorsBlockedError`（UAV:146-147、FJ:143-144；例外類別 UAV-base:39-40、FJ-base:36-37）。
- 列表頁遇到封鎖會重建 session 並重試一次（見 4.6）。

### 4.6 重試

- `_request` 本身**沒有**重試（UAV:138-148、FJ:135-145）。
- `fetch_page` 對 `MirrorsBlockedError` 最多兩次：第一次失敗就 `_reset_scraper()` 重建，第二次再失敗才往上丟（UAV:572-581、FJ:535-544）。
- `get_url_infos` 沒有整體重試（UAV:409-451、FJ:383-417）。
- 下載階段的重試在父類 `SiteSupJav`：HTTP Range 探測（`bytes=0-0`，需 206 與正確 `Content-Range`）、最多四條並行連線、每段自行重試、失敗退回單一可續傳連線（`UAV-supjav:550-620`；FetchJAV 等價實作 `FJ-supjav:414-489`，未完成低於 98% 會刪 `.part` 並報錯，`FJ-supjav:447-449`）。

### 4.7 多來源

- 頁面可能提供多個簽名 MP4（不同高度）。
- 全部收集後只**挑一個**（UAV:193-210、FJ:190-207），不保留其他來源做下載失敗的 fallback。
- Hanime1 不走 `_hls_sources` 的清單；`SiteSupJav.start_download` 只看 `_m3u8url` / `_direct_url`（`UAV-supjav:454-478`、`FJ-supjav:391-404`）。

### 4.8 HLS 金鑰

**Hanime1 不適用。** 它是 progressive MP4：

- `get_url_infos` 把 `_m3u8url` 設為 `None`（UAV:412、FJ:386）。
- 只設 `_direct_url`（UAV:449、FJ:415）。

父類 `M3U8Crawler` 的 AES-128 key 抓取與解密（`UAV-base:926-932`）只在 HLS 路徑執行，Hanime1 不會觸發。若未來網站改成 HLS-only，adapter 目前的 `_extract_sources`（只找 `.mp4`）會完全抓不到來源。

---

## 5. 錯誤處理與邊界

| 情況 | 行為 | 引用 |
|---|---|---|
| 403/429/503 或 CF 挑戰頁 | 丟 `MirrorsBlockedError` | UAV:129-148、FJ:126-145 |
| 首頁初始化非 200 | 丟 `Hanime1 初始化失敗 (HTTP …)` | UAV:154-155、FJ:151-152 |
| watch 頁非 200 | 丟 `Hanime1 影片頁讀取失敗 (HTTP …)` | UAV:417-419、FJ:390-392 |
| watch 頁沒有來源或沒有標題 | 才去 `/download?v=` | UAV:424-426；FJ:397-399（只在沒有來源時） |
| download 頁請求失敗 | 若已有來源則吞掉；完全沒來源才往上丟（UAV 只吞 `MirrorsBlockedError`/`RequestException`/`curl_cffi` 錯誤） | UAV:427-432 |
| download 頁 redirect 到別處 | 只有最終 URL 仍指向同一支影片的 `/download?v=<id>` 才採用 | UAV:434-439 |
| 沒有可選來源 | 丟 `此 Hanime1 影片目前沒有可用的 MP4 下載來源` | UAV:444-446、FJ:407-409 |
| 標題抽不到 | UAV 用 `Hanime1-<id>` 當檔名；FetchJAV 丟「版面可能已改版」 | UAV:447、FJ:410-412 |
| 列表 URL 不在白名單 | 回傳 `[]` | UAV:569-571、FJ:532-534 |
| 列表頁非 200 | 回傳 `[]` | UAV:582-583、FJ:545-546 |
| 列表頁解析例外 | 回傳 `[]`（整段 try/except） | UAV:584-588、FJ:547-551 |
| 篩選器刷新失敗 | 默默用靜態後備 | UAV:511-526、FJ:473-488 |
| 日期頁非 200 | 回傳 `''` | UAV:550-551、FJ:513-514 |
| 封面 URL 非 https／解析失敗 | `None` | UAV:260-264、FJ:234-238 |

其他邊界：

- **版面改版**：高度依賴 CSS class（`h3.video-details-wrapper`、`.video-item-container`、`.subtitle-time`…），selector 一改就會退化成空值或空清單；程式沒有版本偵測，只有「抓不到就例外／空」。
- **簽名 URL 過期**：MP4 URL 有 token，過期後下載會失敗；程式唯一的對策是重新抓頁面（沒有本地快取）。
- **缺少欄位**：列表卡片允許 title 之外的欄位全空（compact grid 固定填空字串，UAV:340-347、FJ:314-321）。
- **Cloudflare 封鎖 vs. 正常 403**：只用 status + body 關鍵字判斷，可能誤判或漏判（UAV:129-135、FJ:126-132）。
- **URL 大小寫**：`validate_url` 用 `re.I`，但 `_matches_download_url` 對 path 是精確比對 `/download`（UAV:249）。
- **proxy**：direct 模式會明確清空 proxy 路由，避免繼承環境變數（`config.py:767-785`）。

---

## 6. 兩份 repo 的差異

核心解析器（`_extract_sources`、`_select_source`、`_extract_image`、`_parse_videos`、`_extract_published_date`、`_parse_filter_catalog`、`_filter_url`）幾乎完全相同。差異：

| 項目 | UAV | FetchJAV |
|---|---|---|
| 匯入 | `uav_downloader.sites.base`（`request_headers`、`MirrorsBlockedError`）＋ i18n（UAV:19-25） | `config`、`site_i18n`、`M3U8Sites.M3U8Crawler`（FJ:18-25） |
| 標題抽取 | 多候選（h3/og/twitter/title）、download 頁模式、黑名單（UAV:217-236） | 簡化版（FJ:214-225） |
| download 頁 fallback | 來源**或**標題缺就試；驗證最終 URL 是同一支影片；可從 download 頁補標題 | 只在沒有來源時試；不驗證最終 URL；不從 download 頁補標題（FJ:397-405） |
| metadata 請求錯誤 | 明確分類，已有來源時吞掉（UAV:32-34、427-432） | 沒有 try/except，錯誤直接往上（FJ:400） |
| 解析度偏好 | 每個 job 的 `self._resolution_pref`（UAV:441-444，含註解說明為何不用全域） | 全域 `get_resolution_pref()`（FJ:407） |
| 影片 id 驗證 | 進入頁面時先 `validate_url`（UAV:413） | 只在 download fallback 內驗證（FJ:398） |
| 標題失敗 | 用 `Hanime1-<id>`（UAV:447） | 丟例外（FJ:410-412） |
| `CATEGORIES` | 9 sorts + 9 genres + 6 feature tags（UAV:460-464） | 只 9 sorts（FJ:426） |
| 日期函式 | `date` import 在迴圈內（UAV:363） | import 在函式頂端（FJ:330） |
| 預設啟用 | featured（`metadata.py:50`） | 預設停用（`config.py:251`） |

**建議以 UAV 為準**，理由：

1. 下載流程較嚴謹：download 頁只在必要時使用，且驗證最終 URL 屬於同一支影片（UAV:424-439、239-251）。
2. 解析度偏好是 per-job，避免排隊中的 job 受之後的設定變更影響（UAV:441-444 的註解直接說明這是修過的 race）。
3. 標題抽取更完整，且失敗時仍有可用檔名（UAV:217-236、447）。
4. 瀏覽分類涵蓋 sorts + genres + feature tags（UAV:460-464）。

FetchJAV 仍有一個 UAV 沒有的資產：`upstream/FetchJAV_Public/tests/test_hanime1.py` 是兩個 parser 的行為規格（filter URL 期望值、compact grid、live filter 形狀、240 tags、日期抽取），移植時應拿它當測試案例（test_hanime1.py:17-147）。

---

## 7. 動態 code／難以直接移植的地方

1. **Cloudflare／TLS 指紋**：`curl_cffi.impersonate='chrome'`（UAV:124-125、FJ:121-122）不是普通 HTTP client，它模仿 Chrome 的 TLS cipher 順序、擴展與 HTTP/2 設定。Rust 端需要 `reqwest` + 合適 TLS 設定，或改用能 impersonate 的 crate／`curl-impersonate`。這是整個 adapter 最難百分之百等價的部分。
2. **cloudscraper 後備**（UAV:126、FJ:123）：它會解析並執行 Cloudflare 的 JS 挑戰。Rust 沒有等價的一行方案；可能需要 headless browser 或專門的 challenge solver。
3. **Signed MP4 URL**：URL 由伺服器產生、會過期（UAV:166、FJ:163），必須每次重抓頁面；沒有可重現的簽章演算法可以本地實作。
4. **HTML 解析**：BeautifulSoup + CSS selector（第 2、4 節列的 selector）。Rust 可用 `scraper`/`select`；要保留 `html.unescape`（實體解碼）與 `\/` 還原（UAV:171、187；FJ:168、184），並處理 bytes 進 HTML 的編碼偵測（UAV:420、437；FJ:393、404）。
5. **中文相對日期**：`_parse_relative_date` 支援中文數字（一、二、兩…十）與多種單位（`watch.py:1054-1142`）。Rust 需自行實作，或只移植 Hanime1 實際會出現的形式並保留 fallback 到 watch 頁絕對日期（`watch.py:1604-1619`）。
6. **Thread-local session 快取**：`threading.local()`（UAV:31、468-481；FJ:31、430-443）。Rust 要改成 per-task/per-thread session 池。
7. **並行 Range 下載**：父類的多連線分段、`Content-Range` 驗證、每段重試與 serial fallback（`UAV-supjav:550-620`、`FJ-supjav:458-489`）。Rust 可用 tokio + reqwest 實作，但要注意檔案 seek/write 的同步與進度回報。
8. **proxy 語意**：`proxy_request_kwargs` 在 direct 模式要主動清空環境 proxy（`core/config.py:767-785`）；Rust `reqwest` 預設也會讀環境變數，需明確 `no_proxy()`。
兩份檔案裡**沒有**混淆或動態產生的 JS；「動態」只有上述 server 端簽章、Cloudflare 挑戰與 live filter 目錄。

---

## 附錄 A：Selector／正則速查

| 用途 | Selector／正則 | 引用 |
|---|---|---|
| watch URL | `https://(?:www\.)?hanime1\.me/watch\?v=\d+$` | UAV:404、FJ:378 |
| 標題 | `h3.video-details-wrapper`、`meta[property="og:title"][content]`、`meta[name="twitter:title"][content]` | UAV:218-224；FJ:215-221 |
| 封面 | `meta[property="og:image"][content]`、`video[poster]` | UAV:255-259；FJ:229-233 |
| 列表卡片 | `.video-item-container`、`a.video-link[href]`、`.title`、`img.main-thumb, img[data-src], img[src]`、`.duration`、`.subtitle-time`、`.subtitle a[href]` | UAV:270-297；FJ:244-271 |
| compact grid | `a[href]` 內含 `.home-rows-videos-div.search-videos`、`.home-rows-videos-title`、`img[src], img[data-src]` | UAV:316-338；FJ:290-312 |
| 日期 | `.video-details-wrapper, time[datetime]` + `(?<!\d)(20\d{2})-(\d{2})-(\d{2})(?!\d)` | UAV:354-368；FJ:328-342 |
| MP4 | `source[src], a[data-url], a[href]` + `https://[^\s'"<>]+?\.mp4(?:\?[^\s'"<>]*)?` | UAV:182-189；FJ:179-186 |
| 高度 | `(?<!\d)(\d{3,4})\s*p(?!\w)`（re.I） | UAV:159-162；FJ:156-159 |
| 篩選器 | `#genre-modal .genre-option[data-value]` 等（見 4.3） | UAV:371-389；FJ:345-363 |

## 附錄 B：Hanime1 相關但不屬於 adapter 的行為

- 瀏覽篩選 popup／狀態（`browse.py:4018-4082`、`4357-4359`、`4381-4384`）。
- 分類樹（`watch_categories.py:204-252`）。
- 相對日期與 detail 日期確認（`watch.py:1054-1142`、`1225-1235`、`1604-1619`）。
- 中文字幕證據（`video_identity.py:217-223`、`252-260`）。
- 站點辨識與 queue 白名單（`video_identity.py:54-56`、`96-97`；`web/queue.py:38-52`；`downloads.py:119-120`）。
