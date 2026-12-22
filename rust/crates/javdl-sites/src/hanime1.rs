//! Hanime1 adapter。
//!
//! 對照 `upstream/UAV-Downloader/src/uav_downloader/sites/hanime1.py`（UAV 版）：
//! - `website_pattern`／`website_dirname_pattern`（404-405 行）：URL 驗證
//! - `_extract_sources`／`_select_source`（165-210 行）：MP4 來源抽取與解析度選擇
//! - `_extract_title`／`_extract_image`（217-264 行）：標題與封面
//! - `_extract_published_date`（354-368 行）：發佈日期（純函式，供 metadata 使用）
//! - `_parse_videos`（267-351 行）：列表頁卡片（`matches_listing`／`parse_listing`）
//! - `_listing_url_allowed`／`_filter_url`／`filter_url`／`page_url`
//!   （392-400、528-566、590-599 行）：列表網址白名單、篩選查詢與分頁
//!
//! Hanime1 是 progressive MP4（伺服器簽名的 URL），不是 HLS；原版的 `_m3u8url`
//! 永遠是 `None`。調查：`rust/research/sites/hanime1.md`。
//!
//! 尚未移植：
//! - `/download?v=` 後備頁：需要網路請求，且 MP4 URL 通常已直接出現在 watch 頁。
//! - `_parse_filter_catalog` 的線上篩選器目錄刷新，以及 240 個 tag 的離線快照：
//!   tag 改由呼叫端傳入 `SearchFilters::tags`。
//! - 解析度偏好：`SiteAdapter` 介面沒有這個參數，固定採原版預設（最高解析度）。

use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::Regex;
use html_escape::decode_html_entities;
use javdl_core::identity::Site;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, VideoPage};

pub struct Hanime1;

const HANIME1_ROOT: &str = "https://hanime1.me";
const HANIME1_HOME: &str = "https://hanime1.me/";
const HANIME1_SEARCH: &str = "https://hanime1.me/search";
const HOSTS: &[&str] = &["hanime1.me", "www.hanime1.me"];

/// 原版 `_extract_title` 的黑名單（casefold 後比較）。
const TITLE_BLACKLIST: &[&str] = &["hanime1", "hanime1.me", "h動漫/裏番/線上看"];

// ── URL 驗證 ────────────────────────────────────────────────────

/// 對照 `validate_url`：watch 頁回傳 `v` 的數字字串，否則 `None`。
///
/// 原版正則是 `https://(?:www\.)?hanime1\.me/watch\?v=\d+$`：錨定整個字串，
/// 因此尾斜線、多餘參數、fragment 都不接受。
pub fn video_id(url: &Url) -> Option<String> {
    if url.scheme() != "https"
        || url.fragment().is_some()
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    if !HOSTS.contains(&url.host_str().unwrap_or("")) {
        return None;
    }
    if url.path() != "/watch" {
        return None;
    }
    // 直接比對原始 query 字串，維持原版「只有一個 v=<數字>」的嚴格度。
    let digits = url.query()?.strip_prefix("v=")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(digits.to_owned())
}

// ── Selector／Regex ────────────────────────────────────────────

static SOURCE_ELEMENTS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("source[src], a[data-url], a[href]").expect("固定 selector"));
static TITLE_HEADING: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("h3.video-details-wrapper").expect("固定 selector"));
static OG_TITLE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"meta[property="og:title"][content]"#).expect("固定 selector")
});
static TWITTER_TITLE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"meta[name="twitter:title"][content]"#).expect("固定 selector")
});
static HTML_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("title").expect("固定 selector"));
static OG_IMAGE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"meta[property="og:image"][content]"#).expect("固定 selector")
});
static VIDEO_POSTER: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("video[poster]").expect("固定 selector"));
static DATE_ELEMENTS: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(".video-details-wrapper, time[datetime]").expect("固定 selector")
});

// 列表頁：一般卡片與精簡封面格（對照 `_parse_videos`）。
static LISTING_CARD: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".video-item-container").expect("固定 selector"));
static LISTING_LINK: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a.video-link[href]").expect("固定 selector"));
static LISTING_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".title").expect("固定 selector"));
static LISTING_IMAGE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("img.main-thumb, img[data-src], img[src]").expect("固定 selector")
});
static LISTING_DURATION: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".duration").expect("固定 selector"));
static LISTING_TIME: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".subtitle-time").expect("固定 selector"));
static GRID_ANCHOR: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("固定 selector"));
static GRID_CARD: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(".home-rows-videos-div.search-videos").expect("固定 selector")
});
static GRID_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".home-rows-videos-title").expect("固定 selector"));
static GRID_IMAGE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("img[src], img[data-src]").expect("固定 selector"));
static DATE_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[•·\-]\s*").expect("固定 regex"));

static HEIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?<!\d)(\d{3,4})\s*p(?!\w)").expect("固定 regex"));
static MP4_IN_MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)https://[^\s'"<>]+?\.mp4(?:\?[^\s'"<>]*)?"#).expect("固定 regex")
});
static TITLE_SUFFIX_ME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|\s+)-\s+Hanime1\.me$").expect("固定 regex"));
static TITLE_SUFFIX_H: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s+)-\s+H動漫/裏番/線上看$").expect("固定 regex"));
static DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<!\d)(20\d{2})-(\d{2})-(\d{2})(?!\d)").expect("固定 regex"));

// ── 文字工具 ────────────────────────────────────────────────────

/// 對照 `_clean_text`：實體解碼、NBSP 轉空白、壓縮空白。
fn clean_text(value: &str) -> String {
    decode_html_entities(value)
        .replace('\u{a0}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 對照 BeautifulSoup `get_text(' ', strip=True)`。
fn element_text(element: &ElementRef<'_>) -> String {
    element
        .text()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

// ── 來源抽取 ────────────────────────────────────────────────────

/// 一個候選 MP4 來源；`height` 是從文字標籤或 URL 猜出的解析度。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mp4Source {
    url: Url,
    height: Option<u32>,
}

/// 對照 `_mp4_height`：從「標籤 + URL」找 `1080p`、`720p` 之類的高度。
fn mp4_height(label: &str, url: &str) -> Option<u32> {
    let value = format!("{label} {url}");
    let captures = HEIGHT.captures(&value).ok().flatten()?;
    captures.get(1)?.as_str().parse().ok()
}

/// 對照 `_extract_sources` 內部的 `_add`：清理後只留 https 的 `.mp4`。
fn push_source(
    sources: &mut Vec<Mp4Source>,
    seen: &mut HashSet<String>,
    raw_url: &str,
    label: &str,
) {
    let cleaned = decode_html_entities(raw_url.trim()).replace("\\/", "/");
    let Ok(parsed) = Url::parse(&cleaned) else {
        return;
    };
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.path().to_ascii_lowercase().ends_with(".mp4")
        || !seen.insert(cleaned.clone())
    {
        return;
    }
    sources.push(Mp4Source {
        url: parsed,
        height: mp4_height(label, &cleaned),
    });
}

/// 對照 `_extract_sources`：元素來源優先，最後退回整頁 regex。
fn extract_sources(document: &Html, html: &str) -> Vec<Mp4Source> {
    let mut sources = Vec::new();
    let mut seen = HashSet::new();

    for element in document.select(&SOURCE_ELEMENTS) {
        let value = element.value();
        let raw_url = value
            .attr("src")
            .or_else(|| value.attr("data-url"))
            .or_else(|| value.attr("href"))
            .unwrap_or("");
        if raw_url.is_empty() {
            continue;
        }
        push_source(&mut sources, &mut seen, raw_url, &element_text(&element));
    }

    // 保守後備：內嵌 JSON／JavaScript 裡的簽名 URL。原版對序列化後的 DOM
    // 做同樣的事；這裡直接對原始 markup 做，效果相同。
    let markup = decode_html_entities(html).replace("\\/", "/");
    for found in MP4_IN_MARKUP.find_iter(&markup).flatten() {
        push_source(&mut sources, &mut seen, found.as_str(), "");
    }
    sources
}

/// 對照 `_select_source`：同高度時保留先出現的那一個（與 Python `max` 一致）。
fn select_source<'a>(sources: &'a [Mp4Source], preference: &str) -> Option<&'a Mp4Source> {
    let first = sources.first()?;
    let known: Vec<&Mp4Source> = sources
        .iter()
        .filter(|source| source.height.is_some())
        .collect();
    let preference = preference.trim().to_lowercase();

    if preference == "lowest" {
        return min_height(&known).or(Some(first));
    }
    if matches!(preference.as_str(), "1080" | "720" | "480" | "360") {
        if known.is_empty() {
            return Some(first);
        }
        let target: u32 = preference.parse().unwrap_or(u32::MAX);
        let at_or_below: Vec<&Mp4Source> = known
            .iter()
            .copied()
            .filter(|source| source.height.unwrap_or(0) <= target)
            .collect();
        if let Some(best) = max_height(&at_or_below) {
            return Some(best);
        }
        return min_height(&known);
    }
    max_height(&known).or(Some(first))
}

fn max_height<'a>(items: &[&'a Mp4Source]) -> Option<&'a Mp4Source> {
    let mut best: Option<&Mp4Source> = None;
    for item in items {
        if best.is_none_or(|current| item.height > current.height) {
            best = Some(item);
        }
    }
    best
}

fn min_height<'a>(items: &[&'a Mp4Source]) -> Option<&'a Mp4Source> {
    let mut best: Option<&Mp4Source> = None;
    for item in items {
        if best.is_none_or(|current| item.height < current.height) {
            best = Some(item);
        }
    }
    best
}

// ── 頁面欄位 ────────────────────────────────────────────────────

/// 對照 `_extract_title`：h3 → og:title → twitter:title → `<title>`。
///
/// 每個候選都會剝除 Hanime1 尾綴並排除黑名單；全部失敗回傳空字串。
fn extract_title(document: &Html) -> String {
    let mut candidates = Vec::new();
    if let Some(heading) = document.select(&TITLE_HEADING).next() {
        candidates.push(element_text(&heading));
    }
    for selector in [&*OG_TITLE, &*TWITTER_TITLE] {
        if let Some(meta) = document.select(selector).next()
            && let Some(content) = meta.value().attr("content")
        {
            candidates.push(content.to_owned());
        }
    }
    if let Some(title) = document.select(&HTML_TITLE).next() {
        candidates.push(element_text(&title));
    }

    for value in candidates {
        let title = clean_text(&value);
        let title = TITLE_SUFFIX_ME.replace(&title, "");
        let title = TITLE_SUFFIX_H.replace(&title, "");
        let folded = title.to_lowercase();
        if !title.is_empty() && !TITLE_BLACKLIST.contains(&folded.as_str()) {
            return title.into_owned();
        }
    }
    String::new()
}

/// 對照 `_extract_image`：og:image，否則 `video[poster]`，相對路徑以首頁為 base。
///
/// 與原版差異：完全沒有圖片時原版會回傳首頁 URL（`urljoin` 的副作用），
/// 這裡回傳 `None`。
fn extract_image(document: &Html) -> Option<Url> {
    let raw = document
        .select(&OG_IMAGE)
        .next()
        .and_then(|meta| meta.value().attr("content"))
        .filter(|content| !content.is_empty())
        .or_else(|| {
            document
                .select(&VIDEO_POSTER)
                .next()
                .and_then(|video| video.value().attr("poster"))
                .filter(|poster| !poster.is_empty())
        })?;
    let base = Url::parse(HANIME1_HOME).ok()?;
    let image = base.join(decode_html_entities(raw.trim()).as_ref()).ok()?;
    (image.scheme() == "https").then_some(image)
}

// ── 日期 ──────────────────────────────────────────────────────

/// 對照 `_extract_published_date`：回傳 watch 頁上確認過的 `YYYY-MM-DD`。
pub fn published_date(html: &str) -> Option<String> {
    let document = Html::parse_document(html);
    for element in document.select(&DATE_ELEMENTS) {
        let value = element.value();
        let text = value
            .attr("datetime")
            .filter(|datetime| !datetime.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| element_text(&element));
        if let Some(found) = date_from_text(&text) {
            return Some(found);
        }
    }
    None
}

fn date_from_text(text: &str) -> Option<String> {
    let captures = DATE.captures(text).ok().flatten()?;
    let whole = captures.get(0)?.as_str();
    let year = captures.get(1)?.as_str().parse::<i32>().ok()?;
    let month = captures.get(2)?.as_str().parse::<u32>().ok()?;
    let day = captures.get(3)?.as_str().parse::<u32>().ok()?;
    // 原版用 datetime.date 驗證，這裡手動檢查（含閏年）。
    if valid_date(year, month, day) {
        Some(whole.to_owned())
    } else {
        None
    }
}

fn valid_date(year: i32, month: u32, day: u32) -> bool {
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

// ── 列表頁 ──────────────────────────────────────────────────────

/// 列表頁網址白名單。
///
/// 對照 `Hanime1Browser._listing_url_allowed`：https、無帳密、host 在白名單、
/// 路徑去尾斜線後是空字串（首頁）或 `/search`。原版沒有檢查 port 與 fragment，
/// 這裡保持一致；`/watch`、`/download` 因此自然被排除。
pub fn is_listing_url(url: &Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if !HOSTS.contains(&url.host_str().unwrap_or("")) {
        return false;
    }
    matches!(url.path().trim_end_matches('/'), "" | "/search")
}

/// 以 `https://hanime1.me/` 為 base 解析相對網址（對照 `urljoin(HANIME1_HOME, ...)`）。
fn absolute_url(raw: &str) -> Option<Url> {
    Url::parse(HANIME1_HOME).ok()?.join(raw.trim()).ok()
}

/// 把卡片連結解析成絕對網址，並正規化成 `https://hanime1.me/watch?v=<id>`。
///
/// 對照 `_parse_videos`：先 `urljoin`，再用 `validate_url` 驗證是 watch 頁；
/// 不是影片連結（廣告、分類頁等）就回傳 `None`。
fn watch_url_from_href(href: &str) -> Option<Url> {
    let joined = absolute_url(href)?;
    let id = video_id(&joined)?;
    Url::parse(&format!("{HANIME1_ROOT}/watch?v={id}")).ok()
}

/// 卡片的封面網址：`data-src` 優先於 `src`，相對路徑以首頁為 base。
///
/// 與原版差異：只接受 http(s)（原版只做 `urljoin`，可能留下 `data:` 等字串），
/// 空字串視為沒有圖片。
fn card_image(image: &ElementRef<'_>) -> Option<Url> {
    let value = image.value();
    let raw = value
        .attr("data-src")
        .filter(|src| !src.is_empty())
        .or_else(|| value.attr("src"))
        .filter(|src| !src.is_empty())?;
    let url = absolute_url(raw)?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

/// 解析列表頁的影片卡片（對照 `_parse_videos`）。
///
/// 兩種版型：
/// 1. 一般卡片 `.video-item-container`（排序／標籤／搜尋結果），有標題、封面、
///    片長與相對日期（例如「3 天前」）。作者欄位 `ListingItem` 沒有，略過。
/// 2. 精簡封面格 `a[href] > .home-rows-videos-div.search-videos`（裏番／泡麵番），
///    只有標題與封面，沒有日期與片長。
///
/// 兩種都以正規化後的 watch URL 去重；先出現的卡片優先。
fn parse_videos(html: &str) -> Vec<ListingItem> {
    let document = Html::parse_document(html);
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    for card in document.select(&LISTING_CARD) {
        let Some(anchor) = card.select(&LISTING_LINK).next() else {
            continue;
        };
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        let Some(item_url) = watch_url_from_href(href) else {
            continue;
        };
        if !seen.insert(item_url.clone()) {
            continue;
        }

        let title = match card.select(&LISTING_TITLE).next() {
            Some(element) => clean_text(&element_text(&element)),
            None => card
                .value()
                .attr("title")
                .map(clean_text)
                .unwrap_or_default(),
        };
        let cover = card
            .select(&LISTING_IMAGE)
            .next()
            .and_then(|image| card_image(&image));
        let duration = card
            .select(&LISTING_DURATION)
            .next()
            .map(|element| clean_text(&element_text(&element)))
            .filter(|text| !text.is_empty());
        let date = card
            .select(&LISTING_TIME)
            .next()
            .map(|element| clean_text(&element_text(&element)))
            .map(|text| DATE_PREFIX.replace(&text, "").into_owned())
            .filter(|text| !text.is_empty());

        items.push(ListingItem {
            url: item_url,
            title,
            cover,
            duration,
            date,
        });
    }

    for anchor in document.select(&GRID_ANCHOR) {
        let Some(card) = anchor.select(&GRID_CARD).next() else {
            continue;
        };
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        let Some(item_url) = watch_url_from_href(href) else {
            continue;
        };
        if seen.contains(&item_url) {
            continue;
        }
        let title = card
            .select(&GRID_TITLE)
            .next()
            .map(|element| clean_text(&element_text(&element)))
            .unwrap_or_default();
        // 原版對沒有標題的格子也先不記入 seen，讓後續同 id 的卡片有機會補上。
        if title.is_empty() {
            continue;
        }
        let cover = card
            .select(&GRID_IMAGE)
            .next()
            .and_then(|image| card_image(&image));
        seen.insert(item_url.clone());
        items.push(ListingItem {
            url: item_url,
            title,
            cover,
            duration: None,
            date: None,
        });
    }

    items
}

/// 對照 `page_url`：第 1 頁原樣回傳；否則移除既有的 `page` 參數，附加在最後。
///
/// 其他參數的值會先解碼再重新編碼（等同 Python `parse_qsl` + `urlencode`），
/// 順序保留；fragment 會被丟掉。
pub fn page_url(base: &Url, page: u32) -> Url {
    if page <= 1 {
        return base.clone();
    }
    let mut result = base.clone();
    let mut pairs: Vec<(String, String)> = base
        .query_pairs()
        .filter(|(key, _)| key.as_ref() != "page")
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

/// 排序選項（對照 `HANIME1_FILTER_SORTS`）。
pub const FILTER_SORTS: &[&str] = &[
    "最新上市",
    "最新上傳",
    "本日排行",
    "本週排行",
    "本月排行",
    "觀看次數",
    "讚好比例",
    "時長最長",
    "他們在看",
];

/// 類型選項（對照 `HANIME1_FILTER_GENRES`）。
pub const FILTER_GENRES: &[&str] = &[
    "裏番",
    "泡麵番",
    "Motion Anime",
    "3DCG",
    "2.5D",
    "2D動畫",
    "AI生成",
    "MMD",
    "Cosplay",
];

/// 時間範圍選項（對照 `HANIME1_FILTER_DATES`）。
pub const FILTER_DATES: &[&str] = &[
    "過去 24 小時",
    "過去 2 天",
    "過去 1 週",
    "過去 1 個月",
    "過去 3 個月",
    "過去 1 年",
];

/// 片長選項（對照 `HANIME1_FILTER_DURATIONS`）。
pub const FILTER_DURATIONS: &[&str] = &[
    "1 分鐘 +",
    "5 分鐘 +",
    "10 分鐘 +",
    "20 分鐘 +",
    "30 分鐘 +",
    "60 分鐘 +",
    "0 - 10 分鐘",
    "0 - 20 分鐘",
];

static SEARCH_URL: LazyLock<Url> = LazyLock::new(|| Url::parse(HANIME1_SEARCH).expect("固定 URL"));

/// `/search` 的篩選參數（對照 `Hanime1Browser.filter_url`）。
///
/// 240 個 tag 的離線快照沒有移植：原版會從線上的 `/search` 頁刷新詞彙，
/// Rust 版由呼叫端透過 `tags` 傳入（`FILTER_*` 常數提供排序、類型、時間、片長）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchFilters<'a> {
    pub query: &'a str,
    pub genre: &'a str,
    pub sort: &'a str,
    pub date: &'a str,
    pub duration: &'a str,
    pub tags: &'a [&'a str],
}

impl SearchFilters<'_> {
    /// 對照 `_filter_url`：空值略過、`tags[]` 去重且可重複出現、參數順序固定。
    pub fn query_string(&self) -> String {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in [
            ("query", self.query),
            ("genre", self.genre),
            ("sort", self.sort),
            ("date", self.date),
            ("duration", self.duration),
        ] {
            let value = value.trim();
            if !value.is_empty() {
                serializer.append_pair(key, value);
            }
        }
        let mut seen: Vec<&str> = Vec::new();
        for tag in self.tags {
            let tag = tag.trim();
            if !tag.is_empty() && !seen.contains(&tag) {
                seen.push(tag);
                serializer.append_pair("tags[]", tag);
            }
        }
        serializer.finish()
    }

    /// 組出完整的 `/search` 網址；沒有任何條件時不帶 `?`。
    pub fn to_url(&self) -> Url {
        let mut url = (*SEARCH_URL).clone();
        let query = self.query_string();
        if !query.is_empty() {
            url.set_query(Some(&query));
        }
        url
    }
}

/// 對照 `Hanime1Browser.search_url`：搜尋就是只有 `query` 的篩選 URL。
pub fn search_url(query: &str) -> Url {
    SearchFilters {
        query,
        ..SearchFilters::default()
    }
    .to_url()
}

// ── Adapter ───────────────────────────────────────────────────

impl SiteAdapter for Hanime1 {
    fn site(&self) -> Site {
        Site::Hanime1
    }

    fn mirror_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    fn matches_listing(&self, url: &Url) -> bool {
        is_listing_url(url)
    }

    fn parse_listing(&self, url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
        // 原版對不在白名單的網址回傳空清單；這裡照 trait 慣例明確回報不支援。
        if !is_listing_url(url) {
            return Err(SiteError::UnsupportedUrl);
        }
        Ok(parse_videos(html))
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        let id = video_id(url).ok_or(SiteError::UnsupportedUrl)?;
        let document = Html::parse_document(html);
        let sources = extract_sources(&document, html);
        // 介面沒有解析度偏好，採原版預設（最高解析度）。
        let selected = select_source(&sources, "").ok_or(SiteError::MissingField("mp4"))?;

        let mut title = extract_title(&document);
        if title.is_empty() {
            // 原版：標題抽不到時用 `Hanime1-<id>` 當檔名。
            title = format!("Hanime1-{id}");
        }

        Ok(VideoPage {
            url: url.clone(),
            title,
            cover: extract_image(&document),
            code: id,
            sources: vec![PlaybackSource::DirectMp4 {
                url: selected.url.clone(),
                headers: vec![("Referer".to_owned(), url.to_string())],
            }],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn mp4(url_text: &str, height: Option<u32>) -> Mp4Source {
        Mp4Source {
            url: url(url_text),
            height,
        }
    }

    #[test]
    fn accepts_only_watch_urls() {
        assert_eq!(
            video_id(&url("https://hanime1.me/watch?v=123")).as_deref(),
            Some("123")
        );
        assert_eq!(
            video_id(&url("https://www.hanime1.me/watch?v=9")).as_deref(),
            Some("9")
        );
        // 原版用 re.I：scheme／host 大小寫不敏感。
        assert_eq!(
            video_id(&url("HTTPS://WWW.HANIME1.ME/watch?v=7")).as_deref(),
            Some("7")
        );

        assert_eq!(video_id(&url("http://hanime1.me/watch?v=123")), None);
        assert_eq!(video_id(&url("https://hanime1.me/watch/?v=123")), None);
        assert_eq!(
            video_id(&url("https://hanime1.me/watch?v=123&page=2")),
            None
        );
        assert_eq!(video_id(&url("https://hanime1.me/watch")), None);
        assert_eq!(video_id(&url("https://hanime1.me/search?query=x")), None);
        assert_eq!(video_id(&url("https://hanime1.me/watch?v=abc")), None);
        assert_eq!(video_id(&url("https://hanime1.me/watch?v=123#t=1")), None);
        assert_eq!(video_id(&url("https://hanime1.me:8443/watch?v=123")), None);
        assert_eq!(video_id(&url("https://example.com/watch?v=123")), None);
    }

    const PAGE: &str = r#"<html><head>
<meta property="og:title" content="測試標題 - Hanime1.me" />
<meta property="og:image" content="//img.example/cover.jpg" />
<title>頁面標題</title>
</head><body>
<video poster="https://img.example/poster.jpg">
<source src="https:\/\/cdn.example\/v-720p.mp4?token=a&amp;x=1" />
<a data-url="https://cdn.example/v-480p.mp4?token=b">480p</a>
<a href="https://cdn.example/v-1080p.mp4?token=c">1080p</a>
</video>
<div class="video-details-wrapper">上傳日期：2024-05-01</div>
</body></html>"#;

    #[test]
    fn parses_video_page() {
        let page_url = url("https://hanime1.me/watch?v=12345");
        let parsed = Hanime1.parse_video_page(&page_url, PAGE).unwrap();
        assert_eq!(parsed.title, "測試標題");
        assert_eq!(
            parsed.cover,
            Some(url("https://img.example/cover.jpg")),
            "相對協定路徑要以 https 首頁為 base"
        );
        assert_eq!(parsed.code, "12345");
        assert_eq!(parsed.sources.len(), 1);
        match &parsed.sources[0] {
            PlaybackSource::DirectMp4 { url, headers } => {
                // 預設挑最高解析度：1080p。
                assert_eq!(url.as_str(), "https://cdn.example/v-1080p.mp4?token=c");
                assert_eq!(headers, &[("Referer".to_owned(), page_url.to_string())]);
            }
            other => panic!("預期 DirectMp4，得到 {other:?}"),
        }
    }

    #[test]
    fn finds_mp4_urls_embedded_in_inline_script() {
        let html = r#"<html><head><title>腳本頁</title></head><body>
<script>var player = {"src": "https:\/\/cdn.example\/signed\/v.mp4?expires=1&amp;sig=abc"};</script>
</body></html>"#;
        let parsed = Hanime1
            .parse_video_page(&url("https://hanime1.me/watch?v=555"), html)
            .unwrap();
        match &parsed.sources[0] {
            PlaybackSource::DirectMp4 { url, .. } => {
                assert_eq!(
                    url.as_str(),
                    "https://cdn.example/signed/v.mp4?expires=1&sig=abc"
                );
            }
            other => panic!("預期 DirectMp4，得到 {other:?}"),
        }
    }

    #[test]
    fn falls_back_to_hanime1_id_when_title_is_missing() {
        let html = r#"<html><body>
<source src="https://cdn.example/no-title.mp4" />
</body></html>"#;
        let parsed = Hanime1
            .parse_video_page(&url("https://hanime1.me/watch?v=42"), html)
            .unwrap();
        assert_eq!(parsed.title, "Hanime1-42");
    }

    #[test]
    fn strips_title_suffixes_and_skips_placeholder_titles() {
        let og =
            Html::parse_document(r#"<meta property="og:title" content="標題 - Hanime1.me" />"#);
        assert_eq!(extract_title(&og), "標題");

        let placeholder = Html::parse_document(
            r#"<html><head>
<meta property="og:title" content="Hanime1.me" />
<title>真標題 - H動漫/裏番/線上看</title>
</head></html>"#,
        );
        assert_eq!(extract_title(&placeholder), "真標題");
    }

    #[test]
    fn selects_source_by_preference() {
        let items = [
            mp4("https://x.example/a.mp4", None),
            mp4("https://x.example/b.mp4", Some(480)),
            mp4("https://x.example/c.mp4", Some(1080)),
            mp4("https://x.example/d.mp4", Some(720)),
        ];
        // 預設（空字串）＝最高。
        assert_eq!(
            select_source(&items, "").unwrap().url.as_str(),
            "https://x.example/c.mp4"
        );
        assert_eq!(
            select_source(&items, "lowest").unwrap().url.as_str(),
            "https://x.example/b.mp4"
        );
        assert_eq!(
            select_source(&items, "720").unwrap().url.as_str(),
            "https://x.example/d.mp4"
        );
        // 全部高於 target 時退而求其次挑最低。
        assert_eq!(
            select_source(&items, "360").unwrap().url.as_str(),
            "https://x.example/b.mp4"
        );

        let unknown = [
            mp4("https://x.example/e.mp4", None),
            mp4("https://x.example/f.mp4", None),
        ];
        assert_eq!(
            select_source(&unknown, "1080").unwrap().url.as_str(),
            "https://x.example/e.mp4"
        );
        assert_eq!(select_source(&[], "1080"), None);
    }

    #[test]
    fn keeps_first_source_on_equal_height() {
        let items = [
            mp4("https://x.example/first.mp4", Some(720)),
            mp4("https://x.example/second.mp4", Some(720)),
        ];
        assert_eq!(
            select_source(&items, "").unwrap().url.as_str(),
            "https://x.example/first.mp4"
        );
        assert_eq!(
            select_source(&items, "lowest").unwrap().url.as_str(),
            "https://x.example/first.mp4"
        );
    }

    #[test]
    fn extracts_published_date() {
        let html = r#"<html><body>
<div class="video-details-wrapper">發佈：2024-02-30</div>
<time datetime="2024-03-15T12:00:00">2024-03-15</time>
</body></html>"#;
        assert_eq!(published_date(html).as_deref(), Some("2024-03-15"));

        // 閏年有效，非閏年無效。
        assert_eq!(
            published_date(r#"<time datetime="2024-02-29"></time>"#).as_deref(),
            Some("2024-02-29")
        );
        assert_eq!(
            published_date(r#"<time datetime="2023-02-29"></time>"#),
            None
        );
        assert_eq!(
            published_date(r#"<div class="video-details-wrapper">2099-13-01</div>"#),
            None
        );
        assert_eq!(published_date("<html></html>"), None);
    }

    #[test]
    fn reports_missing_mp4() {
        let html =
            r#"<html><head><meta property="og:title" content="x" /></head><body></body></html>"#;
        assert_eq!(
            Hanime1.parse_video_page(&url("https://hanime1.me/watch?v=1"), html),
            Err(SiteError::MissingField("mp4"))
        );
    }

    #[test]
    fn rejects_non_watch_urls() {
        assert_eq!(
            Hanime1.parse_video_page(&url("https://hanime1.me/search?query=x"), PAGE),
            Err(SiteError::UnsupportedUrl)
        );
    }

    // ── 列表頁 ──────────────────────────────────────────────────

    const LISTING_PAGE: &str = r#"<html><body>
<div class="video-item-container">
  <a class="video-link" href="/watch?v=101">
    <img class="main-thumb" data-src="//vdownload.hembed.com/image/cover/101.jpg?secure=x">
    <div class="title"> 第一支 &amp; 影片 </div>
    <span class="duration">12:34</span>
    <div class="subtitle"><a href="/author/1">作者甲</a><span class="subtitle-time">• 3 天前</span></div>
  </a>
</div>
<div class="video-item-container">
  <a class="video-link" href="https://www.hanime1.me/watch?v=102">
    <div class="title">第二支</div>
  </a>
</div>
<div class="video-item-container">
  <a class="video-link" href="https://hanime1.me/watch?v=101">重複連結</a>
</div>
<div class="video-item-container">
  <a class="video-link" href="/search?query=x">不是影片</a>
</div>
</body></html>"#;

    #[test]
    fn parses_listing_cards() {
        let items = Hanime1
            .parse_listing(
                &url("https://hanime1.me/search?sort=%E6%9C%80%E6%96%B0%E4%B8%8A%E5%B8%82"),
                LISTING_PAGE,
            )
            .unwrap();
        assert_eq!(items.len(), 2, "重複與非影片連結都要略過");
        assert_eq!(items[0].url.as_str(), "https://hanime1.me/watch?v=101");
        assert_eq!(items[0].title, "第一支 & 影片");
        assert_eq!(
            items[0].cover.as_ref().map(Url::as_str),
            Some("https://vdownload.hembed.com/image/cover/101.jpg?secure=x")
        );
        assert_eq!(items[0].duration.as_deref(), Some("12:34"));
        assert_eq!(items[0].date.as_deref(), Some("3 天前"));
        // www 連結會被正規化成不帶 www 的 watch URL；沒有圖片時 cover 是 None。
        assert_eq!(items[1].url.as_str(), "https://hanime1.me/watch?v=102");
        assert_eq!(items[1].title, "第二支");
        assert_eq!(items[1].cover, None);
        assert_eq!(items[1].duration, None);
        assert_eq!(items[1].date, None);
    }

    #[test]
    fn empty_listing_is_ok() {
        let items = Hanime1
            .parse_listing(&url("https://hanime1.me/"), "<html><body></body></html>")
            .unwrap();
        assert!(items.is_empty());

        let no_link = r#"<div class="video-item-container"><span>沒有連結</span></div>"#;
        assert!(
            Hanime1
                .parse_listing(&url("https://hanime1.me/"), no_link)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parses_compact_grid_cards() {
        // 與 upstream `test_hanime1_genre_grid_parser_supports_ura_and_short_anime_layout` 相同。
        let html = r#"
        <div class="home-rows-videos-wrapper">
          <a href="https://ads.example/campaign">
            <div class="home-rows-videos-div search-videos">
              <div class="video-card-inner"><div class="home-rows-videos-title">Ad</div></div>
            </div>
          </a>
          <a href="https://hanime1.me/watch?v=407591">
            <div class="home-rows-videos-div search-videos">
              <div class="video-card-inner">
                <img src="https://vdownload.hembed.com/image/cover/407591.jpg?secure=x">
                <div class="home-rows-videos-title">少女彈珠汽水 7</div>
              </div>
            </div>
          </a>
          <a href="/watch?v=407591">
            <div class="home-rows-videos-div search-videos">
              <div class="video-card-inner"><div class="home-rows-videos-title">Duplicate</div></div>
            </div>
          </a>
        </div>"#;
        let items = Hanime1
            .parse_listing(
                &url("https://hanime1.me/search?genre=%E8%A3%8F%E7%95%AA"),
                html,
            )
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://hanime1.me/watch?v=407591");
        assert_eq!(items[0].title, "少女彈珠汽水 7");
        assert_eq!(
            items[0].cover.as_ref().map(Url::as_str),
            Some("https://vdownload.hembed.com/image/cover/407591.jpg?secure=x")
        );
        assert_eq!(items[0].duration, None);
        assert_eq!(items[0].date, None);
    }

    #[test]
    fn matches_listing_urls() {
        for allowed in [
            "https://hanime1.me/",
            "https://www.hanime1.me",
            "https://hanime1.me/search",
            "https://hanime1.me/search/",
            "https://hanime1.me/search?query=x&page=2",
        ] {
            assert!(is_listing_url(&url(allowed)), "{allowed}");
        }
        for rejected in [
            "http://hanime1.me/search",
            "https://hanime1.me/watch?v=1",
            "https://hanime1.me/download?v=1",
            "https://example.com/search",
            "https://user:pass@hanime1.me/search",
            "https://hanime1.me/search/video",
        ] {
            assert!(!is_listing_url(&url(rejected)), "{rejected}");
        }
    }

    #[test]
    fn listing_rejects_non_listing_urls() {
        assert_eq!(
            Hanime1.parse_listing(&url("https://hanime1.me/watch?v=1"), LISTING_PAGE),
            Err(SiteError::UnsupportedUrl)
        );
    }

    #[test]
    fn paginates_listing_urls() {
        let base = url("https://hanime1.me/search?genre=%E8%A3%8F%E7%95%AA");
        assert_eq!(page_url(&base, 1), base, "第 1 頁原樣回傳");
        assert_eq!(
            page_url(&base, 2).as_str(),
            "https://hanime1.me/search?genre=%E8%A3%8F%E7%95%AA&page=2"
        );

        // 既有的 page 參數會被移除並附加在最後，其他參數順序保留。
        let existing = url("https://hanime1.me/search?page=5&sort=x");
        assert_eq!(
            page_url(&existing, 3).as_str(),
            "https://hanime1.me/search?sort=x&page=3"
        );

        // 第 1 頁保留 fragment（原版原樣回傳），第 2 頁會丟掉。
        let with_fragment = url("https://hanime1.me/search#top");
        assert_eq!(
            page_url(&with_fragment, 1).as_str(),
            "https://hanime1.me/search#top"
        );
        assert_eq!(
            page_url(&with_fragment, 2).as_str(),
            "https://hanime1.me/search?page=2"
        );

        // 沒有 query 時直接附加。
        assert_eq!(
            page_url(&url("https://hanime1.me/"), 4).as_str(),
            "https://hanime1.me/?page=4"
        );
    }

    #[test]
    fn builds_filter_search_urls() {
        // 期望值與 upstream `test_hanime1_filter_catalog_and_combined_url_cover_live_filter_shapes` 相同。
        let filters = SearchFilters {
            query: "作者 A",
            genre: "泡麵番",
            sort: "最新上傳",
            date: "過去 24 小時",
            duration: "0 - 10 分鐘",
            tags: &["中文字幕", "1080p", "中文字幕"],
        };
        assert_eq!(
            filters.to_url().as_str(),
            concat!(
                "https://hanime1.me/search?query=%E4%BD%9C%E8%80%85+A&genre=",
                "%E6%B3%A1%E9%BA%B5%E7%95%AA&sort=%E6%9C%80%E6%96%B0%E4%B8%8A%E5%82%B3",
                "&date=%E9%81%8E%E5%8E%BB+24+%E5%B0%8F%E6%99%82&duration=0+-+10+",
                "%E5%88%86%E9%90%98&tags%5B%5D=%E4%B8%AD%E6%96%87%E5%AD%97%E5%B9%95",
                "&tags%5B%5D=1080p"
            )
        );
        assert_eq!(
            search_url("作者 A").as_str(),
            "https://hanime1.me/search?query=%E4%BD%9C%E8%80%85+A"
        );
        assert_eq!(search_url("").as_str(), "https://hanime1.me/search");
    }

    #[test]
    fn filter_constants_match_upstream() {
        assert_eq!(FILTER_SORTS.len(), 9);
        assert_eq!(FILTER_GENRES.len(), 9);
        assert_eq!(FILTER_DATES.len(), 6);
        assert_eq!(FILTER_DURATIONS.len(), 8);
        assert!(FILTER_SORTS.contains(&"最新上市"));
        assert!(FILTER_DATES.contains(&"過去 24 小時"));
        assert_eq!(FILTER_DURATIONS.last(), Some(&"0 - 20 分鐘"));
    }
}
