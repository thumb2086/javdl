# JableTV 站點 adapter 調查（Python → Rust 移植用）

調查日期：2026-12-21。只做調查，不改程式碼。

## 範圍與來源

- UAV：`upstream/UAV-Downloader/src/uav_downloader/sites/jabletv.py`（主）、`.../sites/base.py`、`.../core/config.py`、`.../sites/__init__.py`
- FetchJAV：`upstream/FetchJAV_Public/M3U8Sites/SiteJableTV.py`（主）、`.../M3U8Sites/M3U8Crawler.py`、`.../config.py`、`.../metadata_fetcher.py`
- 補充：`upstream/UAV-Downloader/tests/test_jable_extract.py`、`.../apps/watch.py`、`.../core/video_identity.py`、`.../web/queue.py`
- 文中路徑都相對於專案根目錄 `rust-jav-downloader/`。

兩份 upstream 的 git 歷史都是單一快照 commit（`git log --oneline -3` 只回一個 `docs: refresh star history`），無法用歷史判定先後，只能憑程式碼本身判斷。

---

## 0. 結論摘要

| 問題 | 結論 |
|---|---|
| 站點性質 | 一般 HTML 頁面 + HLS m3u8；沒有 JS 簽章、沒有專用 token |
| Cloudflare | 靠 `curl_cffi` 的瀏覽器 TLS/HTTP2 指紋模擬（`impersonate='chrome'`），備援 `cloudscraper`；可選手動 `cf_clearance` override |
| 影片頁 URL | 只接受 `https://jable.tv/videos/<slug>/`（備用鏡像 `fs1.app`），必須有結尾 `/` |
| 頁面解析 | 三個 regex：`og:title`、`og:image`、頁面第一個 `https://….m3u8` |
| 需要 headers | 只有 `User-Agent`（Chrome 131）+ `kt_rt_lang` cookie；**沒有 Referer** |
| 特殊欄位 | adapter 只給 標題／封面／m3u8；番號從標題或 slug 推導；演員、日期在別的模組 |
| 建議基準 | 以 UAV 版為準（URL 錨定較嚴、`fetch_with_mirrors` 較新較嚴謹、有單元測試），再吸收 FetchJAV 的演員欄位 |

---

## 1. 接受的 URL 形式與影片頁判定

### 1.1 正式 adapter 的正則

UAV（`upstream/UAV-Downloader/src/uav_downloader/sites/jabletv.py:46-47`）：

```python
website_pattern = r'https://jable\.tv/videos/[a-z0-9_-]+/\Z'
website_dirname_pattern = r'https://jable\.tv/videos/([a-z0-9_-]+)/\Z'
```

備用鏡像（`jabletv.py:77-79`）：

```python
class SiteJableTV_Backup(SiteJableTV):
    website_pattern = r'https://fs1\.app/videos/[a-z0-9_-]+/\Z'
    website_dirname_pattern = r'https://fs1\.app/videos/([a-z0-9_-]+)/\Z'
```

- 真正做判定的是 `website_dirname_pattern`：`M3U8Crawler.validate_url` 用 `re.match(..., flags=re.I)`，回傳捕獲組（slug）當 `_dirName`（`base.py:689-694`）。因 `re.I`，slug 實際也接受大寫。
- `website_pattern` 在整個 upstream 裡沒有任何程式引用（grep 只找到定義），是宣告式／文件性欄位。
- `\Z` 表示必須剛好以 `/` 結尾，不能帶 query、fragment 或尾隨字元；`validate_url` 的測試明確驗證「沒有結尾 `/` 就不接受」：`upstream/UAV-Downloader/tests/test_jable_extract.py:40-43`。
- 同一份測試也確認 missav URL 不會被 Jable 接受（`test_jable_extract.py:43`）。

### 1.2 slug 的用途與安全理由

- slug 會變成下載目錄名：`self._dirName = self.validate_url(url)`（`base.py:753`），`self._temp_folder = os.path.join(self._dest_folder, self._dirName)`（`base.py:760`）。
- 原始碼註解明說：捕獲的識別碼會被當成分段目錄，所以只接受單一 canonical slug，絕不接受路徑分隔符、dot segment 或 URL 語法（`jabletv.py:44-45`）。字元類別 `[a-z0-9_-]+` 加 `\Z` 就是為了擋 `../` 類的逃逸。
- 長度保護：dirName 超過 80 字元會被截斷（`base.py:774-776`）。

### 1.3 FetchJAV 版的差異（較寬鬆）

`upstream/FetchJAV_Public/M3U8Sites/SiteJableTV.py:44-45`：

```python
website_pattern = r'https://jable\.tv/videos/.+/'
website_dirname_pattern = r'https://jable\.tv/videos/(.+)/$'
```

`.+` 允許 `/`、`..`、空白等任意字元，且 slug 同樣直接進 `os.path.join`（`M3U8Crawler.py:555, 562`）。移植時不應沿用這個寬鬆版本。

### 1.4 上層應用怎麼分類 URL（不是 adapter 的職責，但 Rust 端常需要）

- 列表／分類頁判定：只要是 `https://(www.)?(jable.tv|fs1.app)/` 開頭就當 listing（`upstream/UAV-Downloader/src/uav_downloader/apps/browse.py:4747-4750`）。
- 站名：host 屬於 `jable.tv / www.jable.tv / fs1.app / www.fs1.app` → `JableTV`（`.../apps/downloads.py:111-123`）。
- 身分識別：`site_from_url` 對 `jable.tv` 與其子網域、`fs1.app` 與其子網域都回 `JableTV`（`.../core/video_identity.py:82-100`）。
- web 佇列只收 https、無帳密、port 443/None、無 fragment 的 URL，且 host 必須在白名單 `jable.tv, fs1.app, jablet.com, jablet.tv, ...`（`.../web/queue.py:43-52`）。注意白名單另含 `jablet.com` / `jablet.tv`，但 adapter 本身不支援這兩個 host。

---

## 2. 從影片頁抽哪些欄位

### 2.1 adapter 本體：只有三個欄位

`_parse_page`（`upstream/UAV-Downloader/src/uav_downloader/sites/jabletv.py:64-74`）：

```python
title = re.search(r'og:title"\s+content="([^"]+)"', text)
image = re.search(r'og:image"\s+content="([^"]+)"', text)
m3u8  = re.search(r'https://[^\s"\']+\.m3u8', text)  # bounded to one URL token
if not (title and image and m3u8):
    return None
return title.group(1), image.group(1), m3u8.group(0)
```

- 結果直接寫進 `self._targetName, self._imageUrl, self._m3u8url`（`jabletv.py:62`）。
- **標題**：`og:title` 的 content；之後會被 `_sanitize_filename` 處理（Windows 保留字、非法字元：`base.py:71-84`, `766-781`）。
- **封面**：`og:image`；下載時存成 `<targetName>.jpg`（`base.py:837-839`）。
- **m3u8**：整頁第一個符合 `https://…\.m3u8` 的 token。沒有檢查 host、沒有偏好 player 區塊，**第一個命中就是答案**。單元測試刻意放了誘餌，證明「取第一個 token、不跨引號」：`tests/test_jable_extract.py:21-33`。
- 三個欄位缺一就回 `None`（`jabletv.py:72-73`），上層再丟例外（`jabletv.py:59-61`）。

頁面 GET 前的 `_validate` 更寬：只要 response 文字同時含 `og:title` 與 `m3u8` 就當成功（`jabletv.py:51-52`）。

### 2.2 番號（code）

adapter 不抽番號。`M3U8Crawler` 之後用標題與 slug 推導：

- 檔名模板：第一個含數字的空白分隔 token 當 code，否則用 dirName（`base.py:101-119`，其中 code 的邏輯在 `105-106`）。
- 佇列顯示：`video_code` 同樣取標題第一個含數字的 token，沒有就用 URL 最後一段（`.../apps/downloads.py:126-134`）。
- slug 本身就是站方影片識別碼，例如 `https://jable.tv/videos/abc-123/` → `abc-123`（`tests/test_jable_extract.py:41`）。

### 2.3 演員、分類、日期：adapter 沒有，但 repo 別處有

- **演員（只有 FetchJAV 有）**：`metadata_fetcher._fetch_jable` 在影片頁選 `.models a[href*="/models/"], a.model[href*="/models/"]`，名稱依序取 `title` 屬性、`span[title]`、純文字，去重且長度 > 1（`upstream/FetchJAV_Public/metadata_fetcher.py:147-161`）。同函式也用 `og:title` / `og:image`（`metadata_fetcher.py:141-146`）。UAV 沒有對應的 metadata_fetcher（grep `_fetch_jable` 在 UAV 無結果）。
- **分類**：影片頁 adapter 不抽分類；分類來自列表頁／`/categories/` 頁（`jabletv.py:310-342`）。另外 UAV 的影片身分層會把 Jable 的「中文字幕」分類當成版本證據 `jable-category-chinese-subtitle`（`.../core/video_identity.py:34, 195, 253`）。
- **日期**：從影片頁 `.info-header span.mr-3` 的相對時間字串（例如「3 天前」）解析，UAV 在 `.../apps/watch.py:1144-1168`、FetchJAV 在 `jable_smalltool.py:1074-1098`。這是 UI 層功能，不是 adapter。

### 2.4 m3u8 的變體與鏡像

- 頁面只給一個 m3u8 URL；若它是 master playlist，通用下載器會依解析度偏好挑 variant：`m3u8obj.playlists` 非空時 `select_variant(...)` 再載入子 playlist（`base.py:893-901`；選擇邏輯 `499-525`）。偏好值支援 `highest/lowest/1080/720/480/360`（`base.py:460-476`）。
- 站點鏡像只有 `jable.tv` 與 `fs1.app`（`.../core/config.py:15-19` 的 `MIRRORS['jable']`）。mirror 機制是換 host、保留 path/query（`base.py:163-165`），所以 `jable.tv` 的影片頁可以改從 `fs1.app` 抓。
- 影片 CDN 不是 jable.tv 本身：`_CDN_BLOCKED_MSG` 明寫「影片 CDN（surrit.com）被 Cloudflare 阻擋」（`base.py:550`）。m3u8 與分段 URL 由 playlist 內的相對路徑解析（`base.py:887-891`, `938`）。

---

## 3. Headers／Cookies／Referer／UA／簽章

### 3.1 頁面請求

- Scraper：有 `curl_cffi` 就用 `cffi_requests.Session(impersonate='chrome')`；否則 `cloudscraper.create_scraper(browser=request_headers, delay=10)`（`jabletv.py:20-24`）。
- `request_headers = {'browser': 'firefox', 'platform': platform.system().lower()}`（`base.py:57`）只傳給 cloudscraper。
- **這就是 Cloudflare 繞過的全部**：模擬瀏覽器 TLS/HTTP2 指紋（curl_cffi）或 cloudscraper 的解 challenge。沒有任何 JS 執行。

### 3.2 Cookie

- `kt_rt_lang` 語言 cookie，分別設在 `.jable.tv` 與 `.fs1.app` 網域（`jabletv.py:27-40`）；設定失敗會被吞掉（`jabletv.py:36-40`）。
- 值來自 i18n 的 `jable_lang`：繁體中文＝空字串（預設）、英文＝`en`、日文＝`jp`（UAV `.../i18n/locales.py:411, 806, 1200, 1595`；FetchJAV `locales.py:561, 1096, 1630, 2165`）。空字串代表站方預設繁中。
- `cf_clearance` override：若使用者手動設定過某 host 的 cookie/UA，`fetch_with_mirrors` 會先用它試一輪，再退回一般請求（`base.py:206-214`）。存放與解析在 `.../core/config.py:807-837`, `844-881`，持久化到 `cf_overrides.json`（`config.py:64-65`）。

### 3.3 媒體請求（m3u8／分段／金鑰）

- 只有 `config.headers`：`User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) ... Chrome/131.0.0.0 Safari/537.36`（`.../core/config.py:11-13`），合併 `_extra_headers`（`base.py:850-852`）。
- Jable 類別**沒有**設定 `_extra_headers`，所以**沒有 Referer、沒有 Origin**。對照：MissAV 會設 `Referer`/`Origin`（`.../sites/missav.py:205, 213`）、SupJav 設 `Referer`（`.../sites/supjav.py:395`）、Hanime1 設 `Referer`（`.../sites/hanime1.py:451`）。
- 沒有任何簽章、token、時間戳或加密參數。

---

## 4. 特殊流程

### 4.1 列表／分頁／搜尋／分類

`JableTVList`（`jabletv.py:82-195`）：

- 只接受以 `https://jable.tv` 開頭的 URL；`fs1.app` 列表不支援（`jabletv.py:93`）。
- 排序映射（`jabletv.py:83-87`）：`最高相關=''`（只在搜尋時提供）、`近期最佳=post_date_and_popularity`、`最近更新=post_date`、`最多觀看=video_viewed`、`最高收藏=most_favourited`。`getSortTypeList` 在非搜尋時刪掉第一項（`jabletv.py:170-173`）。
- 每頁 24 部：`totalPages = (totalLinks + 23) // 24`（`jabletv.py:115`）。
- 總數與標題：`div.title-box` 的 `span` 文字取第一個空白前段轉 int；沒有就退回已抓到的連結數（`jabletv.py:100-106`）。
- 目前排序：優先在 `ul[id*=_sort_list] li.active`，否則任何 `li.active`（`jabletv.py:108-114`）。
- 搜尋關鍵字：從 URL 第 5 段 `uu[4]` 取得（`jabletv.py:118-123`）。**注意**：這假設搜尋 URL 是路徑式 `/search/<keyword>/`；若傳入 `?q=` 形式，`uu[4]` 會是 `?q=...`，之後分頁會組出 `?q=?q=...`（`jabletv.py:183-192`）。FetchJAV 的 GUI 用路徑式（`upstream/FetchJAV_Public/gui_modern.py:8946, 11271-11272`，註解說 jable.tv 只接受未編碼路徑），UAV 的 browse 卻用 `?q=`（`.../apps/browse.py:4378`）。移植時應以路徑式為準，或把兩種都正規化。
- 會員限定影片會被排除：先收集 `div.ribbon-top-left` 文字為「會員」的卡片，排除其父 `a[href]`（`jabletv.py:144-145`, `155`）。
- 卡片解析：`div.detail` → `h6 a` 的 href／文字；縮圖取父層 `div.video-img-box img` 的 `data-src`，沒有才用 `src`（`jabletv.py:150-164`）。
- 分頁 URL（`jabletv.py:178-195`）：`<list url>?from=<index+1>`；有排序時 `?sort_by=<key>&from=...`；搜尋則 `https://jable.tv/search/?q=<kw>&...`。`from` 是 1 起算的頁碼，`currentPage` 從 0 起算。
- `_url_get` 回傳列表 div（或 `None`），`isVaildLinks()` 以 `islist is not None` 判定（`base.py:1520-1528`）。

`JableTVBrowser`（`jabletv.py:198-386`）是給 GUI 用的站點輔助：

- 首頁區塊：`latest-updates/`、`hot/`、`new-release/`（`jabletv.py:204-208`）。
- 熱門時間篩選：`t=today|week|month`（`jabletv.py:211-216`）。
- 側欄標籤是**寫死的 slug 表**（`jabletv.py:219-294`），不是動態抓的；URL 形式 `https://jable.tv/tags/<slug>/`（`jabletv.py:306-308`）。
- `/categories/` 頁：抓所有 `a[href*="/categories/"]`，從文字解析數量（支援「部影片」與「videos」）並從 href 取 slug（`jabletv.py:310-342`）。
- `fetch_page`：從 `div#list_videos*` 解析卡片，欄位含 url／title／thumbnail（`data-src`）／duration（`span.label`）（`jabletv.py:344-377`）。
- 共用一個全域 scraper 單例，帶鎖（`jabletv.py:17-18`, `296-304`）。

### 4.2 Cloudflare 處理

1. 首選 `curl_cffi` 瀏覽器指紋模擬（`jabletv.py:20-24`）。
2. 鏡像輪替：`fetch_with_mirrors` 依序試「原始 host → 上次成功的 sticky host → 其餘鏡像」（`base.py:188-197`）。
3. CF 攔截頁判定：看 `cf-mitigated` header 與內容標記 `just a moment`／`cf-browser-verification`／`cf_chl_`；註解明確警告 `challenge-platform` 在成功頁面也會出現，不能用（`base.py:167-175`）。FetchJAV 舊版則把任何 403/429/503 都當攔截（`M3U8Crawler.py:145-146`），UAV 新版已修正並註明「狀態碼本身不是證據」（`base.py:169-171`）。
4. 手動 `cf_clearance` override（見 3.2）。
5. 沒有內建瀏覽器、沒有 JS challenge solver。

### 4.3 重試與多來源

`fetch_with_mirrors`（UAV，`base.py:177-272`）：

- 每個 host／每次嘗試遇到 transport error 重試 1 次（共 2 次）：`base.py:219-231`。
- HTTP 429：只有站點列在 `RATE_LIMIT_WAITS` 才等待後重試；目前只有 supjav（`.../core/config.py:25-27`；`base.py:215, 228-230`）。Jable 沒有等待策略。
- 被 CF 攔截、或 redirect 到白名單外 host、或 HTTP >= 400 都跳過該 host（`base.py:235-247`）。
- 每個回應都要通過 `validate(resp)` 才算成功，成功後記住 sticky host（`base.py:249-256`）。
- 全部失敗時：有 transport／HTTP／redirect 失敗就丟 `RuntimeError`（訊息刻意不含 URL、proxy、cookie 等敏感內容：`base.py:257-271`）；否則回 `'empty'`（看到真頁面但驗證失敗）或 `'blocked'`（只有 challenge 證據）（`base.py:272`）。

### 4.4 HLS 金鑰

Jable 不覆寫任何 HLS 方法；通用流程在 `base.py`：

- 只支援 `AES-128`、keyformat 為 `identity` 或未指定（`base.py:916-919`）。
- 金鑰 URI 以 playlist 最終 URL 解析，抓 15 秒 timeout，必須是 16 bytes（`base.py:920-935`）。
- 每個 `EXT-X-KEY` 只套用到下一個宣告前的分段，且每個分段有自己的 cipher，不跨執行緒共用（`base.py:907-937`, `945-961`）。
- 沒有顯式 IV 時，隱式 IV＝分段 media sequence（考慮 `EXT-X-MEDIA-SEQUENCE` 非 0）：`base.py:903-905`, `954-960`。
- 金鑰或分段若被 CF 阻擋，會辨識 `_is_cf_block_resp` 並丟 `MirrorsBlockedError`，訊息指向 surrit.com CDN（`base.py:633-656`, `863-874`, `927-928`, `550`）。

---

## 5. 錯誤處理與邊界

| 情況 | 行為 | 引用 |
|---|---|---|
| 所有鏡像被 CF 擋 | `MirrorsBlockedError`，中文訊息建議換 VPN／網路 | `jabletv.py:55-58` |
| 頁面取回但解析失敗 | 一般 `Exception`（「版面改版或影片不存在」） | `jabletv.py:58`, `60-61` |
| 缺 og:title／og:image／m3u8 | `_parse_page` 回 `None` → 例外 | `jabletv.py:72-73` |
| `_validate` 沒過 | 視為 `empty`，最後丟 `Exception` | `jabletv.py:51-52`, `58` |
| 列表頁例外 | `_url_get` 全部吞掉，回傳 `divlist`（可能是 `None` 或半成品） | `jabletv.py:127-168` |
| 列表頁無效 | `__init__` 只印錯並 return，物件半初始化 | `jabletv.py:94-98` |
| 總數抓不到 | 退回 `len(self.links)` | `jabletv.py:104-105` |
| 語言 cookie 設定失敗 | 忽略 | `jabletv.py:36-40` |
| 分類頁抓取失敗 | 只回傳首頁區塊，不拋錯 | `jabletv.py:316-324`, `340-341` |
| `fetch_page` 非 blocked 失敗 | 回空陣列 | `jabletv.py:353-356`, `376-377` |
| `fetch_page` blocked | `MirrorsBlockedError` | `jabletv.py:354-355` |
| 會員限定影片 | 從列表排除 | `jabletv.py:144-145` |

其他邊界：

- `JableTVList` 若傳入 `https://jable.tv/`（只有 3 段），`self.url` 根本不會被設定（`jabletv.py:118-123`），之後 `loadPageAtIndex` 會 AttributeError（`jabletv.py:183-192`）。
- `_url_get` 若在設定 `self.links` 之前出錯（例如 `find_parent('a')` 缺席），會回傳非 None 的 divlist 但 `self.links` 不存在，`__init__` 後續 `len(self.links)` 可能再炸（`jabletv.py:144-145`, `167-168`, `105`, `125`）。
- 解析是直接對原始 HTML 做 regex：若站方把屬性改成單引號、把 m3u8 寫成 `https:\/\/`（JSON escaping）或協議相對 `//`，兩個 regex 都會失敗（`jabletv.py:69-71`）。
- m3u8 regex 取第一個命中，若頁面先出現廣告／推薦的 m3u8 就會抓錯（測試只保證不貪婪，不保證語意正確：`tests/test_jable_extract.py:21-33`）。
- 下載階段對 m3u8 內容另有檢查：沒有 `#EXTM3U` 或 HTTP 非 200 都算失敗，並區分 CF 阻擋（`base.py:859-880`）。

---

## 6. 兩份 repo 的差異與建議

`SiteJableTV.py` 與 `jabletv.py` 幾乎逐行相同（同樣的 `_make_scraper`、`_apply_jable_lang`、`SiteJableTV`、`SiteJableTV_Backup`、`JableTVList`、`JableTVBrowser`），差異集中在周邊：

| 項目 | UAV | FetchJAV |
|---|---|---|
| URL 正則 | `[a-z0-9_-]+` + `\Z`，安全錨定（`jabletv.py:46-47`） | `.+`，寬鬆（`SiteJableTV.py:44-45`） |
| `fetch_with_mirrors` | 較新：429 等待、sanitized `RuntimeError`、區分 transport/HTTP/redirect（`base.py:177-272`） | 較舊：兩輪掃描、輪與輪之間清 cookie、任何 403/429/503 都當 challenge（`M3U8Crawler.py:142-233`） |
| CF 攔截判定 | header＋內容標記，明說狀態碼不是證據（`base.py:167-175`） | 先看 403/429/503（`M3U8Crawler.py:145-146`） |
| 演員 metadata | 無 | `_fetch_jable` 抽 `.models a`（`metadata_fetcher.py:123-164`） |
| 日期抽取 | `watch.py:1144-1168` | `jable_smalltool.py:1074-1098` |
| 單元測試 | `tests/test_jable_extract.py`（解析精準度、URL 錨定、分類計數） | 沒有對應的 Jable 解析測試 |
| 語言來源 | `uav_downloader.i18n.locales`（`jabletv.py:14`, `32`） | `locales`（`SiteJableTV.py:14`, `32`） |
| 鏡像表 | jable 只有 2 個 host（`config.py:15-19`） | jable 也是 2 個，另多 supjav/hanime1/hanimetv/tnaflix（`config.py:12-19`） |

**建議**：以 **UAV 版為準**（`jabletv.py` + `base.py` 的 `fetch_with_mirrors` + `test_jable_extract.py` 當行為規格），原因是安全錨定、較嚴謹的錯誤分類與現成測試；FetchJAV 的演員抽取（`metadata_fetcher.py:147-161`）可當選配欄位一併移植。兩者都有的 `JableTVBrowser` 標籤表是靜態資料，直接搬即可。

---

## 7. 動態 code／難以直接移植的地方

1. **TLS 指紋模擬**：`curl_cffi` 的 `impersonate='chrome'`（`jabletv.py:23`）與 cloudscraper 的 challenge 處理（`jabletv.py:24`）是 Python 專屬。Rust 端要對應到可模擬 BoringSSL ClientHello/HTTP2 的 client（本專案 `rust/research/http-hls.md` 已評估 `wreq` + Emulation；純 `reqwest` 做不到）。
2. **Cookie jar 的網域作用域**：`kt_rt_lang` 要分別種在 `.jable.tv` 與 `.fs1.app`（`jabletv.py:36-38`）。Rust 端要用 URL 建 cookie（例如 `reqwest::cookie::Jar` 的 `add_cookie_str(cookie, &url)`），不能當成全域 header。
3. **`cf_clearance` override**：需要可注入的 UA + cookie 設定，且只對特定 host 生效（`base.py:206-214`；`config.py:807-837`）。Rust 端要做成 config 物件，不是寫死。
4. **HTML 解析**：`BeautifulSoup` 的 CSS 選擇器與 `id=lambda x: x.startswith('list_videos')` 這種動態 predicate（`jabletv.py:133, 140, 348, 359`）要用 Rust HTML parser + CSS selector（`[id^="list_videos"]`）重寫。
5. **m3u8 語意**：Python `m3u8` 套件的 `base_uri`、`media_sequence`、key 繼承等行為（`base.py:859-943`）不是單純 parser。`rust/research/http-hls.md` 已結論：`m3u8-rs` 只當 parser，外層要自建正規化模型（key 不會自動延續）。
6. **AES-128-CBC + 隱式 IV**：`base.py:945-961`；Rust 用 `aes` + `cbc`。
7. **Mirror sticky 狀態**：`_active_host` 是 process 全域 dict，帶鎖（`base.py:160-161`, `190-197`, `254-255`）。Rust 端需要共享狀態（`Mutex`/`DashMap`）。
8. **分段下載／續傳／合併／ffmpeg remux**：`base.py` 大量邏輯（例如 `_mergeMp4Chunks` 1006-1071、`_remux_to_mp4` 1073-1130、分段重試 1132-1243）與站點無關，屬共用下載器，不是 Jable adapter 的一部分；移植時應獨立成 crate 工作。
9. **i18n 語言 cookie**：`kt_rt_lang` 的值由 UI 語言決定（`jabletv.py:27-34`），Rust 端要有同樣的語言設定。
10. **沒有 JS 引擎需求**：m3u8 直接出現在 HTML，`_parse_page` 不需要執行 JS（`jabletv.py:64-74`）。這是好消息：唯一「動態」的部分只有 Cloudflare 的 TLS 指紋。
