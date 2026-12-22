//! HanimeTV adapter。
//!
//! 對照 `upstream/FetchJAV_Public/M3U8Sites/SiteHanimeTV.py`：
//! - `validate_url`（204-224 行）：影片頁網址驗證
//! - `get_url_infos`（226-335 行）：og:title／og:image 與標題清理
//! - `_extract_video_manifest`（125-151 行）＋ `hanimetv_extractor.mjs`：播放來源握手
//!
//! 已移植：
//! - URL 驗證：https、`hanime.tv` 或其子網域、`/videos/hentai/<slug>`；
//!   query 與 fragment 依原版忽略。
//! - 影片頁 metadata：og:title（含原版的三段清理）與 og:image。
//! - 靜態來源抽取：頁面內嵌的 m3u8／mp4 網址，附上原版的 Referer 與 Origin。
//! - 無法靜態解出來源時回 [`PlaybackSource::Embed`]，由 `resolve_sources` 明確回報原因。
//! - 列表頁（`HanimeTVBrowser.fetch_page`，516-618 行）：網址白名單、
//!   搜尋／標籤／品牌篩選、五種排序、24 筆分頁與卡片欄位。
//!
//! 列表頁的目錄在原版來自 `search_hvs` API（`_load_catalog`）；[`SiteAdapter::parse_listing`]
//! 不連網，改從 HTML 內嵌的 JSON 讀取（整段 JSON、`window.__INITIAL_STATE__ = {...}`
//! 之類的賦值，或 Nuxt 3 的 `__NUXT_DATA__` devalue 格式），之後的篩選、排序與分頁
//! 照原版。
//!
//! 未移植（與 Python 原版的差異）：
//! - 握手：原版執行站方 vendor JavaScript 產生 `x-signature`，再以 AES-256-GCM
//!   加解密 payload。本 adapter 不執行遠端 JavaScript，允許的依賴也沒有 AES-GCM，
//!   因此無法完成握手、拿不到真正的 m3u8。
//! - 目錄 API（`search_hvs`）的線上抓取與快取：影片頁的目錄後援與正規 slug 解析
//!   仍未移植；列表頁改由嵌入頁面的 JSON 取得目錄。
//! - 解析度偏好：`SiteAdapter` 介面沒有這個參數。
//! - 片長：原版另外抓 m3u8 統計 `#EXTINF`，屬於下載層。
//!
//! 原版 `validate_url` 也接受 http；這裡依站點實際情形只收 https，
//! 並把 host 收緊成 `hanime.tv` 與其子網域（原版是「host 含 hanime.tv」）。

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::Regex;
use html_escape::decode_html_entities;
use javdl_core::identity::Site;
use javdl_http::HttpClient;
use percent_encoding::percent_decode_str;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;
use url::Url;

use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, SiteFuture, VideoPage};

pub struct HanimeTv;

const HANIME_TV_ROOT: &str = "https://hanime.tv";

/// `PlaybackSource::Embed` 的伺服器名稱。
const EMBED_SERVER: &str = "hanime.tv";

// ── URL 驗證 ────────────────────────────────────────────────────

/// 是否為合法的 slug 字元：對照原版 `[a-zA-Z0-9\-_]+`。
fn is_slug_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

/// 對照 `validate_url`：回傳影片 slug，或 `None`。
///
/// 只接受 https、無帳密、無自訂埠、host 是 `hanime.tv` 或其子網域，
/// 且路徑恰好是 `/videos/hentai/<slug>`（可帶尾斜線）。
pub fn video_slug(url: &Url) -> Option<String> {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "hanime.tv" && !host.ends_with(".hanime.tv") {
        return None;
    }
    let rest = url.path().strip_prefix("/videos/hentai/")?;
    let slug = rest.strip_suffix('/').unwrap_or(rest);
    if slug.is_empty() || !slug.bytes().all(is_slug_byte) {
        return None;
    }
    Some(slug.to_owned())
}

// ── 影片頁 metadata ────────────────────────────────────────────

static OG_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(r#"meta[property="og:title"]"#).expect("固定 selector"));
static OG_IMAGE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(r#"meta[property="og:image"]"#).expect("固定 selector"));

static TITLE_SITE_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*-\s*hanime\.tv\s*$").expect("固定 regex"));
static TITLE_WATCH_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Watch\s+").expect("固定 regex"));
static TITLE_HENTAI_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+Hentai Video in.*$").expect("固定 regex"));

/// 對照 `get_url_infos` 的三段標題清理（順序與原版相同）。
fn clean_title(raw: &str) -> String {
    let title = raw.trim();
    let title = TITLE_SITE_SUFFIX.replace(title, "");
    let title = TITLE_WATCH_PREFIX.replace(&title, "");
    let title = TITLE_HENTAI_SUFFIX.replace(&title, "");
    title.trim().to_owned()
}

/// og:title 清理後當標題；抽不到時退回 slug（原版依序退回目錄名稱、slug）。
fn extract_title(document: &Html, slug: &str) -> String {
    let raw = document
        .select(&OG_TITLE)
        .next()
        .and_then(|meta| meta.value().attr("content"))
        .unwrap_or("");
    let title = clean_title(raw);
    if title.is_empty() {
        slug.to_owned()
    } else {
        title
    }
}

/// og:image；相對網址以影片頁為基準，只留下 http(s)。
fn extract_cover(document: &Html, page: &Url) -> Option<Url> {
    let raw = document
        .select(&OG_IMAGE)
        .next()
        .and_then(|meta| meta.value().attr("content"))?
        .trim();
    if raw.is_empty() {
        return None;
    }
    let cover = page.join(raw).ok()?;
    matches!(cover.scheme(), "http" | "https").then_some(cover)
}

// ── 靜態來源抽取 ──────────────────────────────────────────────

static M3U8_IN_MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)https?://[^\s'"<>\\]+\.m3u8(?:\?[^\s'"<>\\]*)?"#).expect("固定 regex")
});
static MP4_IN_MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)https?://[^\s'"<>\\]+?\.mp4(?:\?[^\s'"<>\\]*)?"#).expect("固定 regex")
});

/// 原版 `_extra_headers`：m3u8 與分段請求都要帶的 Referer／Origin。
fn source_headers(slug: &str) -> Vec<(String, String)> {
    vec![
        (
            "Referer".to_owned(),
            format!("{HANIME_TV_ROOT}/videos/hentai/{slug}"),
        ),
        ("Origin".to_owned(), HANIME_TV_ROOT.to_owned()),
    ]
}

/// 去掉網址尾端常見的 JS／JSON 標點。
fn trim_url_end(raw: &str) -> &str {
    raw.trim_end_matches([',', ';', ')', ']', '}', '.'])
}

fn push_matches(
    markup: &str,
    regex: &Regex,
    hls: bool,
    headers: &[(String, String)],
    seen: &mut HashSet<String>,
    sources: &mut Vec<PlaybackSource>,
) {
    for found in regex.find_iter(markup).flatten() {
        let raw = trim_url_end(found.as_str());
        let Ok(url) = Url::parse(raw) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            continue;
        }
        if !seen.insert(url.to_string()) {
            continue;
        }
        if hls {
            sources.push(PlaybackSource::Hls {
                url,
                headers: headers.to_vec(),
            });
        } else {
            sources.push(PlaybackSource::DirectMp4 {
                url,
                headers: headers.to_vec(),
            });
        }
    }
}

/// 從頁面 markup 抽出可靜態辨識的播放來源，HLS 優先於 MP4。
///
/// 原版只用握手結果，這裡是盡力而為：先解 HTML entity 與 JSON 的 `\/`，
/// 再找絕對的 m3u8／mp4 網址。
fn static_sources(html: &str, slug: &str) -> Vec<PlaybackSource> {
    let markup = decode_html_entities(html).replace("\\/", "/");
    let headers = source_headers(slug);
    let mut seen = HashSet::new();
    let mut sources = Vec::new();
    push_matches(
        &markup,
        &M3U8_IN_MARKUP,
        true,
        &headers,
        &mut seen,
        &mut sources,
    );
    push_matches(
        &markup,
        &MP4_IN_MARKUP,
        false,
        &headers,
        &mut seen,
        &mut sources,
    );
    sources
}

/// 兩個已解析來源是否指向同一個網址。
fn same_location(left: &PlaybackSource, right: &PlaybackSource) -> bool {
    match (left, right) {
        (
            PlaybackSource::Hls { url: a, .. } | PlaybackSource::DirectMp4 { url: a, .. },
            PlaybackSource::Hls { url: b, .. } | PlaybackSource::DirectMp4 { url: b, .. },
        ) => a == b,
        _ => false,
    }
}

// ── 列表頁（catalog） ─────────────────────────────────────────

static SCRIPT: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("script").expect("固定 selector"));

/// 列表頁網址白名單。
///
/// 對照 `HanimeTVBrowser`：`FEEDS`（`/browse/*`）、`TAGS`（`/browse/tags/*`）、
/// `BRANDS`（`/browse/brands/*`）與 `search_url`（`/search?q=`）；首頁與
/// `/browse` 也接受，`fetch_page` 對它們同樣回傳預設排序的目錄。
///
/// 與 [`video_slug`] 一致：只收 https、無帳密、無自訂埠、host 是
/// `hanime.tv` 或其子網域（原版沒有檢查 scheme／port）。
pub fn is_listing_url(url: &Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if host != "hanime.tv" && !host.ends_with(".hanime.tv") {
        return false;
    }
    let path = url.path().trim_end_matches('/');
    path.is_empty() || path == "/browse" || path.starts_with("/browse/") || path == "/search"
}

/// 對照 `urlsplit` ＋ `dict(parse_qsl(...))`：同名的參數取最後一個，空值略過
/// （`parse_qsl` 預設 `keep_blank_values=False`）。
fn query_pairs(url: &Url) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (key, value) in url.query_pairs() {
        if value.is_empty() {
            continue;
        }
        let key = key.into_owned();
        let value = value.into_owned();
        match pairs
            .iter_mut()
            .find(|(existing, _)| existing.as_str() == key)
        {
            Some(pair) => pair.1 = value,
            None => pairs.push((key, value)),
        }
    }
    pairs
}

fn query_value<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// 目錄項目的字串欄位；缺欄位、null 或型別不對都當空字串（對照 `or ''`）。
fn field_str<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 目錄項目的整數欄位；缺欄位或 null 當 0（對照 `or 0`）。
fn field_i64(item: &Value, key: &str) -> i64 {
    match item.get(key) {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_u64().and_then(|value| i64::try_from(value).ok()))
            .or_else(|| number.as_f64().map(|value| value as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

fn field_f64(item: &Value, key: &str) -> f64 {
    item.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// `v.get('tags') or []`；非字串元素略過。
fn item_tags(item: &Value) -> impl Iterator<Item = &str> {
    item.get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// `max(released_at_unix or 0, created_at_unix or 0)`：搜尋與分類頁的預設排序鍵。
fn latest_unix(item: &Value) -> i64 {
    field_i64(item, "released_at_unix").max(field_i64(item, "created_at_unix"))
}

fn sort_by_latest(items: &mut [&Value]) {
    items.sort_by_key(|item| Reverse(latest_unix(item)));
}

/// `likes * 10 + views / 100`（原版是 Python 的整數除以 100，會變浮點數）。
fn trending_key(item: &Value) -> f64 {
    field_f64(item, "likes") * 10.0 + field_f64(item, "views") / 100.0
}

/// 對照搜尋條件：任一欄位或標籤包含這個（已轉小寫的）詞。
fn search_matches(item: &Value, term: &str) -> bool {
    ["name", "search_titles", "brand", "slug"]
        .iter()
        .any(|key| field_str(item, key).to_lowercase().contains(term))
        || item_tags(item).any(|tag| tag.to_lowercase().contains(term))
}

/// 一個目錄項目組成的卡片；沒有 slug 的項目略過（對照 `if not slug: continue`）。
///
/// 與原版差異：
/// - 原版的片長來自本機 duration cache；這裡改用目錄項目自己的 `duration`。
/// - 原版的 `thumbnail`／`img` 只是字串，這裡解析成 [`Url`]；空字串或
///   無法解析（含非 http(s)）時是 `None`。
/// - 原版卡片有 views／author／tags／poster_url／cover_url，[`ListingItem`] 沒有。
/// - 原版卡片沒有日期，`date` 一律是 `None`。
fn listing_item(item: &Value) -> Option<ListingItem> {
    let slug = item
        .get("slug")
        .and_then(Value::as_str)
        .filter(|slug| !slug.is_empty())?;
    let video_url = Url::parse(&format!("{HANIME_TV_ROOT}/videos/hentai/{slug}")).ok()?;

    let poster = field_str(item, "poster_url");
    let cover_url = field_str(item, "cover_url");
    let thumbnail = if poster.is_empty() { cover_url } else { poster };
    let cover = if thumbnail.is_empty() {
        None
    } else {
        Url::parse(thumbnail)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
    };

    let title = item
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(slug)
        .to_owned();
    let duration = item
        .get("duration")
        .and_then(Value::as_str)
        .filter(|duration| !duration.is_empty())
        .map(str::to_owned);

    Some(ListingItem {
        url: video_url,
        title,
        cover,
        duration,
        date: None,
    })
}

/// 對照 `fetch_page` 的篩選、排序與分頁，再組成 [`ListingItem`]。
///
/// 目錄為空時回傳空清單（原版 `_load_catalog()` 取不到東西時也是 `[]`）。
/// 非法的 `page` 值在原版會丟 `ValueError`，這裡視為第 1 頁。
fn browse_catalog(catalog: &[Value], url: &Url) -> Vec<ListingItem> {
    if catalog.is_empty() {
        return Vec::new();
    }
    const PAGE_SIZE: usize = 24;

    let path = url.path().trim_end_matches('/');
    let query = query_pairs(url);
    let page = query_value(&query, "page")
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|page| *page > 0)
        .unwrap_or(1);

    let mut filtered: Vec<&Value> = catalog.iter().collect();
    let is_search = query_value(&query, "q").is_some() || path == "/search";
    let is_tag = path.contains("/browse/tags/");
    let is_brand = path.contains("/browse/brands/");

    if is_search {
        let search = query_value(&query, "q").unwrap_or("").trim().to_lowercase();
        if !search.is_empty() {
            let terms: Vec<&str> = search.split_whitespace().collect();
            filtered.retain(|item| terms.iter().all(|term| search_matches(item, term)));
        }
        // 搜尋預設排序：最新發佈／建立的最前面。
        sort_by_latest(&mut filtered);
    } else if is_tag {
        let tag = path
            .rsplit_once("/browse/tags/")
            .map(|(_, tag)| percent_decode_str(tag).decode_utf8_lossy().to_lowercase())
            .unwrap_or_default();
        filtered.retain(|item| item_tags(item).any(|t| t.to_lowercase().contains(&tag)));
        sort_by_latest(&mut filtered);
    } else if is_brand {
        let brand = path
            .rsplit_once("/browse/brands/")
            .map(|(_, brand)| percent_decode_str(brand).decode_utf8_lossy().to_lowercase())
            .unwrap_or_default();
        filtered.retain(|item| field_str(item, "brand").to_lowercase() == brand);
        sort_by_latest(&mut filtered);
    }

    let order = query_value(&query, "order").unwrap_or("");
    if path == "/browse/trending" || order == "trending" {
        filtered.sort_by(|a, b| trending_key(b).total_cmp(&trending_key(a)));
    } else if path == "/browse/recent" || order == "recent" || order == "created_at_desc" {
        filtered.sort_by_key(|item| Reverse(field_i64(item, "created_at_unix")));
    } else if path == "/browse/views" || order == "views_desc" {
        filtered.sort_by_key(|item| Reverse(field_i64(item, "views")));
    } else if path == "/browse/likes" || order == "likes_desc" {
        filtered.sort_by_key(|item| Reverse(field_i64(item, "likes")));
    } else if path == "/browse/newest" || order == "released_at_desc" {
        filtered.sort_by_key(|item| Reverse(field_i64(item, "released_at_unix")));
    } else if !(is_search || is_tag || is_brand) {
        sort_by_latest(&mut filtered);
    }

    // Python 是大整數；這裡用飽和運算避免超大的 page 溢位 panic。
    let start = page.saturating_sub(1).saturating_mul(PAGE_SIZE);
    filtered
        .into_iter()
        .skip(start)
        .take(PAGE_SIZE)
        .filter_map(listing_item)
        .collect()
}

// ── 嵌入頁面的目錄 JSON ────────────────────────────────────────

/// 從 `<script>` 裡的 JSON 找目錄。
///
/// 支援三種形狀：
/// - 整段就是 JSON（例如 `<script type="application/json">`）；
/// - `window.__INITIAL_STATE__ = {...};` 之類的賦值（只讀第一個 JSON 值）；
/// - Nuxt 3 的 `__NUXT_DATA__`（devalue 扁平陣列，見 [`devalue_resolve`]）。
fn catalog_from_html(html: &str) -> Vec<Value> {
    let document = Html::parse_document(html);
    for script in document.select(&SCRIPT) {
        for payload in script_payloads(&script) {
            if let Some(items) = catalog_array(&payload) {
                return items;
            }
        }
    }
    Vec::new()
}

fn script_payloads(script: &ElementRef<'_>) -> Vec<Value> {
    let text: String = script.text().collect();
    let text = text.trim();
    let mut payloads = Vec::new();
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        payloads.push(value);
    } else if let Some((_, rest)) = text.split_once('=')
        && let Some(value) = first_json(rest)
    {
        payloads.push(value);
    }
    // `__NUXT_DATA__` 的值是 devalue 格式：先展開再交給 catalog_array。
    if script.value().attr("id") == Some("__NUXT_DATA__")
        && let Some(values) = payloads.first().and_then(Value::as_array)
        && let Some(resolved) = devalue_resolve(values, 0)
    {
        payloads.push(resolved);
    }
    payloads
}

/// 等同 Python 的 `JSONDecoder().raw_decode`：只讀字串開頭的第一個 JSON 值。
fn first_json(text: &str) -> Option<Value> {
    let mut values = serde_json::Deserializer::from_str(text.trim_start()).into_iter::<Value>();
    values.next()?.ok()
}

/// 展開 Nuxt 3 `__NUXT_DATA__` 的 devalue 格式。
///
/// 整個 payload 是一個扁平陣列；容器裡的數字是索引，指向陣列中的其他值，
/// 字串、布林、null 則是直接寫在容器裡的字面值。
fn devalue_resolve(values: &[Value], root: usize) -> Option<Value> {
    fn hydrate(values: &[Value], index: usize, depth: usize) -> Option<Value> {
        if depth > 64 {
            return None;
        }
        let resolve = |value: &Value| match value {
            Value::Number(number) => {
                hydrate(values, usize::try_from(number.as_u64()?).ok()?, depth + 1)
            }
            other => Some(other.clone()),
        };
        match values.get(index)? {
            Value::Array(items) => items
                .iter()
                .map(resolve)
                .collect::<Option<Vec<_>>>()
                .map(Value::Array),
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| Some((key.clone(), resolve(value)?)))
                .collect::<Option<serde_json::Map<_, _>>>()
                .map(Value::Object),
            other => Some(other.clone()),
        }
    }
    hydrate(values, root, 0)
}

/// 在 JSON 裡找影片目錄：含字串 `slug` 的元素最多的陣列。
///
/// 原版的目錄是 `search_hvs` 回傳的 `{"data": [...]}`；這裡不綁定特定外層鍵，
/// 讓嵌入頁面的各種包裝（`data`、`videos`、Nuxt state…）都能找到。
fn catalog_array(value: &Value) -> Option<Vec<Value>> {
    fn visit(value: &Value, best: &mut (usize, Vec<Value>)) {
        match value {
            Value::Array(items) => {
                let with_slug = items
                    .iter()
                    .filter(|item| item.get("slug").and_then(Value::as_str).is_some())
                    .count();
                if with_slug > best.0 {
                    *best = (with_slug, items.clone());
                }
                for item in items {
                    visit(item, best);
                }
            }
            Value::Object(map) => {
                for item in map.values() {
                    visit(item, best);
                }
            }
            _ => {}
        }
    }
    let mut best = (0, Vec::new());
    visit(value, &mut best);
    (best.0 > 0).then_some(best.1)
}

// ── Adapter ───────────────────────────────────────────────────

impl SiteAdapter for HanimeTv {
    fn site(&self) -> Site {
        Site::HanimeTv
    }

    fn matches(&self, url: &Url) -> bool {
        video_slug(url).is_some()
    }

    fn matches_listing(&self, url: &Url) -> bool {
        is_listing_url(url)
    }

    fn parse_listing(&self, url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
        if !is_listing_url(url) {
            return Err(SiteError::UnsupportedUrl);
        }
        let catalog = catalog_from_html(html);
        Ok(browse_catalog(&catalog, url))
    }

    /// 對照 `HanimeTVBrowser.page_url`：第 1 頁原樣回傳；否則移除既有的 `page`、
    /// 略過空值參數，附加在最後並丟掉 fragment。
    fn page_url(&self, base: &Url, page: u32) -> Url {
        if page <= 1 {
            return base.clone();
        }
        let mut result = base.clone();
        let mut pairs: Vec<(String, String)> = base
            .query_pairs()
            .filter(|(key, value)| key.as_ref() != "page" && !value.is_empty())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        pairs.push(("page".to_owned(), page.to_string()));
        {
            let mut serializer = result.query_pairs_mut();
            serializer.clear();
            for (key, value) in &pairs {
                serializer.append_pair(key, value);
            }
        }
        result.set_fragment(None);
        result
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        let slug = video_slug(url).ok_or(SiteError::UnsupportedUrl)?;
        let document = Html::parse_document(html);
        let sources = static_sources(html, &slug);
        let sources = if sources.is_empty() {
            // 交給 resolve_sources 說明握手限制，保留 slug 給未來實作。
            vec![PlaybackSource::Embed {
                server: EMBED_SERVER.to_owned(),
                token: slug.clone(),
            }]
        } else {
            sources
        };
        Ok(VideoPage {
            url: url.clone(),
            title: extract_title(&document, &slug),
            cover: extract_cover(&document, url),
            // HanimeTV 不是 JAV 站，原版也沒有番號；留空讓上層用標題命名。
            code: String::new(),
            sources,
        })
    }

    fn resolve_sources<'a>(
        &'a self,
        _client: &'a HttpClient,
        page: &'a VideoPage,
        html: &'a str,
    ) -> SiteFuture<'a, Result<Vec<PlaybackSource>, SiteError>> {
        Box::pin(async move {
            let mut resolved: Vec<PlaybackSource> = page
                .sources
                .iter()
                .filter(|source| !matches!(source, PlaybackSource::Embed { .. }))
                .cloned()
                .collect();
            let mut tokens = Vec::new();
            for source in &page.sources {
                let PlaybackSource::Embed { token, .. } = source else {
                    continue;
                };
                tokens.push(token.clone());
                for candidate in static_sources(html, token) {
                    if !resolved
                        .iter()
                        .any(|existing| same_location(existing, &candidate))
                    {
                        resolved.push(candidate);
                    }
                }
            }
            if resolved.is_empty() && !tokens.is_empty() {
                return Err(SiteError::Parse(format!(
                    "HanimeTV 播放來源需要站方 vendor JavaScript 產生 x-signature，並以 AES-256-GCM 完成握手；本 adapter 不執行遠端 JavaScript，也沒有 AES-GCM 依賴，無法解出 m3u8（slug: {}）",
                    tokens.join(", ")
                )));
            }
            Ok(resolved)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    use javdl_http::ClientOptions;

    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn video_url() -> Url {
        url("https://hanime.tv/videos/hentai/momone-1")
    }

    /// 測試用的最小 executor：本 adapter 的 future 不等待 I/O。
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("測試中的 future 不應該等待 I/O"),
        }
    }

    #[test]
    fn matches_video_urls() {
        for accepted in [
            "https://hanime.tv/videos/hentai/momone-1",
            "https://www.hanime.tv/videos/hentai/the-pianist-1",
            "https://hanime.tv/videos/hentai/shikkaku_ishi-1/",
            "https://hanime.tv/videos/hentai/momone-1?utm=x#t=1",
            "https://cdn.hanime.tv/videos/hentai/MOMONE-1",
        ] {
            assert!(HanimeTv.matches(&url(accepted)), "應接受 {accepted}");
        }

        for rejected in [
            // 這裡只收 https（原版 validate_url 也收 http）。
            "http://hanime.tv/videos/hentai/momone-1",
            "https://hanime.tv/browse",
            "https://hanime.tv/browse/trending",
            "https://hanime.tv/search?q=test",
            "https://hanime.tv/videos/hentai/",
            "https://hanime.tv/videos/hentai/momone-1/extra",
            "https://hanime.tv/videos/hentai/mo.mone-1",
            "https://hanime.tv/videos/hentai/momone-1%2Fextra",
            // 原版用「host 含 hanime.tv」，這裡收緊成真正的網域。
            "https://hanime.tv.evil.com/videos/hentai/momone-1",
            "https://evilhanime.tv/videos/hentai/momone-1",
            "https://user:pass@hanime.tv/videos/hentai/momone-1",
            "https://hanime.tv:8443/videos/hentai/momone-1",
            "https://missav.ai/videos/hentai/momone-1",
            "https://hanime1.me/watch?v=12345",
        ] {
            assert!(!HanimeTv.matches(&url(rejected)), "應拒絕 {rejected}");
        }

        assert_eq!(HanimeTv.site(), Site::HanimeTv);
    }

    const PAGE: &str = r#"<html><head>
<meta property="og:title" content="Watch Momone 1 Hentai Video in HD - hanime.tv" />
<meta property="og:image" content="https://cdn.example/cover.jpg" />
</head><body></body></html>"#;

    const NO_SOURCE_PAGE: &str = r#"<html><head>
<meta property="og:title" content="Momone 1" />
</head><body><div id="app"></div></body></html>"#;

    #[test]
    fn parses_video_metadata() {
        let parsed = HanimeTv.parse_video_page(&video_url(), PAGE).unwrap();
        assert_eq!(parsed.title, "Momone 1");
        assert_eq!(parsed.cover, Some(url("https://cdn.example/cover.jpg")));
        assert_eq!(parsed.code, "");
        assert_eq!(parsed.url, video_url());
        // 沒有靜態來源時保留 Embed 入口。
        assert_eq!(
            parsed.sources,
            vec![PlaybackSource::Embed {
                server: "hanime.tv".to_owned(),
                token: "momone-1".to_owned(),
            }]
        );
    }

    #[test]
    fn falls_back_to_slug_title() {
        let html =
            r#"<html><head><meta property="og:title" content=" - hanime.tv" /></head></html>"#;
        assert_eq!(
            HanimeTv.parse_video_page(&video_url(), html).unwrap().title,
            "momone-1"
        );
        assert_eq!(
            HanimeTv
                .parse_video_page(&video_url(), "<html></html>")
                .unwrap()
                .title,
            "momone-1"
        );
    }

    #[test]
    fn cleans_titles_like_the_original() {
        assert_eq!(
            clean_title("Watch Momone 1 Hentai Video in HD - hanime.tv"),
            "Momone 1"
        );
        assert_eq!(clean_title("  Momone 1  "), "Momone 1");
        assert_eq!(clean_title("Watch Foo"), "Foo");
        // 順序：先去掉站名尾綴，再去 Watch 前綴，最後去 Hentai Video 尾綴。
        assert_eq!(clean_title("Watch Foo Hentai Video in 1080p"), "Foo");
    }

    #[test]
    fn resolves_relative_cover_against_page() {
        let html = r#"<meta property="og:title" content="x" />
<meta property="og:image" content="/media/cover.jpg" />"#;
        assert_eq!(
            HanimeTv.parse_video_page(&video_url(), html).unwrap().cover,
            Some(url("https://hanime.tv/media/cover.jpg"))
        );
        // 非 http(s) 的 og:image 一律丟棄。
        let data = r#"<meta property="og:image" content="data:image/png;base64,AAAA" />"#;
        assert_eq!(
            HanimeTv.parse_video_page(&video_url(), data).unwrap().cover,
            None
        );
    }

    #[test]
    fn rejects_unsupported_urls() {
        assert_eq!(
            HanimeTv.parse_video_page(&url("https://hanime.tv/browse"), PAGE),
            Err(SiteError::UnsupportedUrl)
        );
        assert_eq!(
            HanimeTv.parse_video_page(&url("http://hanime.tv/videos/hentai/momone-1"), PAGE),
            Err(SiteError::UnsupportedUrl)
        );
    }

    const HLS_PAGE: &str = r#"<html><head>
<meta property="og:title" content="Momone 1" />
</head><body>
<script>window.__DATA__ = {"sources":[{"src":"https:\/\/cdn.example\/hls\/master.m3u8?token=a&amp;b=1"}]};</script>
</body></html>"#;

    #[test]
    fn extracts_static_hls_source() {
        let parsed = HanimeTv.parse_video_page(&video_url(), HLS_PAGE).unwrap();
        assert_eq!(parsed.sources.len(), 1);
        match &parsed.sources[0] {
            PlaybackSource::Hls { url, headers } => {
                assert_eq!(
                    url.as_str(),
                    "https://cdn.example/hls/master.m3u8?token=a&b=1"
                );
                assert_eq!(
                    headers,
                    &[
                        (
                            "Referer".to_owned(),
                            "https://hanime.tv/videos/hentai/momone-1".to_owned()
                        ),
                        ("Origin".to_owned(), "https://hanime.tv".to_owned()),
                    ]
                );
            }
            other => panic!("預期 Hls，得到 {other:?}"),
        }
    }

    #[test]
    fn extracts_direct_mp4_and_prefers_hls() {
        let mp4 = r#"<video src="https://cdn.example/v/720.mp4?x=1"></video>"#;
        let parsed = HanimeTv.parse_video_page(&video_url(), mp4).unwrap();
        match &parsed.sources[0] {
            PlaybackSource::DirectMp4 { url, .. } => {
                assert_eq!(url.as_str(), "https://cdn.example/v/720.mp4?x=1");
            }
            other => panic!("預期 DirectMp4，得到 {other:?}"),
        }

        let mixed = r#"<script>var a = "https://cdn.example/v.mp4"; var b = "https://cdn.example/v.m3u8";</script>"#;
        let sources = static_sources(mixed, "momone-1");
        assert_eq!(sources.len(), 2);
        assert!(matches!(sources[0], PlaybackSource::Hls { .. }));
        assert!(matches!(sources[1], PlaybackSource::DirectMp4 { .. }));
    }

    #[test]
    fn deduplicates_static_sources() {
        let html = r#"<script>var a = "https://cdn.example/v.m3u8"; var b = "https://cdn.example/v.m3u8";</script>"#;
        assert_eq!(static_sources(html, "x").len(), 1);
    }

    #[test]
    fn resolves_embed_from_page_markup() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let page = HanimeTv
            .parse_video_page(&video_url(), NO_SOURCE_PAGE)
            .unwrap();
        let sources = block_on(HanimeTv.resolve_sources(&client, &page, HLS_PAGE)).unwrap();
        assert_eq!(sources.len(), 1);
        assert!(matches!(sources[0], PlaybackSource::Hls { .. }));
    }

    #[test]
    fn reports_unresolvable_handshake() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let page = HanimeTv
            .parse_video_page(&video_url(), NO_SOURCE_PAGE)
            .unwrap();
        let error = block_on(HanimeTv.resolve_sources(&client, &page, NO_SOURCE_PAGE)).unwrap_err();
        assert!(matches!(error, SiteError::Parse(_)), "得到 {error:?}");
        assert!(error.to_string().contains("AES-256-GCM"), "{error}");
        assert!(error.to_string().contains("momone-1"), "{error}");
    }

    #[test]
    fn keeps_already_resolved_sources() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let page = HanimeTv.parse_video_page(&video_url(), HLS_PAGE).unwrap();
        let sources = block_on(HanimeTv.resolve_sources(&client, &page, HLS_PAGE)).unwrap();
        assert_eq!(sources.len(), 1, "同一個網址不重複");
    }

    // ── 列表頁 ──────────────────────────────────────────────────

    /// 對照 `search_hvs` 目錄項目的最小形狀。
    fn catalog_item(
        slug: &str,
        name: &str,
        released: i64,
        created: i64,
        views: i64,
        likes: i64,
    ) -> Value {
        serde_json::json!({
            "slug": slug,
            "name": name,
            "poster_url": format!("https://cdn.example/{slug}.jpg"),
            "cover_url": format!("https://cdn.example/{slug}-cover.jpg"),
            "brand": "Queen Bee",
            "tags": ["uncensored", "big boobs"],
            "views": views,
            "likes": likes,
            "released_at_unix": released,
            "created_at_unix": created,
            "duration": "12:34",
        })
    }

    fn catalog_html(items: &[Value]) -> String {
        format!(
            r#"<html><head><script type="application/json">{}</script></head><body></body></html>"#,
            serde_json::json!({ "data": items, "ads": [] })
        )
    }

    fn slugs(items: &[ListingItem]) -> Vec<&str> {
        items
            .iter()
            .map(|item| item.url.path().rsplit('/').next().unwrap())
            .collect()
    }

    #[test]
    fn matches_listing_urls() {
        for accepted in [
            "https://hanime.tv/",
            "https://www.hanime.tv",
            "https://hanime.tv/browse",
            "https://hanime.tv/browse/newest",
            "https://hanime.tv/browse/trending?page=2",
            "https://hanime.tv/browse/tags/big%20boobs",
            "https://hanime.tv/browse/brands/Queen%20Bee",
            "https://hanime.tv/search?q=test",
            "https://hanime.tv/search/",
        ] {
            assert!(
                HanimeTv.matches_listing(&url(accepted)),
                "應接受 {accepted}"
            );
        }
        for rejected in [
            "http://hanime.tv/browse/newest",
            "https://hanime.tv/videos/hentai/momone-1",
            "https://example.com/browse/newest",
            "https://hanime.tv/search/video",
            "https://hanime.tv:8443/browse/newest",
            "https://user:pass@hanime.tv/browse/newest",
        ] {
            assert!(
                !HanimeTv.matches_listing(&url(rejected)),
                "應拒絕 {rejected}"
            );
        }
    }

    #[test]
    fn parses_catalog_listing() {
        let items = vec![
            catalog_item("older", "較舊", 100, 10, 5, 1),
            catalog_item("newer", "較新", 200, 20, 7, 2),
            catalog_item("middle", "中間", 150, 30, 9, 3),
        ];
        let html = catalog_html(&items);
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse/newest"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["newer", "middle", "older"]);
        assert_eq!(
            parsed[0].url.as_str(),
            "https://hanime.tv/videos/hentai/newer"
        );
        assert_eq!(parsed[0].title, "較新");
        // poster_url 優先於 cover_url。
        assert_eq!(
            parsed[0].cover.as_ref().map(Url::as_str),
            Some("https://cdn.example/newer.jpg")
        );
        assert_eq!(parsed[0].duration.as_deref(), Some("12:34"));
        assert_eq!(parsed[0].date, None, "原版列表沒有日期欄位");
    }

    #[test]
    fn listing_handles_missing_fields() {
        let catalog = serde_json::json!({
            "data": [
                { "slug": "only-slug" },
                { "name": "沒有 slug" },
                { "slug": "cover-only", "cover_url": "https://cdn.example/cover.jpg" },
                { "slug": "bad-poster", "poster_url": "not a url", "cover_url": "https://cdn.example/ok.jpg" },
                { "slug": "" },
            ]
        });
        let html = format!(r#"<script type="application/json">{catalog}</script>"#);
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["only-slug", "cover-only", "bad-poster"]);
        // 沒有 name 時用 slug。
        assert_eq!(parsed[0].title, "only-slug");
        assert_eq!(parsed[0].cover, None);
        assert_eq!(parsed[0].duration, None);
        // 沒有 poster_url 時用 cover_url。
        assert_eq!(
            parsed[1].cover.as_ref().map(Url::as_str),
            Some("https://cdn.example/cover.jpg")
        );
        // 非空但無法解析的 poster_url 不會退回 cover_url（原版也只取 poster or cover）。
        assert_eq!(parsed[2].cover, None);
    }

    #[test]
    fn listing_rejects_non_listing_urls() {
        let html = catalog_html(&[catalog_item("a", "A", 0, 0, 0, 0)]);
        assert_eq!(
            HanimeTv.parse_listing(&url("https://hanime.tv/videos/hentai/momone-1"), &html),
            Err(SiteError::UnsupportedUrl)
        );
        assert!(!HanimeTv.matches_listing(&url("https://hanime.tv/videos/hentai/momone-1")));
        assert!(HanimeTv.matches_listing(&url("https://hanime.tv/browse/tags/x")));
    }

    #[test]
    fn search_filters_and_sorts_by_latest() {
        let mut harem = catalog_item("harem-1", "Harem Story", 50, 0, 0, 0);
        harem["tags"] = serde_json::json!(["harem"]);
        let items = vec![
            catalog_item("alpha-1", "Alpha One", 100, 0, 0, 0),
            catalog_item("beta-2", "Beta Two", 300, 0, 0, 0),
            harem,
        ];
        let html = catalog_html(&items);

        // 品牌（Queen Bee）也是搜尋欄位；全部命中後依最新排序。
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/search?q=queen"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["beta-2", "alpha-1", "harem-1"]);

        // 標籤。
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/search?q=harem"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["harem-1"]);

        // 多個詞都要命中（`+` 在 query 裡代表空白）。
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/search?q=harem+story"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["harem-1"]);

        // 沒有 q 的 /search 只排序不過濾。
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/search"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["beta-2", "alpha-1", "harem-1"]);
    }

    #[test]
    fn tag_and_brand_browse_filter() {
        let mut harem = catalog_item("harem-1", "Harem", 10, 0, 0, 0);
        harem["tags"] = serde_json::json!(["Harem", "Big Boobs"]);
        let mut other = catalog_item("plain-1", "Plain", 99, 0, 0, 0);
        other["brand"] = serde_json::json!("Other Studio");
        other["tags"] = serde_json::json!(["vanilla"]);
        let html = catalog_html(&[other, harem]);

        // 標籤是子字串、大小寫不敏感；`%20` 會解碼成空白。
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse/tags/big%20boobs"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["harem-1"]);

        // 品牌是精確（大小寫不敏感）比對，命中後依最新排序。
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse/brands/queen%20bee"), &html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["harem-1"]);
        let parsed = HanimeTv
            .parse_listing(
                &url("https://hanime.tv/browse/brands/other%20studio"),
                &html,
            )
            .unwrap();
        assert_eq!(slugs(&parsed), ["plain-1"]);
    }

    #[test]
    fn paginates_twenty_four_per_page() {
        let items: Vec<Value> = (0..25)
            .map(|index| {
                catalog_item(
                    &format!("v{index:02}"),
                    &format!("V {index}"),
                    i64::from(index),
                    0,
                    0,
                    0,
                )
            })
            .collect();
        let html = catalog_html(&items);

        let first = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse/newest"), &html)
            .unwrap();
        assert_eq!(first.len(), 24);
        assert_eq!(slugs(&first)[0], "v24");

        let second = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse/newest?page=2"), &html)
            .unwrap();
        assert_eq!(slugs(&second), ["v00"]);

        // 非法 page 當第 1 頁（原版會丟 ValueError）。
        let invalid = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse/newest?page=abc"), &html)
            .unwrap();
        assert_eq!(invalid.len(), 24);
    }

    #[test]
    fn sorts_feeds_like_the_original() {
        // a：likes 2、views 1000、created 100；trending = 20 + 10 = 30。
        // b：likes 20、views 500、created 50；trending = 200 + 5 = 205。
        let a = catalog_item("a", "A", 5, 100, 1000, 2);
        let b = catalog_item("b", "B", 10, 50, 500, 20);
        let html = catalog_html(&[a, b]);

        for (page, expected) in [
            ("https://hanime.tv/browse/trending", "b"),
            ("https://hanime.tv/browse/views", "a"),
            ("https://hanime.tv/browse/likes", "b"),
            ("https://hanime.tv/browse/recent", "a"),
            ("https://hanime.tv/browse/newest", "b"),
            // order 參數覆寫路徑的排序。
            ("https://hanime.tv/browse/newest?order=views_desc", "a"),
        ] {
            let parsed = HanimeTv.parse_listing(&url(page), &html).unwrap();
            assert_eq!(slugs(&parsed)[0], expected, "{page}");
        }
    }

    #[test]
    fn reads_catalog_from_embedded_json_shapes() {
        // 賦值式 JS：只讀 `=` 後面的第一個 JSON 值。
        let html = r#"<script>window.__INITIAL_STATE__ = {"videos":[{"slug":"assigned","name":"Assigned"}]};</script>"#;
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse"), html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["assigned"]);
        assert_eq!(parsed[0].title, "Assigned");

        // Nuxt 3 的 devalue 格式：容器裡的數字是扁平陣列的索引。
        let html = concat!(
            r#"<script id="__NUXT_DATA__" type="application/json">"#,
            r#"[{"data":1},[2],{"slug":3,"name":4},"nuxt-1","Nuxt 1"]"#,
            r#"</script>"#
        );
        let parsed = HanimeTv
            .parse_listing(&url("https://hanime.tv/browse"), html)
            .unwrap();
        assert_eq!(slugs(&parsed), ["nuxt-1"]);
        assert_eq!(parsed[0].title, "Nuxt 1");
    }

    #[test]
    fn listing_without_embedded_catalog_is_empty() {
        let parsed = HanimeTv
            .parse_listing(
                &url("https://hanime.tv/browse/newest"),
                r#"<html><body><div id="app"></div></body></html>"#,
            )
            .unwrap();
        assert!(parsed.is_empty());
    }

    #[test]
    fn paginates_listing_urls() {
        let base = url("https://hanime.tv/browse/tags/big%20boobs");
        assert_eq!(HanimeTv.page_url(&base, 1), base);
        assert_eq!(
            HanimeTv.page_url(&base, 2).as_str(),
            "https://hanime.tv/browse/tags/big%20boobs?page=2"
        );

        // 舊的 page 被移除、空值參數略過（parse_qsl 預設）、fragment 丟掉。
        let existing = url("https://hanime.tv/search?q=a&page=5&empty=&order=views_desc#top");
        assert_eq!(
            HanimeTv.page_url(&existing, 3).as_str(),
            "https://hanime.tv/search?q=a&order=views_desc&page=3"
        );
    }
}
