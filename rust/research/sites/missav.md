# MissAV 站點 adapter 研究

版本快照：2026-12-21。這份研究只根據 repo 內的既有程式碼與測試，**沒有**對 missav.ai 做線上實測；凡涉及「現在線上頁面長怎樣」的推論都標在最後一節。

## 來源與引用慣例

- `U/` = `upstream/UAV-Downloader/src/uav_downloader/`
- `F/` = `upstream/FetchJAV_Public/`

| 角色 | UAV-Downloader | FetchJAV |
|---|---|---|
| 站點 adapter | `U/sites/missav.py` | `F/M3U8Sites/SiteMissAV.py` |
| 共用下載基底 | `U/sites/base.py` | `F/M3U8Sites/M3U8Crawler.py` |
| 站點設定 | `U/core/config.py` | `F/config.py` |
| 站點註冊 | `U/sites/__init__.py` | `F/M3U8Sites/__init__.py` |
| 影片 metadata | 只有日期抽取 `U/apps/watch.py` | `F/metadata_fetcher.py` |
| 測試 | `U/tests/test_missav_*.py` | `F/tests/test_missav_parsing.py` |

---

## 0. 結論摘要

| 問題 | 結論 | 依據 |
|---|---|---|
| 鏡像網域 | 4 個：`missav.ai`、`missav.ws`、`missav.live`、`missav123.com` | `U/core/config.py:15-19`、`F/config.py:12-19` |
| 影片頁判定 | 路徑只有一段 slug（可選 `dmNNN/` 與語言前綴）；UAV 要求 slug 含數字，FetchJAV 用黑名單排除分類頁 | `U/sites/missav.py:159-177`、`F/M3U8Sites/SiteMissAV.py:56-122` |
| 抽取欄位 | 下載 adapter 只抽 `og:title`、`og:image`、m3u8；番號／演員／分類／日期等 detail 欄位在 FetchJAV 的 metadata_fetcher | `U/sites/missav.py:217-249`、`F/metadata_fetcher.py:169-249` |
| m3u8 來源 | 在內含 `eval(function(p,a,c,k,e,d)` 的 `<script>` 裡解 Dean Edwards packer，再找 `source=`；沒有 CDN 鏡像，只有 master playlist 的解析度變體 | `U/sites/missav.py:20-45,232-251`、`U/sites/base.py:893-901` |
| Headers | `User-Agent`（Chrome 131）＋頁面 host 的 `Referer`／`Origin`；curl_cffi 模式下移除 UA 由 impersonation 提供 | `U/core/config.py:11-13`、`U/sites/missav.py:205,213`、`U/sites/base.py:664-672` |
| Cloudflare | `cloudscraper` 或 `curl_cffi impersonate='chrome'`；可用每 host 的 `cf_clearance`＋UA override | `U/sites/missav.py:192-201`、`U/core/config.py:807-837` |
| 分段限流 | 每片最多 4 workers、全域 8 併發、10 輪重試、1.5→8 秒線性退避 | `U/sites/missav.py:104-111` |
| 建議 | 以 UAV 為行為基準；欄位抽取補 FetchJAV 的 metadata_fetcher；URL 語言前綴可參考 FetchJAV 的較寬清單 | 見第 6 節 |

---

## 1. 接受的 URL 形式與影片頁判定

### 1.1 鏡像網域

實際設定只有四個網域：

- UAV：`MIRRORS = {'missav': ['missav.ai', 'missav.ws', 'missav123.com', 'missav.live'], ...}`（`U/core/config.py:15-19`）
- FetchJAV：相同四項（`F/config.py:12-19`）

其他地方的網域集合：

- `MISSAV_VIDEO_HOSTS` 額外列出 `www.` 變體：`missav.ai`／`missav.ws`／`missav.live`／`missav123.com` 各含 `www.`（`U/core/video_identity.py:41-46`）。
- UAV 的 URL 正則允許 `www.`、三個 `missav.*` 網域與 `missav123.com`（`U/sites/missav.py:159-164`）。
- FetchJAV 的正則較寬：`(?:[a-zA-Z0-9-]+\.)?missav(?:123)?\.[a-zA-Z0-9]+`，任何子網域與 TLD 都算（`F/M3U8Sites/SiteMissAV.py:70`）；`validate_url` 的 host 檢查甚至是「正則符合 **或** host 字串包含 `missav`」（`F/M3U8Sites/SiteMissAV.py:86-88`）。
- UAV 的 Web 佇列只接受 `MISSAV_VIDEO_HOSTS` 裡的主機，且必須是 https（`U/web/queue.py:43-52`）。

> 移植建議：鏡像清單用 4 個正式網域；host 判定要「等於或 `.` 結尾」的嚴格匹配，不要照搬 FetchJAV 的 `'missav' in host`。

### 1.2 UAV 的判定

正則（`U/sites/missav.py:159-164`）：

```text
https://(?:www\.)?(?:missav\.(?:ai|ws|live)|missav123\.com)/
(?:dm\d+/)?(?:(?:cn|en|ja|ko|ms|th)/)?
([a-zA-Z0-9][a-zA-Z0-9_-]*)/?$
```

流程（`U/sites/missav.py:167-177`）：

1. 非字串或長度 > 2048 直接拒絕（`:171`）。
2. 用基底類別的 `re.match(cls.website_dirname_pattern, url, re.I)` 取 capture group 1（`U/sites/base.py:689-694`）。
3. 再排除：
   - slug 為 `fc2` 或 `1pondo`（分類頁，不是影片）
   - slug 完全沒有數字
   - slug 本身長得像 `dm\d+`
   （`U/sites/missav.py:174-176`）
4. 通過則回傳 slug；slug 之後成為 `_dirName`（`U/sites/base.py:753`）。

正則只接受 https、不接受 query string（`$` 錨定在可選斜線之後），這點在貼上網址時是刻意的嚴格。

測試中的接受／拒絕案例：

- 接受：`/sone-543`、`/cn/sone-543-chinese-subtitle`、`/dm1151/092014_887`、`/dm464/081012-097`、`/en/mdhg0020`、`/dm13/en/mcy0244`、`/dm13/en/mkyba008`（`U/tests/test_missav_parsing.py:26-35`）
- 拒絕：`/dm278/chinese-subtitle`、`/dm539/new`、`/dm298/en/today-hot`、`jable.tv/videos/x/`（`U/tests/test_missav_parsing.py:38-42`）
- 分類頁 `dm541/fc2`、`dm4854130/1pondo` 被拒，但影片 `/fc2-12345` 接受（`U/tests/test_missav_category_identification.py:5-8`）

ReDoS：早期 pattern 對 40k 字元的惡意輸入是二次時間（約 8 秒），現在改寫成線性；測試要求 < 0.5 秒（`U/tests/test_missav_parsing.py:45-53`，說明見 `U/sites/missav.py:169-170`）。

列表頁的連結另外要通過 `_clean_usable_video_url`（`U/sites/missav.py:321-339`）：

- 空字串或含空白／控制字元 → 拒絕
- 路徑含 `/search/` → 拒絕
- 必須 https、無帳密、無自訂 port
- 去掉 query／fragment 後再呼叫 `SiteMissAV.validate_url`

### 1.3 FetchJAV 的判定

FetchJAV 完全覆寫 `validate_url`（`F/M3U8Sites/SiteMissAV.py:73-122`），正則 `website_pattern`（`:70-71`）雖然也指派給 `website_dirname_pattern`（`:71`），但覆寫版並未使用它。

流程：

1. 字串 strip；`urlsplit` 失敗 → 拒絕（`:74-81`）。
2. scheme 必須是 `http` 或 `https`（`:83-84`）——比 UAV 寬。
3. host 必須符合 `(?:^|\.)missav(?:123)?\.[a-z0-9]+$` **或**包含 `missav`（`:86-88`）。
4. path 切段；第一段若是 `genres`、`tags`、`actresses`、`makers`、`search`、`api`、`static` 等 section 就拒絕（`:65-68,90-99`）。
5. 若第一段是 `dm\d+` 就移除（`:101-102`）。
6. 若第一段是語言碼就移除：`cn|en|ja|ko|ms|th|zh|tw|hk|vi|id|de|es|fr|ru|pt|it`（`:104-105`）。
7. 剩下必須剛好一段（`:107-108`）。
8. slug 不得在黑名單（`:56-64,113-114`），必須符合 `^[a-zA-Z0-9][a-zA-Z0-9\-_]*$`（`:116-117`），且至少含一個數字、`-` 或 `_`（`:119-120`）。
9. 回傳 slug。

測試案例（`F/tests/test_missav_parsing.py:24-44`）：

- 接受：`sone-543`、`cn/sone-543-chinese-subtitle`、`dm1151/092014_887`、`dm464/081012-097`、`dm31/en/lb0029`、`en/lb0029`、`lb0029`、`missav.ws/en/lb0029`、`missav123.com/lb0029`、`siro1234`、`fc2-ppv-1234567`
- 拒絕：`dm278/chinese-subtitle`、`dm539/new`、`genres/drama`、`search/sone`、`actresses/Yua Mikami`、`jable.tv/videos/x/`

### 1.4 差異與邊界

| 面向 | UAV | FetchJAV |
|---|---|---|
| scheme | 只 https（`U/sites/missav.py:160`） | http/https（`F/M3U8Sites/SiteMissAV.py:83`） |
| host | 固定 4 網域（`U/sites/missav.py:161`） | 任何 `missav*.<tld>`，甚至含 `missav` 字樣即可（`F/M3U8Sites/SiteMissAV.py:87`） |
| 語言前綴 | `cn,en,ja,ko,ms,th`（`U/sites/missav.py:162`） | 17 種以上（`F/M3U8Sites/SiteMissAV.py:104`） |
| slug 規則 | 必須含數字；排除 `fc2`、`1pondo`、`dmNNN`（`U/sites/missav.py:174-176`） | 黑名單＋字元集；有數字或 `-`／`_` 即可（`F/M3U8Sites/SiteMissAV.py:56-64,116-120`） |
| query | 不接受（`$` 錨定） | `urlsplit` 只看 path，query 被忽略（`F/M3U8Sites/SiteMissAV.py:90`） |

---

## 2. 從影片頁抽哪些欄位

### 2.1 下載 adapter 本體

`SiteMissAV.get_url_infos` 只設定三個核心欄位（`U/sites/missav.py:203-251`；FetchJAV 完全相同，`F/M3U8Sites/SiteMissAV.py:142-189`）：

| 欄位 | 來源 | 行號 |
|---|---|---|
| `_targetName`（標題） | `og:title"\s+content="([^"]+)"`；失敗時 BeautifulSoup `meta[property=og:title]` | `U/sites/missav.py:217-223` |
| `_imageUrl`（封面） | `og:image"\s+content="([^"]+)"` | `U/sites/missav.py:227-229` |
| `_m3u8url` | 解包後的 script，見 2.3 | `U/sites/missav.py:232-249` |

UAV 額外在標題後補上版本標記（`enrich_missav_title`，`U/sites/missav.py:59-89,224`）：若 URL slug 以 `-uncensored-leak`、`-chinese-subtitle(s)`、`-english-subtitle(s)`、`-reducing-mosaic`、`-reduced-mosaic` 結尾，就在標題的番號後插入大寫標記（`-UNCENSORED-LEAK` 等，`:48-56`），避免不同版本存成同名檔案。測試見 `U/tests/test_missav_parsing.py:111-121`。同樣的後綴清單也出現在 `U/core/video_identity.py:71-79`，是版本識別的一部分。

標題進到檔名前還會：

- 做 Windows 可攜字元轉換、保留字處理（`U/sites/base.py:71-84`）
- 依 `filename_mode`（`full-title`／`code-only`）或 `filename_template` 套用（`U/sites/base.py:87-119`）；template 的 `site` 在 host 含 `missav` 時是 `MissAV`（`:111-117`）
- 超過 Windows／POSIX 長度上限時截斷並保留 UID 後綴（`U/sites/base.py:133-154`）
- `_dirName` 超過 80 字元時截斷（`U/sites/base.py:774-776`）
- 空標題時退回 slug 或 `video`（`U/sites/base.py:777-779`）

### 2.2 FetchJAV 的 metadata_fetcher（detail 頁欄位）

UAV 沒有對 MissAV detail 頁做完整 metadata 抽取，只在 Watcher 裡抽日期（`U/apps/watch.py:1170-1223`）。FetchJAV 的 `_fetch_missav` 才是完整的（`F/metadata_fetcher.py:169-249`）：

| 欄位 | 抽取方式 | 行號 |
|---|---|---|
| title | `og:title` meta | `:184-186` |
| thumbnail | `og:image` meta | `:187-189` |
| duration | `og:video:duration`，再格式化 | `:190-192` |
| release_date | `og:video:release_date` | `:193-195` |
| director | `og:video:director` | `:196-198` |
| actress | 重複的 `og:video:actor`，加上 `a[href*="/actresses/"]` 的連結文字 | `:199-216` |
| actress_urls | 上述演員頁連結 | `:200-216` |
| code（番號） | `div.text-secondary` 列的「番號」，轉大寫 | `:218-231` |
| title fallback | 列上的「標題」 | `:232-233` |
| actress fallback | 列上的「女優」，逗號分隔 | `:234-235` |
| director fallback | 列上的「導演」 | `:236-237` |
| studio | 列上的「發行商」 | `:238-239` |
| release_date fallback | 列上的「發行日期」 | `:240-241` |
| series | 列上的「系列」 | `:242-243` |
| tags | 「類型」＋「標籤」，再去噪 | `:244-246` |

`div.text-secondary` 的列解析方式是：取第一個 `span` 當 label（去掉尾端 `：`），整列文字再去掉 label 前綴（`F/metadata_fetcher.py:218-229`）。`_clean_tags` 會丟掉跟演員／導演／片商／系列／番號同名的 tag、長度 > 40 的 tag（`F/metadata_fetcher.py:67-83`）。

演員頭像：先找演員頁 `og:image`（`F/metadata_fetcher.py:252-275`）；若沒有演員頁，就用 `https://missav.ai/actresses/{quote(name)}`（`:271-274`）。

日期抽取（Watch／smalltool 用）有三種方法，UAV 與 FetchJAV 一致（`U/apps/watch.py:1170-1223`、`F/jable_smalltool.py:1100-1153`）：

1. 頁面文字中「発売日／發售日／配信開始日／Release Date／上架日期／更新」後面的 `YYYY/MM/DD`，或反過來「日期 + 発売/release/上架」（`U/apps/watch.py:1190-1200`）
2. `meta` 的 property/name 含 `release`、`date`、`published`，content 以 `YYYY-MM-DD` 開頭（`:1202-1210`）
3. `<time datetime="YYYY-MM-DD...">`（`:1212-1219`）

番號的通用抽取：`_CODE_RE = ([a-zA-Z]{2,6}[ _\-]?\d{3,6})`，正規化成大寫、去空格、`_`→`-`（`F/metadata_fetcher.py:21,37-41`）。`fetch_video_metadata` 會先用 detail 頁的 code，沒有才從標題／URL 猜（`:651-654`），英文 identity 欄位優先採用 JavGuru／JAV Database（`:625-627,655-668`），MissAV 只補缺（`:692-697`）；需要時用 `MissAVBrowser.search(code)` 找 MissAV 頁（`:581-589`）。

### 2.3 m3u8 來源、變體與鏡像

抽取流程（`U/sites/missav.py:232-249`；FetchJAV `F/M3U8Sites/SiteMissAV.py:170-187` 完全相同）：

1. `re.findall(r'<script[^>]*>(.*?)</script>', html, re.DOTALL)`。
2. 只處理同時含 `eval(function` 與 `m3u8` 的 script。
3. `_unpack_js_eval` 解 Dean Edwards packer（`U/sites/missav.py:20-45`）。
4. 先找主要來源：`source\s*=\s*[\\']*(https?://[^'\\;\s]+\.m3u8)`（`:240-241`）——`source\s*=` 不會誤中 `source842=`。
5. 找不到就退回「區塊裡任何 m3u8 URL」（`:246-249`）。
6. 都沒有 → `Exception("Could not find m3u8 URL for ...")`（`:251`）。

**沒有 m3u8/CDN 鏡像清單。** 鏡像輪替只作用在影片頁 URL（`fetch_with_mirrors`，`U/sites/missav.py:208`；宿主替換見 `U/sites/base.py:163-165,188-204`）。m3u8 與分段請求一律用頁面抽到的絕對 URL（`U/sites/base.py:854-857,893-894`）。CDN 被擋時的错误訊息提到 `surrit.com`（`U/sites/base.py:550`）。

變體來自 HLS master playlist：

- 若 m3u8 有 `playlists`，用 `select_variant` 依解析度偏好（`highest`／`lowest`／`1080`／`720`／`480`／`360`）挑一個（`U/sites/base.py:893-901`、`:499-525`；偏好定義 `:459-481`）。
- 再載入該 variant playlist，之後的 key／segment 都以最終 playlist URL 為 base（`U/sites/base.py:875-891,913-938`）。`_playlist_base` 特別保留「最終回應 URL 含檔名」以正確解析 query-only 子 URI（`:875-885`）。

### 2.4 番號與檔名

- URL slug 是站點層的唯一識別（`U/sites/base.py:753`）。
- `filename_template` 的 `code`：取標題第一個 token，若含數字就用它，否則用 slug（`U/sites/base.py:104-107`）。
- metadata 層的番號來自 detail 頁「番號」列（`F/metadata_fetcher.py:230-231`）或通用 regex（`:651-654`）。

---

## 3. Headers / Cookies / Referer / User-Agent / 特殊簽章

| 項目 | 內容 | 依據 |
|---|---|---|
| User-Agent | `Mozilla/5.0 (Windows NT 10.0; Win64; x64) ... Chrome/131.0.0.0 Safari/537.36` | `U/core/config.py:11-13`、`F/config.py:8-10` |
| 頁面 Referer/Origin | 用**實際成功的鏡像 host**：`Referer: https://{host}/`、`Origin: https://{host}` | `U/sites/missav.py:205,213`、`F/M3U8Sites/SiteMissAV.py:144,152` |
| 媒體請求 headers | `{**headers, **self._extra_headers}`，即 UA＋上述 Referer/Origin | `U/sites/base.py:850-852` |
| curl_cffi | `Session(impersonate='chrome')`；送請求前**移除 User-Agent header**，由 impersonation 決定 | `U/sites/missav.py:196-197`、`U/sites/base.py:664-672`、`F/M3U8Sites/M3U8Crawler.py:478-492` |
| cloudscraper | `create_scraper(browser=request_headers, delay=10)`，其中 `request_headers = {'browser': 'firefox', 'platform': platform.system().lower()}` | `U/sites/base.py:57`、`U/sites/missav.py:199-200`、`F/M3U8Sites/M3U8Crawler.py:54`、`F/M3U8Sites/SiteMissAV.py:138-139` |
| Cookies | 沒有自己的 cookie jar；只有 CF override 的 `cf_clearance` | `U/sites/base.py:206-214`、`U/core/config.py:788-837` |
| CF override 格式 | 每 host 存 `{cookie: cf_clearance 值, ua: 選填}`，檔案 `cf_overrides.json`（FetchJAV 在 `%APPDATA%\FetchJAV\`） | `U/core/config.py:64-65,788-837,844-881`、`F/config.py:64-66,627-743` |
| Proxy | 手動／系統／直連三種模式，明確傳空 proxy 避免繼承環境變數 | `U/core/config.py:767-785`、`F/config.py:606-624` |
| 特殊簽章 | **沒有**。程式裡沒有 HMAC/token 之類的簽章；唯一的混淆是頁面的 JS packer | `U/sites/missav.py:232-249` |

補充：

- FetchJAV 的 `fetch_with_mirrors` 第二輪會清掉 scraper 的 cookies（`F/M3U8Sites/M3U8Crawler.py:221-231`）；UAV 沒有這個行為。
- CF override 在每 host 的第一次嘗試會帶上 `cf_clearance` cookie 與對應 UA，失敗才退回普通 headers（`U/sites/base.py:206-214`）。
- `cloudscraper` 的 `browser` 參數是瀏覽器指紋設定，不是真正的 request headers；`platform.system().lower()` 在 Windows 得到 `windows`（`U/sites/base.py:57`）。

---

## 4. 特殊流程

### 4.1 鏡像輪替

`fetch_with_mirrors`（`U/sites/base.py:177-272`）：

1. 順序：原始 host（若在鏡像清單）→ 上次成功的 sticky host → 其餘鏡像，去重保序（`:188-197`）。
2. 每個 host 用 `_swap_host` 換 netloc、保留 scheme/path/query（`:163-165,204`）。
3. 每個 host 最多 1 次 transport retry（`:219-231`）。
4. 回應若是 CF interstitial 就跳下一個 host（`:235-237`）。
5. 最終 redirect 的 host 必須在鏡像清單，否則視為不可信（`:238-244`）。
6. `validate(resp)` 成功才把該 host 記為 sticky（`:249-256`）。
7. 429 若站點有設定 `RATE_LIMIT_WAITS`，等待後同 host 重試（`:228-230`；UAV 設定見 `U/core/config.py:25-27`，只有 supjav 有）。

回傳 `(resp, host, reason)`，`reason` 為 `ok`／`empty`／`blocked`（`U/sites/base.py:184-187,272`）。transport／HTTP／不可信 redirect 會丟出已去識別化的 `RuntimeError`（`:257-271`）。

FetchJAV 版本（`F/M3U8Sites/M3U8Crawler.py:152-233`）大致相同，但：

- 外層多跑兩輪，第二輪前清 cookies（`:170,221-231`）。
- 把 HTTP 403／429／503 一律當成 CF interstitial（`:142-150`）——UAV 只有 `cf-mitigated` header 或 body 標記才算（`U/sites/base.py:167-175`）。
- 沒有 429 等待，也沒有錯誤細節的 `RuntimeError`；失敗一律回 `empty`／`blocked`（`:233`）。

### 4.2 分頁

`page_url(base, page)`：第 1 頁回原 URL；否則 `?page=N`，已有 query 時用 `&page=N`（`U/sites/missav.py:475-481`、`F/M3U8Sites/SiteMissAV.py:291-297`）。測試：`U/tests/test_missav_parsing.py:85-88`。

### 4.3 搜尋

- URL：`https://missav.ai/{lang}/search/{q}`，query 用 `quote(q, safe='')`；沒有 lang 就省略前綴（`U/sites/missav.py:464-473`、`F/M3U8Sites/SiteMissAV.py:280-289`）。FetchJAV GUI 的搜尋固定不帶 lang（`F/browser.py:602-617`）。
- 空結果判定（UAV 較完整）：`_EMPTY_LISTING_RECORDS` 有 7 種語言的「No records」，並排除 `template`／`hidden`／`x-show`／`x-if`／`aria-hidden=true` 的非作用中節點（`U/sites/missav.py:302-310,392-416`）。
- 動態搜尋頁（只有 JS shell）：偵測 `recombee.SearchItems`、`recommendItems.length`、`template[x-for]`，再配合 `filters=` 連結或 `h1` 的「Search result of」等多語標記（`U/sites/missav.py:311-319,418-433`）。這種頁面會丟 `RuntimeError('...JavaScript-only search page...')`（`:459-461`）而不是假裝 0 筆。
- FetchJAV 沒有空頁／動態頁判定，只有「有沒有卡片」：`div.thumbnail` 或 `div.group, article.video-item, div[class*="grid"] > div`（`F/M3U8Sites/SiteMissAV.py:242-251`）。

### 4.4 分類列表

兩邊的 `CATEGORIES` 完全相同，共 12 個固定分類（`U/sites/missav.py:261-274`、`F/M3U8Sites/SiteMissAV.py:199-212`）：

| 名稱 | URL |
|---|---|
| 今日熱門 | `https://missav.ai/dm298/today-hot` |
| 本週熱門 | `https://missav.ai/dm170/weekly-hot` |
| 本月熱門 | `https://missav.ai/dm270/monthly-hot` |
| 中文字幕 | `https://missav.ai/dm278/chinese-subtitle` |
| 最近更新 | `https://missav.ai/dm539/new` |
| 新作上市 | `https://missav.ai/dm634/release` |
| 無碼流出 | `https://missav.ai/dm817/uncensored-leak` |
| SIRO | `https://missav.ai/dm36/siro` |
| FC2 | `https://missav.ai/dm541/fc2` |
| 麻豆傳媒 | `https://missav.ai/dm63/madou` |
| 東京熱 | `https://missav.ai/dm42/tokyohot` |
| 一本道 | `https://missav.ai/dm4854130/1pondo` |

- 語言前綴插在 `/dmNNN/` 之後：`.../dm296/en/today-hot`（`U/sites/missav.py:286-300`、`F/M3U8Sites/SiteMissAV.py:224-238`）。
- 空字串代表 MissAV 預設的繁體中文介面（同上註解）。
- UAV 另有更豐富的分類樹：feeds、providers、genres、makers、roles（`U/apps/watch_categories.py:66-180`）；角色是本地標題關鍵字比對，不是站方標籤（`U/apps/missav_roles.py:1-35`）。
- `dmNNN` 是站方的節點編號，屬於硬編碼常數，站方改編號就會失效。

### 4.5 Cloudflare

- 首選 `curl_cffi` 的 Chrome TLS 指紋；沒有套件時用 `cloudscraper`（`U/sites/missav.py:192-201`）。
- 若使用者在設定裡存了 `cf_clearance`＋UA，會先用這組試（`U/sites/base.py:206-214`、`U/core/config.py:807-837`）。
- Challenge 判定：`cf-mitigated` header 含 `challenge`，或 body 前 3000 bytes 有 `just a moment`／`cf-browser-verification`／`cf_chl_`（`U/sites/base.py:167-175`）。註解明言 `challenge-platform` 在**成功**的 MissAV 頁面也會出現，不能當標記。
- 被擋時：`MirrorsBlockedError("所有鏡像都被 Cloudflare 阻擋...")`（`U/sites/missav.py:209-211`）。
- CDN 被擋：`_CDN_BLOCKED_MSG`（`U/sites/base.py:550,863-874`）。

### 4.6 重試

頁面層：

- 每 host 1 次 transport retry（`U/sites/base.py:219-231`）。
- 429 依 `RATE_LIMIT_WAITS` 等待（UAV 只有 supjav 設定 `(10, 20)` 秒，`U/core/config.py:25-27`）。
- 鏡像輪替本身即是跨 host 重試（4.1）。

分段層（MissAV 專屬參數，`U/sites/missav.py:104-111`）：

- `segment_worker_cap = 4`：每部影片最多 4 個並行 segment。
- `segment_retry_rounds = 10`、`segment_retry_base_delay = 1.5`、`segment_retry_max_delay = 8.0`：每輪之間等 `min(1.5*n, 8)` 秒（n 為剛結束的輪次，`U/sites/base.py:1344-1351`）。
- `_segment_request_gate = BoundedSemaphore(8)`：所有 MissAV 實例共用，全域最多 8 個 segment 請求（`U/sites/missav.py:109,182-190`）。
- `respect_segment_denials = True`：HTTP 403 的 segment 會被記下；累積 3 個被拒索引後不再送出新的排隊請求，已開始的 worker 可以完成，已驗證的 segment 保留（`U/sites/missav.py:182-190`、`U/sites/base.py:1317-1343`）。
- Retry-After 冷卻：429／503 若帶合法 `Retry-After`（秒數或 HTTP-date），對**同一個 CDN origin** 設冷卻截止時間；其他 origin 不受影響（`U/sites/missav.py:113-145`；測試 `U/tests/test_missav_retry_after.py:14-52`）。
- 未完成的 segment 會以 `DownloadIncompleteError` 結束，訊息含固定類別的原因統計（`U/sites/base.py:1467-1481`），可續傳。
- FetchJAV 只有 4 workers／8 併發／10 輪，沒有 denial 與 Retry-After 邏輯（`F/M3U8Sites/SiteMissAV.py:46-54,127-129`、`F/M3U8Sites/M3U8Crawler.py:936-979`）。

### 4.7 HLS 金鑰

UAV（`U/sites/base.py:903-961`）比 FetchJAV 完整：

- 逐 segment 記錄 `EXT-X-KEY`，一個 key 只作用到下一次宣告（`:906-912`）。
- 只支援 `AES-128`、`identity` keyformat（`:916-919`）。
- IV 必須是 `0x` 加 1–32 個 hex（`:921-923`）。
- key URI 相對 playlist 解析，同一 URI 只抓一次；金鑰長度必須是 16 bytes（`:920-936`）。
- 沒有顯式 IV 時，IV = segment 的 media sequence（`#EXT-X-MEDIA-SEQUENCE` + index）作為 16-byte big-endian（`:903-905,955-961`）。
- 每個 segment 產生新的 cipher（執行緒安全，`:945-961`）。

FetchJAV 只取第一個 key 套用到全部 segment（`F/M3U8Sites/M3U8Crawler.py:691-709,726-737`）。

解密後的處理：檢查 TS sync byte `0x47`（`U/sites/base.py:324-325,1203-1204`），必要時移除 CBC padding（`:1205-1211`）。

### 4.8 分段限流

- 每片 worker 上限 4（`U/sites/missav.py:104`、`F/M3U8Sites/SiteMissAV.py:50`）。
- 全域 semaphore 8（`U/sites/missav.py:109`、`F/M3U8Sites/SiteMissAV.py:54`）。
- 全域速度限制是 token bucket，跨所有下載共用（`U/sites/base.py:275-321`）。
- UAV 另有每 origin 的 Retry-After 冷卻（見 4.6）。

### 4.9 續傳與快取

- 分段檔以 playlist index 命名 `000000.mp4`，不用 URL basename，避免同名 fragment 互撞（`U/sites/base.py:963-969`）。
- 已存在且前 188 bytes 是有效 TS 的分段直接跳過（`:339-349`、`:1361-1368`）。
- UAV 用 playlist 指紋綁定快取目錄（`:943,1427-1429`），並有輸出 lease／清理規則（`:1390-1419`）。
- FetchJAV 的續傳較簡單：存在且非空就跳過（`F/M3U8Sites/M3U8Crawler.py:888-897,981-994`）。

---

## 5. 錯誤處理與邊界

### 5.1 URL 無效

`validate_url` 回傳 `None`，建構子提早返回，`is_url_vaildate()` 為 false（`U/sites/base.py:752-755,795`）。站點註冊以 `siteList` 依序比對（`U/sites/__init__.py:46-50`、`F/M3U8Sites/__init__.py:50-53`）。

### 5.2 被 Cloudflare 阻擋

- 頁面全部鏡像被擋 → `MirrorsBlockedError`（`U/sites/missav.py:209-211`、`F/M3U8Sites/SiteMissAV.py:148-150`）。
- m3u8／CDN 被擋 → `MirrorsBlockedError(_CDN_BLOCKED_MSG)`（`U/sites/base.py:550,859-874`）。
- 列表頁被擋 → `MirrorsBlockedError(url)`（`U/sites/missav.py:455-456`、`F/M3U8Sites/SiteMissAV.py:247-251`）。

### 5.3 頁面改版或缺少欄位

- 頁面驗證要求 `og:title` 且（`m3u8` 或 packer 簽名）（`U/sites/missav.py:206-207`）。不符 → 「頁面解析失敗（版面改版或影片不存在）」例外（`:209-212`）。
- 找不到 m3u8 → `Exception("Could not find m3u8 URL for ...")`（`U/sites/missav.py:251`）。
- m3u8 HTTP 非 200 或內容沒有 `#EXTM3U` → 例外；若是 CF 跡象則改丟 `MirrorsBlockedError`（`U/sites/base.py:859-880`）。
- m3u8 沒有任何有效片段 → 例外（`U/sites/base.py:939-940`）。
- 列表頁沒有可辨識卡片、也不是空頁或動態頁 → `RuntimeError`（`U/sites/missav.py:457-458`）。FetchJAV 則回傳 `[]`（`F/M3U8Sites/SiteMissAV.py:248-251`）。
- 404 的 grid 頁不算有效列表（測試 `U/tests/test_missav_parsing.py:91-108`、`F/tests/test_missav_parsing.py:82-97`）。
- 502 錯誤頁會被 `_validate` 判為 false，繼續試下一個鏡像；成功鏡像的連結會用該 host 重寫（`U/tests/test_missav_parsing.py:271-300`）。
- `og:title` 正則失敗時退回 BeautifulSoup；再失敗就是空字串，最後在檔名階段退回 slug（`U/sites/missav.py:217-224`、`U/sites/base.py:777-779`）。
- `og:image` 缺失不會致命：`_imageUrl` 為 `None`，不抓封面（`U/sites/base.py:837-839,1375-1388`）。

### 5.4 邊界與防護

- URL 長度上限 2048（`U/sites/missav.py:171`）。
- packer 參數防護：`a` 必須在 2..len(digits)，`c` 不可超過 200000（`U/sites/missav.py:29-33`；測試 `U/tests/test_missav_parsing.py:56-67,81-82`）。
- 列表連結拒絕空白／控制字元與 `#`／`?` 開頭；`urljoin` 前先檢查，避免 urlsplit 靜默吃掉 tab/LF（`U/sites/missav.py:357-364`；測試 `:244-257`）。
- 卡片會跳過 `template` 內與 `x-show` 含 `recommendItems.length` 的節點，避免把客戶端模板當成影片（`U/sites/missav.py:349-353`）。
- 重複 URL 去重（`:368-370`）。
- 分段失敗只記錄固定的程式分類（`HTTP N`、`empty response`、`invalid media` 等），不把例外字串寫進訊息（`U/sites/base.py:1132-1143`）。
- 被拒的 segment 會保留快取供之後手動重試（`U/sites/base.py:1477-1481`）。
- 合併／發佈失敗 → `Exception("merge/publish failed")`（`U/sites/base.py:1464-1466`）。
- 標題與 URL slug 的版本後綴不一致時，`enrich_missav_title` 會修正，避免同一番號不同版本互相覆蓋（`U/sites/missav.py:59-89`）。

---

## 6. 兩份 repo 的差異與建議

### 6.1 差異

| 主題 | UAV | FetchJAV | 影響 |
|---|---|---|---|
| URL host 判定 | 固定 4 網域（`U/sites/missav.py:159-164`） | 任何 `missav*` 或含 `missav` 的 host（`F/M3U8Sites/SiteMissAV.py:86-88`） | FetchJAV 較寬鬆，可能誤收其他網域 |
| URL scheme | 只 https（`U/sites/missav.py:160`） | http/https（`F/M3U8Sites/SiteMissAV.py:83`） | 下載器最終仍需 https |
| 語言前綴 | 6 種（`U/sites/missav.py:162`） | 17 種以上（`F/M3U8Sites/SiteMissAV.py:104`） | FetchJAV 對其他語系 URL 較友善 |
| 標題版本標記 | `enrich_missav_title`（`U/sites/missav.py:59-89`） | 無 | UAV 避免檔名碰撞 |
| 列表頁解析 | 驗證 host／scheme／port、去重、跳過模板（`U/sites/missav.py:321-386`） | 只取第一個連結、跳過 `/search/`、要求最後一段含數字（`F/M3U8Sites/SiteMissAV.py:252-276`） | UAV 較安全 |
| 空頁／動態頁 | 有判定（`U/sites/missav.py:302-319,392-433`） | 無 | UAV 不會把 JS shell 當 0 筆 |
| 錯誤呈現 | `RuntimeError`／`MirrorsBlockedError`（`U/sites/missav.py:435-462`） | 非 blocked 一律 `[]`（`F/M3U8Sites/SiteMissAV.py:248-251`） | UAV 較可診斷 |
| 鏡像重試 | 單輪、429 等待、錯誤細節（`U/sites/base.py:177-272`） | 兩輪、第二輪清 cookies、403/429/503 一律視為 challenge（`F/M3U8Sites/M3U8Crawler.py:142-150,170,221-233`） | 各有取捨 |
| 分段 denial／Retry-After | 有（`U/sites/missav.py:104-145,182-190`） | 無（`F/M3U8Sites/SiteMissAV.py:46-54`） | UAV 對 CDN 限流較穩 |
| HLS key | 逐 segment（`U/sites/base.py:903-961`） | 只取第一個 key（`F/M3U8Sites/M3U8Crawler.py:691-709`） | UAV 正確處理多 key playlist |
| Detail metadata | 只有日期（`U/apps/watch.py:1170-1223`） | 完整（`F/metadata_fetcher.py:169-275`） | FetchJAV 欄位較多 |
| Packer 字元集 | base62 含大寫（`U/sites/missav.py:31-32`） | 只 base36（`F/M3U8Sites/SiteMissAV.py:26-30`） | UAV 支援 radix 62 |
| 檔名模板 | 有 `filename_template`（`U/sites/base.py:101-119`） | 只有 `full-title`／`code-only`（`F/M3U8Sites/M3U8Crawler.py:84-94`） | UAV 較有彈性 |
| 快取／續傳 | playlist 指紋＋lease（`U/sites/base.py:1427-1429`） | 以檔名存在與大小判斷（`F/M3U8Sites/M3U8Crawler.py:981-994`） | UAV 較嚴謹 |

### 6.2 建議以哪份為準

**以 UAV 為移植基準**，理由：

1. URL 驗證較嚴格且已做 ReDoS 防護（`U/sites/missav.py:159-177`、`U/tests/test_missav_parsing.py:45-53`）。
2. 列表頁解析有 host/scheme/port 檢查、去重與模板排除（`U/sites/missav.py:321-386`）。
3. 空頁與動態搜尋的區分讓「真的 0 筆」和「頁面壞掉」不會混在一起（`U/sites/missav.py:392-433`）。
4. 分段下載有 Retry-After 冷卻與 403 denial 處理（`U/sites/missav.py:104-145`）。
5. 基底類別的 HLS key 逐 segment 處理較正確（`U/sites/base.py:903-961`）。

**從 FetchJAV 補**：

- detail 頁 metadata 抽取（`F/metadata_fetcher.py:169-275`）。
- 若需要支援更多語言前綴，採用 FetchJAV 的清單（`F/M3U8Sites/SiteMissAV.py:104`）。
- 若遇到反覆的 challenge，可參考 FetchJAV 第二輪清 cookies 的做法（`F/M3U8Sites/M3U8Crawler.py:221-231`），但不要照搬「403/429/503 一律視為 CF」的分類（`F/M3U8Sites/M3U8Crawler.py:142-150`）。

---

## 7. 動態 code 或難以直接移植的地方

1. **Dean Edwards packer 解包**（`U/sites/missav.py:20-45`、`F/M3U8Sites/SiteMissAV.py:15-40`）
   - 這是小型 JS 直譯器的雛形，不是執行 JS：用正則抓 `p,a,c,k,e,d`，做 base 轉換建 lookup，再用 `\b(\w+)\b` 逐字替換。
   - 要移植的重點：Python `\w` 是 Unicode 語義；`re.sub` 的替換是全域且每次匹配獨立；`digits` 的順序（UAV base62 有大寫，FetchJAV 只有小寫）。
   - 不需要 JS runtime，但必須有完整的單元測試（`U/tests/test_missav_parsing.py:56-82`）。

2. **cloudscraper**（`U/sites/missav.py:199-200`）
   - 它會解析並執行 Cloudflare 的 JS challenge，Rust 沒有等價的直接移植。替代方案是 TLS impersonation（curl_cffi 路線）或呼叫真實瀏覽器。
   - `browser=request_headers` 是指紋設定，不是真正 headers（`U/sites/base.py:57`）。

3. **curl_cffi `impersonate='chrome'`**（`U/sites/missav.py:196-197`）
   - 這是 TLS／HTTP2 指紋模擬。Rust 端需要對應的 impersonation client（本專案 `http-hls` 研究已選 `wreq`，見 `rust/research/http-hls.md`）。

4. **BeautifulSoup CSS 選擇器**
   - 列表卡片：`div.thumbnail`、`div.group, article.video-item, div[class*="grid"] > div`（`U/sites/missav.py:343-346`）。
   - metadata：`div.text-secondary`、`a[href*="/actresses/"]`、`div.my-2 a, div.truncate a`（`F/metadata_fetcher.py:200-246`）。
   - Rust 端用 `scraper`／`select` 時要注意 CSS 選擇器語義（逗號群組、屬性包含 `*=`、後代組合）要一致。

5. **正則細節**
   - `enrich_missav_title` 有 lookahead `(?=\b|[\s_-]|$)` 與 `re.escape` 後替換 `\-`／`\_`（`U/sites/missav.py:80-81`）。
   - `<script>` 抽取用 `re.DOTALL`（`U/sites/missav.py:232`）。
   - `source\s*=\s*[\\']*` 依賴反斜線跳脫的字面內容（`:240-241`）。
   - `re.match` 與 `re.fullmatch` 的差異（`:174-176,922`）。

6. **`m3u8` 套件的模型語義**
   - `playlists`、`segments`、`keys`、`media_sequence`、`base_uri`、`stream_info.resolution/bandwidth`（`U/sites/base.py:483-525,893-961`）。
   - Rust 端用 parser 後需要自己補「key 只作用到下一個宣告」與「query-only 子 URI 的 base」行為（`U/sites/base.py:875-885,903-912`）。

7. **執行緒同步原語**
   - class-level `BoundedSemaphore`（跨實例共用）、`Lock`、`time.monotonic()` 冷卻表（`U/sites/missav.py:109-111,113-145`）。
   - Rust 端要對應成 `tokio::sync::Semaphore`（全域）、`Mutex<HashMap<Origin, Instant>>`，並保留「同 origin 才冷卻」的語義。

8. **HTTP-date 解析**
   - `Retry-After` 可能是秒數或 HTTP-date，使用 `email.utils.parsedate_to_datetime`（`U/sites/missav.py:7,128-136`）。Rust 需要 `httpdate` 或 `chrono` 的對應解析。

9. **`urlsplit` 的隱性行為**
   - 會靜默移除 tab/LF，程式因此先自行檢查控制字元（`U/sites/missav.py:357-364`）；非法 port 會丟 `ValueError`（`:326-330`）。Rust 的 `url` crate 行為不同，需保留這些防護。

10. **硬編碼的站方節點編號**
    - `CATEGORIES` 的 `dm298`、`dm170` 等（`U/sites/missav.py:261-274`）是站方路由編號，不是穩定 API；移植時應做成設定資料，不要散落在程式裡。

11. **平台相關的指紋設定**
    - `platform.system().lower()` 影響 cloudscraper 的 browser 設定（`U/sites/base.py:57`）。Rust 端跨平台時要固定成合理值（本專案 Windows 優先）。

---

## 8. 移植單元建議（對照 `rust/MAP.md`）

`rust/MAP.md:46` 把 `site-missav` 列為 Wave 2、狀態 open。建議拆成：

| 模組 | 內容 | 對應來源 |
|---|---|---|
| `missav::url` | host allowlist、影片頁判定、`dmNNN`／語言前綴處理、slug 規則 | `U/sites/missav.py:159-177`、`F/M3U8Sites/SiteMissAV.py:56-122` |
| `missav::page` | og:title／og:image 解析、m3u8 抽取 | `U/sites/missav.py:203-251` |
| `missav::js_packer` | Dean Edwards 解包＋防護 | `U/sites/missav.py:20-45` |
| `missav::title` | 版本後綴補強 | `U/sites/missav.py:48-89` |
| `missav::browse` | 分類、搜尋、分頁、列表卡片、空頁／動態頁 | `U/sites/missav.py:254-481` |
| `missav::metadata` | detail 頁欄位（可選） | `F/metadata_fetcher.py:169-275` |

要一併移植的測試：

- `U/tests/test_missav_parsing.py:26-121,140-347`
- `U/tests/test_missav_category_identification.py:5-8`
- `U/tests/test_missav_retry_after.py:14-52`
- `F/tests/test_missav_parsing.py:24-97`

---

## 9. 待線上實測驗證（本文件未能確認）

以下是程式碼依靠、但只靠 repo 無法證明現在仍有效的假設：

1. 影片頁仍會輸出 `og:title`／`og:image`，且頁面仍含 m3u8 或 packer 簽名（驗證條件見 `U/sites/missav.py:206-207`）。
2. m3u8 仍藏在 Dean Edwards packer 的 script 裡，且 `source=` 形式不變（`U/sites/missav.py:232-249`）。
3. 列表卡片仍是 `div.thumbnail` 等 Tailwind class（`U/sites/missav.py:343-346`）。
4. `dmNNN` 分類編號仍有效（`U/sites/missav.py:261-274`）。
5. 四個鏡像仍可解析、且站方 redirect 不離開 allowlist（`U/core/config.py:15-19`、`U/sites/base.py:238-244`）。
6. detail 頁的 `og:video:*` 與 `div.text-secondary` 列仍存在（`F/metadata_fetcher.py:190-246`）。

建議移植後用一個小型 fixture 測試套件（保存數個真實頁面 HTML）覆蓋上述項目，並在 CI 中跑離線解析測試。
