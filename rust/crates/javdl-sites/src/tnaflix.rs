//! TnaFlix adapter。
//!
//! 對照 `upstream/FetchJAV_Public/M3U8Sites/SiteTnaFlix.py`：
//! - `validate_url`／`website_dirname_pattern`：`video<數字>` 影片頁網址
//! - `_extract_mp4_sources`／`_extract_source_height`／`_select_source`：播放來源
//! - `get_url_infos`：標題、封面與 Referer header
//!
//! 已移植：
//! - URL 驗證：`http(s)://(www.)?tnaflix.com/...video<數字>...`。
//! - 影片頁：`video source[src]`，再補 `video#video-player, video[src]` 的 `src`；
//!   依網址去重、依解析度由高到低排序。`.m3u8` 標成 [`PlaybackSource::Hls`]，
//!   其餘標成 [`PlaybackSource::DirectMp4`]。
//! - 標題：`og:title` → `<h1>` → `.video-title`／`.videoDetails h1` → `TnaFlix Video`。
//! - 封面：`og:image` → `video[poster]` → `twitter:image`（前兩者排除 placeholder）。
//! - 播放來源 headers：`Referer: <影片頁網址>`（原版 `_extra_headers`）。
//! - 列表頁：`matches_listing` 對照 `_listing_url_allowed`（http(s)、本站主機、
//!   非根路徑）；`parse_listing` 對照 `_parse_cards`：卡片選擇器
//!   `div.col-xs-6…mb-3, div.col-xs-6`、`a[href]` 且 href 含 `video`、連結以首頁
//!   為基準解析、封面依 `data-src` → `data-original` → `data-thumb` → `src`
//!   （排除 placeholder 與 `.svg`）、標題 `img[alt]` → 路徑末段 → `TnaFlix Video`、
//!   片長取 `.video-duration`／`.thumb-icon` 群。
//!
//! 與 Python 原版的差異：
//! - 主機收緊成 `tnaflix.com`／`www.tnaflix.com` 精確比對；原版用
//!   `'tnaflix.com' in host`，會放行 `tnaflix.com.evil.example` 之類的網址。
//!   scheme 仍接受 http 與 https（原版與其測試都接受 http）。
//! - 原版依 `get_resolution_pref()` 只選一個來源；`SiteAdapter` 介面沒有解析度
//!   偏好，這裡回傳全部來源、由高解析度排到低（未知高度殿後、同高度保留頁面
//!   順序），呼叫端取第一個即等同原版預設 `highest`。
//! - `VideoPage::code`：原版把 `video<id>` 的數字 id 當資料夾名；數字 id 改由
//!   [`video_id`] 提供，`code` 放標題中的正規化番號（沒有就空字串），避免檔名
//!   被純數字覆蓋。
//! - 封面相對網址以影片頁為基準解析成絕對網址（原版原樣保留字串）。
//! - 原版的 `ld+json` 片長未移植（介面沒有片長欄位）。
//! - 列表頁：Python 的封面是字串（可能為空），這裡是 `Option<Url>`（空字串或
//!   非 http(s) 為 `None`）；`date` 固定 `None`，因為原版 `_parse_cards` 不抽日期。
//! - 非列表網址：Python `fetch_page` 回 `[]`，這裡 `parse_listing` 回
//!   [`SiteError::UnsupportedUrl`]（Rust 介面有錯誤通道）。
//! - 原版 `_listing_url_allowed` 不排除影片頁（只檢查非根路徑），這裡保持一致；
//!   影片頁在 [`SiteAdapter::matches`] 已優先處理。
//! - 請求標頭：原版 session 的 User-Agent／Accept／Accept-Language 由
//!   `HttpClient` 的瀏覽器模擬提供，adapter 只負責播放來源的 Referer。
//! - Cloudflare：`cf_clearance` 由外層 `HttpClient::set_cookie_override` 處理
//!   （概念同原版 `config.get_cf_override`），adapter 不自行繞過驗證。
//!
//! Embed：iframe 只有在 `tnaflix.com` 網域且路徑含 `embed`／`player` 時才視為
//! 播放器入口（避免把廣告 iframe 當成影片）；[`SiteAdapter::resolve_sources`]
//! 會抓取該頁並靜態解析 `video source[src]`。全程不執行遠端 JavaScript。

use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::Regex;
use html_escape::decode_html_entities;
use javdl_core::identity::{Site, canonical_code};
use javdl_http::HttpClient;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, SiteFuture, VideoPage};

pub struct TnaFlix;

/// 接受的主機：原版只允許 `tnaflix.com` 與 `www.` 前綴。
const HOSTS: &[&str] = &["tnaflix.com", "www.tnaflix.com"];

// ── 固定 selector ──────────────────────────────────────────────

static VIDEO_SOURCE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("video source[src]").expect("固定 selector"));
static VIDEO: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("video#video-player, video[src]").expect("固定 selector"));
static OG_TITLE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"meta[property="og:title"][content]"#).expect("固定 selector")
});
static H1: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h1").expect("固定 selector"));
static VIDEO_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".video-title, .videoDetails h1").expect("固定 selector"));
static OG_IMAGE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"meta[property="og:image"][content]"#).expect("固定 selector")
});
static VIDEO_POSTER: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("video[poster]").expect("固定 selector"));
static TWITTER_IMAGE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"meta[name="twitter:image"][content]"#).expect("固定 selector")
});
static IFRAME: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("iframe[src]").expect("固定 selector"));

// ── 列表頁 selector ────────────────────────────────────────────

/// 原版 `_parse_cards` 的卡片選擇器。
static LISTING_CARD: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("div.col-xs-6.col-md-4.col-lg-4.col-xl-3.mb-3, div.col-xs-6")
        .expect("固定 selector")
});
static CARD_ANCHOR: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("固定 selector"));
static CARD_IMAGE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("img").expect("固定 selector"));
/// 原版片長選擇器群（soupsieve 依文件順序回傳第一個命中）。
static CARD_DURATION: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(
        "span.video-duration, div.video-duration, \
         span.thumb-icon.video-duration, div.thumb-icon.video-duration, \
         span.thumb-icon, div.thumb-icon",
    )
    .expect("固定 selector")
});

/// 原版 `TNAFLIX_ROOT`：列表卡片的連結與封面一律以此為基準解析。
const ROOT: &str = "https://www.tnaflix.com";
static ROOT_URL: LazyLock<Url> = LazyLock::new(|| Url::parse(ROOT).expect("固定根網址"));

// ── 固定 regex ──────────────────────────────────────────────────

/// 對照 `_extract_source_height` 的 `(?<!\d)(\d{3,4})\s*p?`。
static SIZE_HEIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<!\d)(\d{3,4})\s*p?").expect("固定 regex"));

/// 對照 `_extract_source_height` 從網址找高度的 `[-_.](\d{3,4})p`。
static URL_HEIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[-_.](\d{3,4})p").expect("固定 regex"));

// ── URL 驗證 ────────────────────────────────────────────────────

/// 對照 `validate_url`：回傳 `video<數字>` 中的數字。
///
/// 原版只要求主機字串含 `tnaflix.com`；這裡嚴格要求是
/// `tnaflix.com`／`www.tnaflix.com`，並拒絕帳密與自訂埠。
/// query 與 fragment 不限制（原版 `website_pattern` 尾端是 `.*`，
/// 測試也含 `?from=search`）。
pub fn video_id(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https")
        || !HOSTS.contains(&url.host_str().unwrap_or(""))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    video_number(url.path())
}

/// 在路徑中找第一個 `video<數字>`（不分大小寫），回傳數字。
///
/// 對照 `re.search(r'video(\d+)', path, re.I)`：第一個 `video` 後面沒有
/// 數字時，繼續找下一個。
fn video_number(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    let mut from = 0;
    while let Some(offset) = lower[from..].find("video") {
        let digits_start = from + offset + "video".len();
        let digits: String = lower[digits_start..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return Some(digits);
        }
        from = digits_start;
    }
    None
}

// ── 文字工具 ────────────────────────────────────────────────────

/// 對照 `_clean`：HTML entity 解碼、NBSP 轉空白、壓縮空白。
fn clean_text(value: &str) -> String {
    decode_html_entities(value)
        .replace('\u{a0}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 元素內所有文字節點串接（BeautifulSoup `get_text()` 的等價物）。
fn element_text(element: &ElementRef<'_>) -> String {
    element.text().collect::<String>()
}

/// 第一個符合 selector 的元素的 `content` 屬性。
fn meta_content(document: &Html, selector: &Selector) -> Option<String> {
    document
        .select(selector)
        .next()?
        .value()
        .attr("content")
        .map(str::to_owned)
}

// ── 來源抽取 ────────────────────────────────────────────────────

/// 一個候選播放來源；`height` 是從標籤或網址猜出的解析度。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MediaSource {
    url: Url,
    height: Option<u32>,
}

/// 對照 `_extract_source_height`：`size` → `res` → `label` 屬性優先，
/// 其次從網址猜。
fn source_height(size: &str, src_url: &str) -> Option<u32> {
    let size = size.trim();
    if !size.is_empty() && size.bytes().all(|byte| byte.is_ascii_digit()) {
        return size.parse().ok();
    }
    if let Some(captures) = SIZE_HEIGHT.captures(size).ok().flatten()
        && let Some(group) = captures.get(1)
        && let Ok(height) = group.as_str().parse()
    {
        return Some(height);
    }
    URL_HEIGHT
        .captures(src_url)
        .ok()
        .flatten()
        .and_then(|captures| captures.get(1)?.as_str().parse().ok())
}

/// 對照 `_extract_source_height` 取值：`size` 或 `res` 或 `label`（第一個非空）。
fn source_size(element: &ElementRef<'_>) -> String {
    ["size", "res", "label"]
        .iter()
        .filter_map(|name| element.value().attr(name))
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_owned()
}

/// 對照 `_extract_mp4_sources` 的 `_add`：
/// entity 解碼、`\/` 還原、跳過空字串與 `/` 開頭的相對網址，
/// 只收 http(s)，依清理後的網址字串去重。
fn push_source(sources: &mut Vec<MediaSource>, seen: &mut HashSet<String>, raw: &str, size: &str) {
    let cleaned = decode_html_entities(raw.trim()).replace("\\/", "/");
    if cleaned.is_empty() || cleaned.starts_with('/') {
        return;
    }
    let Ok(parsed) = Url::parse(&cleaned) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https") || !seen.insert(cleaned.clone()) {
        return;
    }
    sources.push(MediaSource {
        height: source_height(size, &cleaned),
        url: parsed,
    });
}

/// 對照 `_extract_mp4_sources`：`video source[src]`，再補
/// `video#video-player, video[src]` 的 `src`。
fn extract_media_sources(document: &Html) -> Vec<MediaSource> {
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    for source in document.select(&VIDEO_SOURCE) {
        if let Some(src) = source.value().attr("src") {
            let size = source_size(&source);
            push_source(&mut sources, &mut seen, src, &size);
        }
    }
    if let Some(video) = document.select(&VIDEO).next()
        && let Some(src) = video.value().attr("src")
    {
        let size = source_size(&video);
        push_source(&mut sources, &mut seen, src, &size);
    }
    sources
}

/// 依解析度由高到低排序：未知高度殿後，同高度保留頁面順序（穩定排序）。
fn sort_by_height(sources: &mut [MediaSource]) {
    sources.sort_by_key(|source| std::cmp::Reverse(source.height.unwrap_or(0)));
}

// ── 頁面欄位 ────────────────────────────────────────────────────

/// 對照 `get_url_infos` 的標題順序：
/// `og:title` → `<h1>` → `.video-title`／`.videoDetails h1` → `TnaFlix Video`。
fn extract_title(document: &Html) -> String {
    let candidates = [
        meta_content(document, &OG_TITLE),
        document.select(&H1).next().map(|h1| element_text(&h1)),
        document
            .select(&VIDEO_TITLE)
            .next()
            .map(|title| element_text(&title)),
    ];
    for candidate in candidates.into_iter().flatten() {
        let title = clean_text(&candidate);
        if !title.is_empty() {
            return title;
        }
    }
    "TnaFlix Video".to_owned()
}

/// 排除空字串與 placeholder 圖（原版對 `og:image` 與 poster 做大小寫敏感比對）。
fn usable_image(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains("placeholder") {
        None
    } else {
        Some(raw)
    }
}

/// 對照 `get_url_infos` 的封面順序：
/// `og:image` → `video[poster]` → `twitter:image`。
///
/// `og:image` 與 poster 排除 placeholder；`twitter:image` 原版不檢查。
/// 相對網址以影片頁為基準解析（原版原樣保留）。
fn extract_cover(document: &Html, page_url: &Url) -> Option<Url> {
    let og_image = meta_content(document, &OG_IMAGE)
        .and_then(|content| usable_image(&content).map(str::to_owned));
    let poster = document
        .select(&VIDEO_POSTER)
        .next()
        .and_then(|video| video.value().attr("poster"))
        .and_then(usable_image)
        .map(str::to_owned);
    let twitter = meta_content(document, &TWITTER_IMAGE);
    let raw = og_image
        .or(poster)
        .or(twitter)
        .filter(|content| !content.trim().is_empty())?;
    let cover = page_url
        .join(decode_html_entities(raw.trim()).as_ref())
        .ok()?;
    matches!(cover.scheme(), "http" | "https").then_some(cover)
}

// ── 列表頁 ──────────────────────────────────────────────────────

/// 對照 `_listing_url_allowed`：http(s)、本站主機、且路徑不是根（`/`）。
///
/// 原版用 `'tnaflix.com' in host`；這裡沿用本檔既有的嚴格主機清單 [`HOSTS`]。
/// 原版也不排除影片頁，這裡同樣不排除（影片頁在 `matches` 已優先處理）。
fn is_listing_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && HOSTS.contains(&url.host_str().unwrap_or(""))
        && !url.path().trim_end_matches('/').is_empty()
}

/// BeautifulSoup `get_text(strip=True)`：逐一 trim 文字節點再串接。
fn stripped_text(element: &ElementRef<'_>) -> String {
    element.text().map(str::trim).collect()
}

/// 卡片封面：`data-src` → `data-original` → `data-thumb` → `src`，跳過空值、
/// placeholder 與 `.svg`，再以首頁為基準解析（只留 http(s)）。
fn card_cover(anchor: &ElementRef<'_>) -> Option<Url> {
    let image = anchor.select(&CARD_IMAGE).next()?;
    for attr in ["data-src", "data-original", "data-thumb", "src"] {
        let raw = image.value().attr(attr).unwrap_or("").trim();
        if raw.is_empty()
            || raw.to_ascii_lowercase().contains("placeholder")
            || raw.ends_with(".svg")
        {
            continue;
        }
        let resolved = ROOT_URL.join(raw).ok()?;
        return matches!(resolved.scheme(), "http" | "https").then_some(resolved);
    }
    None
}

/// 卡片標題：`img[alt]` → 連結路徑末段（`-`／`_` 換空白）→ `TnaFlix Video`。
fn card_title(anchor: &ElementRef<'_>, href: &str) -> String {
    let alt = anchor
        .select(&CARD_IMAGE)
        .next()
        .and_then(|image| image.value().attr("alt"))
        .map(clean_text)
        .unwrap_or_default();
    if !alt.is_empty() {
        return alt;
    }
    let slug = if href.contains('/') {
        href.trim_end_matches('/').rsplit('/').next().unwrap_or("")
    } else {
        ""
    };
    let slug = slug.replace(['-', '_'], " ");
    let slug = slug.trim();
    if !slug.is_empty() {
        return slug.to_owned();
    }
    "TnaFlix Video".to_owned()
}

/// 卡片片長：第一個命中的片長元素，`get_text(strip=True)` 後 `_clean`。
fn card_duration(card: &ElementRef<'_>) -> Option<String> {
    card.select(&CARD_DURATION)
        .next()
        .map(|element| clean_text(&stripped_text(&element)))
        .filter(|text| !text.is_empty())
}

/// 對照 `_parse_cards`：解析列表頁的影片卡片，依絕對網址去重。
fn parse_cards(document: &Html) -> Vec<ListingItem> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for card in document.select(&LISTING_CARD) {
        let Some(anchor) = card.select(&CARD_ANCHOR).next() else {
            continue;
        };
        let href = anchor.value().attr("href").unwrap_or("");
        if href.is_empty() || !href.contains("video") {
            continue;
        }
        let Ok(link) = ROOT_URL.join(href) else {
            continue;
        };
        if !matches!(link.scheme(), "http" | "https") || !seen.insert(link.clone()) {
            continue;
        }
        items.push(ListingItem {
            url: link,
            title: card_title(&anchor, href),
            cover: card_cover(&anchor),
            duration: card_duration(&card),
            date: None,
        });
    }
    items
}

// ── Embed ─────────────────────────────────────────────────────

/// `tnaflix.com` 或任一子網域。
fn is_tnaflix_host(host: &str) -> bool {
    host == "tnaflix.com" || host.ends_with(".tnaflix.com")
}

/// 把 iframe 的 `src` 解析成 `(server, token)`。
///
/// 只接受 https、`tnaflix.com` 自家網域、且路徑含 `embed` 或 `player`，
/// 避免把廣告 iframe 當成播放器。`server` 是主機名，`token` 是完整網址。
fn embed_entry(raw: &str) -> Option<(String, String)> {
    let cleaned = decode_html_entities(raw.trim()).replace("\\/", "/");
    let url = Url::parse(&cleaned).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?;
    if !is_tnaflix_host(host) {
        return None;
    }
    let path = url.path().to_ascii_lowercase();
    if !path.contains("embed") && !path.contains("player") {
        return None;
    }
    Some((host.to_owned(), url.to_string()))
}

/// 收集頁面上的播放器 iframe，依 token 去重。
fn embed_entries(document: &Html) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut embeds = Vec::new();
    for iframe in document.select(&IFRAME) {
        let Some(src) = iframe.value().attr("src") else {
            continue;
        };
        let Some((server, token)) = embed_entry(src) else {
            continue;
        };
        if seen.insert(token.clone()) {
            embeds.push((server, token));
        }
    }
    embeds
}

// ── 播放來源 ────────────────────────────────────────────────────

/// 對照原版 `_extra_headers`：播放來源一律帶影片頁 Referer。
fn referer_headers(page_url: &Url) -> Vec<(String, String)> {
    vec![("Referer".to_owned(), page_url.to_string())]
}

/// 候選來源 → 播放來源：`.m3u8` 是 HLS，其餘視為直接 MP4（原版只要求 http(s)）。
fn playback_source(source: &MediaSource, page_url: &Url) -> PlaybackSource {
    let headers = referer_headers(page_url);
    if source.url.path().to_ascii_lowercase().ends_with(".m3u8") {
        PlaybackSource::Hls {
            url: source.url.clone(),
            headers,
        }
    } else {
        PlaybackSource::DirectMp4 {
            url: source.url.clone(),
            headers,
        }
    }
}

/// 播放位置（Embed 沒有網址）。
fn location(source: &PlaybackSource) -> Option<&Url> {
    match source {
        PlaybackSource::Hls { url, .. } | PlaybackSource::DirectMp4 { url, .. } => Some(url),
        PlaybackSource::Embed { .. } => None,
    }
}

/// 解析嵌入頁 HTML 的播放來源（純函式，供 `resolve_sources` 與測試使用）。
fn sources_from_embed_page(page_url: &Url, body: &str) -> Vec<PlaybackSource> {
    let document = Html::parse_document(body);
    let mut media = extract_media_sources(&document);
    sort_by_height(&mut media);
    media
        .iter()
        .map(|source| playback_source(source, page_url))
        .collect()
}

// ── Adapter ────────────────────────────────────────────────────

impl SiteAdapter for TnaFlix {
    fn site(&self) -> Site {
        Site::TnaFlix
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
        // 原版 `fetch_page` 對不允許的網址回 `[]`；Rust 介面有錯誤通道，回報清楚。
        if !is_listing_url(url) {
            return Err(SiteError::UnsupportedUrl);
        }
        Ok(parse_cards(&Html::parse_document(html)))
    }

    fn page_url(&self, base: &Url, page: u32) -> Url {
        // 對照原版：搜尋／帶查詢字串用 `page` 參數，否則用路徑 `/N`。
        if page <= 1 {
            return base.clone();
        }
        if base.query().is_some() || base.path().contains("search.php") {
            return crate::set_query_param(base, "page", &page.to_string());
        }
        let path = base.path().trim_end_matches('/');
        let prefix = match path.rsplit_once('/') {
            Some((head, last)) if !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) => {
                head
            }
            _ => path,
        };
        let mut url = base.clone();
        url.set_path(&format!("{prefix}/{page}"));
        url
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        let _id = video_id(url).ok_or(SiteError::UnsupportedUrl)?;
        let document = Html::parse_document(html);

        let mut media = extract_media_sources(&document);
        sort_by_height(&mut media);
        let mut sources: Vec<PlaybackSource> = media
            .iter()
            .map(|source| playback_source(source, url))
            .collect();
        sources.extend(
            embed_entries(&document)
                .into_iter()
                .map(|(server, token)| PlaybackSource::Embed { server, token }),
        );
        if sources.is_empty() {
            return Err(SiteError::MissingField("video source"));
        }

        let title = extract_title(&document);
        Ok(VideoPage {
            url: url.clone(),
            code: canonical_code(&title),
            title,
            cover: extract_cover(&document, url),
            sources,
        })
    }

    fn resolve_sources<'a>(
        &'a self,
        client: &'a HttpClient,
        page: &'a VideoPage,
        _html: &'a str,
    ) -> SiteFuture<'a, Result<Vec<PlaybackSource>, SiteError>> {
        Box::pin(async move {
            let mut resolved: Vec<PlaybackSource> = page
                .sources
                .iter()
                .filter(|source| !matches!(source, PlaybackSource::Embed { .. }))
                .cloned()
                .collect();
            let mut servers = Vec::new();
            for source in &page.sources {
                let PlaybackSource::Embed { server, token } = source else {
                    continue;
                };
                servers.push(server.clone());
                let Ok(embed_url) = Url::parse(token) else {
                    continue;
                };
                // 只跟隨自家網域的嵌入頁（來源網址防護）。
                if !embed_url.host_str().is_some_and(is_tnaflix_host) {
                    continue;
                }
                let headers = referer_headers(&page.url);
                let Ok(downloaded) = client
                    .get_bytes_with_headers(&embed_url, None, &headers)
                    .await
                else {
                    continue;
                };
                let body = String::from_utf8_lossy(&downloaded.bytes);
                for playback in sources_from_embed_page(&page.url, &body) {
                    let duplicate = location(&playback).is_some_and(|candidate| {
                        resolved
                            .iter()
                            .filter_map(location)
                            .any(|existing| existing == candidate)
                    });
                    if !duplicate {
                        resolved.push(playback);
                    }
                }
            }
            if resolved.is_empty() {
                return Err(SiteError::Parse(format!(
                    "TnaFlix 沒有可用的播放來源（嵌入頁 {}；可能被阻擋或播放器改版）",
                    servers.join(", ")
                )));
            }
            Ok(resolved)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn page_url() -> Url {
        url("https://www.tnaflix.com/amateur-porn/test/video12345")
    }

    // ── URL 驗證 ────────────────────────────────────────────────

    #[test]
    fn validates_video_urls() {
        // 原版 test_tnaflix_validate_url 的有效網址。
        for text in [
            "https://www.tnaflix.com/amateur-porn/asian_porn_uncensored_00.59.09.973.mp4/video11893095",
            "http://tnaflix.com/hd-videos/Reinfected-libido/video4205955",
            "https://www.tnaflix.com/video9050525",
            "https://www.tnaflix.com/asian-porn/sample/video12345?from=search",
        ] {
            let id = video_id(&url(text)).unwrap();
            assert!(id.chars().all(|c| c.is_ascii_digit()), "{text}");
        }

        assert_eq!(
            video_id(&url("https://www.tnaflix.com/hd-videos/x/video4205955")).as_deref(),
            Some("4205955")
        );
        // 路徑不分大小寫；第一個 video 沒有數字時找下一個。
        assert_eq!(
            video_id(&url("https://tnaflix.com/a/VIDEO/b/Video777")).as_deref(),
            Some("777")
        );

        // 原版 test_tnaflix_validate_url 的無效網址。
        for text in [
            "https://www.tnaflix.com/featured",
            "https://www.tnaflix.com/categories",
            "https://missav.ai/dm123/en",
            // 嚴格主機：不是 tnaflix.com 的子網域。
            "https://eviltnaflix.com/x/video123",
            "https://tnaflix.com.evil.example/x/video123",
            "https://m.tnaflix.com/x/video123",
            // 非 http(s)、帶帳密或自訂埠。
            "ftp://tnaflix.com/x/video123",
            "https://user:pass@tnaflix.com/x/video123",
            "https://tnaflix.com:8443/x/video123",
            // 沒有 video<數字>。
            "https://tnaflix.com/video",
            "https://tnaflix.com/videoabc",
        ] {
            assert_eq!(video_id(&url(text)), None, "{text}");
        }
    }

    #[test]
    fn adapter_matches_video_pages() {
        assert!(TnaFlix.matches(&url("https://www.tnaflix.com/video9050525")));
        assert!(!TnaFlix.matches(&url("https://www.tnaflix.com/featured")));
        assert_eq!(TnaFlix.site(), Site::TnaFlix);
    }

    // ── 來源高度與排序 ─────────────────────────────────────────

    #[test]
    fn extracts_source_heights() {
        // 原版 test_tnaflix_extract_source_height 的 fixture。
        let html = r#"
        <video id="video-player">
          <source size="1080" src="https://sl.tnaflix.com/video-1080p_60fps.mp4" type="video/mp4"/>
          <source size="720" src="https://sl.tnaflix.com/video-720p.mp4" type="video/mp4"/>
          <source size="480" src="https://sl.tnaflix.com/video-480p.mp4" type="video/mp4"/>
          <source size="360" src="https://sl.tnaflix.com/video-360p.mp4" type="video/mp4"/>
        </video>"#;
        let document = Html::parse_document(html);
        let sources = extract_media_sources(&document);
        assert_eq!(
            sources
                .iter()
                .map(|source| source.height)
                .collect::<Vec<_>>(),
            vec![Some(1080), Some(720), Some(480), Some(360)]
        );

        // 屬性優先序 size → res → label；文字寬鬆解析。
        assert_eq!(source_height("1080", ""), Some(1080));
        assert_eq!(source_height("720p", ""), Some(720));
        assert_eq!(source_height("HD 1080", ""), Some(1080));
        // 網址後備：[-_.]<數字>p。
        assert_eq!(
            source_height("", "https://sl.tnaflix.com/video-480p.mp4"),
            Some(480)
        );
        assert_eq!(source_height("", "https://sl.tnaflix.com/video.mp4"), None);
    }

    #[test]
    fn orders_sources_by_height_and_dedupes() {
        let html = r#"
        <video id="video-player">
          <source src="https://sl.tnaflix.com/v-480p.mp4"/>
          <source size="720" src="https://sl.tnaflix.com/v-720p.mp4"/>
          <source src="https://sl.tnaflix.com/v-480p.mp4"/>
          <source src="https://sl.tnaflix.com/unknown.mp4"/>
          <source src="https://sl.tnaflix.com/v-1080p.mp4"/>
        </video>"#;
        let document = Html::parse_document(html);
        let mut sources = extract_media_sources(&document);
        sort_by_height(&mut sources);
        assert_eq!(
            sources
                .iter()
                .map(|source| source.url.as_str())
                .collect::<Vec<_>>(),
            vec![
                "https://sl.tnaflix.com/v-1080p.mp4",
                "https://sl.tnaflix.com/v-720p.mp4",
                "https://sl.tnaflix.com/v-480p.mp4",
                "https://sl.tnaflix.com/unknown.mp4",
            ]
        );
    }

    #[test]
    fn skips_unusable_source_urls() {
        let html = r#"
        <video id="video-player">
          <source src="/relative/video-720p.mp4"/>
          <source src="data:video/mp4;base64,AAAA"/>
          <source src=""/>
          <source src="https://sl.tnaflix.com/v-360p.mp4"/>
        </video>"#;
        let document = Html::parse_document(html);
        let sources = extract_media_sources(&document);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].url.as_str(), "https://sl.tnaflix.com/v-360p.mp4");
    }

    // ── 影片頁 ────────────────────────────────────────────────

    const PAGE: &str = r#"<html><head>
        <meta property="og:title" content="Test TnaFlix Video Title"/>
        <meta property="og:image" content="https://img.tnaflix.com/thumb.jpg"/>
        </head><body>
        <video id="video-player">
          <source size="1080" src="https://sl187.tnaflix.com/video-1080p.mp4" type="video/mp4"/>
          <source size="720" src="https://sl187.tnaflix.com/video-720p.mp4" type="video/mp4"/>
        </video>
        </body></html>"#;

    #[test]
    fn parses_video_page() {
        let video = page_url();
        let page = TnaFlix.parse_video_page(&video, PAGE).unwrap();
        assert_eq!(page.url, video);
        assert_eq!(page.title, "Test TnaFlix Video Title");
        assert_eq!(
            page.cover.as_ref().map(Url::as_str),
            Some("https://img.tnaflix.com/thumb.jpg")
        );
        assert_eq!(page.code, "");
        assert_eq!(page.sources.len(), 2);
        match &page.sources[0] {
            PlaybackSource::DirectMp4 { url, headers } => {
                assert_eq!(url.as_str(), "https://sl187.tnaflix.com/video-1080p.mp4");
                assert_eq!(headers, &[("Referer".to_owned(), video.to_string())]);
            }
            other => panic!("預期 MP4，得到 {other:?}"),
        }
        // 最高解析度優先。
        assert!(matches!(
            &page.sources[1],
            PlaybackSource::DirectMp4 { url, .. } if url.as_str().contains("720p")
        ));
    }

    #[test]
    fn classifies_hls_and_mp4_sources() {
        let html = r#"<html><body><video id="video-player">
          <source src="https://cdn.tnaflix.com/master.M3U8"/>
          <source src="https://cdn.tnaflix.com/v-720p.mp4"/>
        </video></body></html>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert!(page.sources.iter().any(
            |source| matches!(source, PlaybackSource::Hls { url, .. } if url.as_str().ends_with(".M3U8"))
        ));
        assert!(
            page.sources
                .iter()
                .any(|source| matches!(source, PlaybackSource::DirectMp4 { .. }))
        );
    }

    #[test]
    fn falls_back_for_titles() {
        // og:title 缺席時用 h1，並做 entity 解碼與空白壓縮。
        let html = r#"<html><body>
          <h1>  H1 &amp; 標題  </h1>
          <video src="https://cdn.tnaflix.com/v.mp4"></video>
        </body></html>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(page.title, "H1 & 標題");

        // 再退回 .video-title。
        let html = r#"<html><body>
          <div class="video-title">  影片 &amp; 標題 </div>
          <video src="https://cdn.tnaflix.com/v.mp4"></video>
        </body></html>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(page.title, "影片 & 標題");

        // 全部失敗時用預設標題。
        let html = r#"<video src="https://cdn.tnaflix.com/v.mp4"></video>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(page.title, "TnaFlix Video");
    }

    #[test]
    fn ignores_placeholder_covers() {
        // og:image 是 placeholder → 用 poster。
        let html = r#"<html><head>
          <meta property="og:image" content="https://img.tnaflix.com/placeholder.jpg"/>
          </head><body>
          <video poster="/poster.jpg"><source src="https://cdn.tnaflix.com/v.mp4"/></video>
          </body></html>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(
            page.cover.as_ref().map(Url::as_str),
            Some("https://www.tnaflix.com/poster.jpg")
        );

        // 沒有 poster → 用 twitter:image。
        let html = r#"<html><head>
          <meta property="og:image" content="https://img.tnaflix.com/placeholder.jpg"/>
          <meta name="twitter:image" content="https://img.tnaflix.com/twitter.jpg"/>
          </head><body>
          <video src="https://cdn.tnaflix.com/v.mp4"></video>
          </body></html>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(
            page.cover.as_ref().map(Url::as_str),
            Some("https://img.tnaflix.com/twitter.jpg")
        );

        // 完全沒有圖片。
        let html = r#"<video src="https://cdn.tnaflix.com/v.mp4"></video>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(page.cover, None);
    }

    #[test]
    fn extracts_code_from_title() {
        let html = r#"<html><head>
          <meta property="og:title" content="ABP-123 標題"/>
          </head><body><video src="https://cdn.tnaflix.com/v.mp4"></video></body></html>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(page.code, "abp-123");
    }

    #[test]
    fn reports_missing_sources() {
        assert_eq!(
            TnaFlix.parse_video_page(&page_url(), "<html><body></body></html>"),
            Err(SiteError::MissingField("video source"))
        );
        assert_eq!(
            TnaFlix.parse_video_page(&url("https://example.com/video1"), PAGE),
            Err(SiteError::UnsupportedUrl)
        );
    }

    // ── Embed ────────────────────────────────────────────────

    #[test]
    fn extracts_player_embeds_only() {
        let html = r#"
          <iframe src="https://www.tnaflix.com/embed/player/12345"></iframe>
          <iframe src="https://ads.example.com/banner/123"></iframe>
          <iframe src="http://www.tnaflix.com/embed/player/1"></iframe>
          <iframe src="https://www.tnaflix.com/terms"></iframe>
          <iframe src="https://www.tnaflix.com/embed/player/12345"></iframe>
        "#;
        let document = Html::parse_document(html);
        assert_eq!(
            embed_entries(&document),
            vec![(
                "www.tnaflix.com".to_owned(),
                "https://www.tnaflix.com/embed/player/12345".to_owned(),
            )]
        );
        // 無 `www` 的主機也接受。
        assert_eq!(
            embed_entry("https://tnaflix.com/player/1"),
            Some((
                "tnaflix.com".to_owned(),
                "https://tnaflix.com/player/1".to_owned(),
            ))
        );
    }

    #[test]
    fn embeds_are_sources_when_no_media_tag() {
        let html = r#"<iframe src="https://www.tnaflix.com/embed/player/12345"></iframe>"#;
        let page = TnaFlix.parse_video_page(&page_url(), html).unwrap();
        assert_eq!(
            page.sources,
            vec![PlaybackSource::Embed {
                server: "www.tnaflix.com".to_owned(),
                token: "https://www.tnaflix.com/embed/player/12345".to_owned(),
            }]
        );
    }

    #[test]
    fn parses_embed_page_sources() {
        let body = r#"<video id="player">
          <source size="720" src="https://cdn.tnaflix.com/embed-720p.mp4"/>
          <source size="1080" src="https://cdn.tnaflix.com/embed-1080p.mp4"/>
        </video>"#;
        let sources = sources_from_embed_page(&page_url(), body);
        assert_eq!(sources.len(), 2);
        match &sources[0] {
            PlaybackSource::DirectMp4 { url, headers } => {
                assert_eq!(url.as_str(), "https://cdn.tnaflix.com/embed-1080p.mp4");
                assert_eq!(headers, &[("Referer".to_owned(), page_url().to_string())]);
            }
            other => panic!("預期 MP4，得到 {other:?}"),
        }
    }

    // ── 列表頁 ────────────────────────────────────────────────

    const LISTING: &str = r#"<html><body>
    <div class="col-xs-6 col-md-4 col-lg-4 col-xl-3 mb-3">
      <a href="/amateur-porn/test-video/video12345">
        <img class="lazyload" src="/assets/img/video_cover_placeholder.jpg"
             data-src="https://img.tnaflix.com/thumb/real_12345.jpg" alt="Test Title"/>
        <span class="video-duration">12:34</span>
      </a>
    </div>
    <div class="col-xs-6">
      <a href="/asian-porn/other/video67890">
        <img data-original="//img.tnaflix.com/thumb/67890.jpg" alt="  Second &amp; Title  "/>
        <span class="thumb-icon video-duration">01:02:03</span>
      </a>
    </div>
    </body></html>"#;

    #[test]
    fn parses_listing_cards() {
        let items = TnaFlix
            .parse_listing(&url("https://www.tnaflix.com/amateur-porn"), LISTING)
            .unwrap();
        assert_eq!(items.len(), 2);

        // 連結以首頁為基準解析；data-src 優先於 placeholder 的 src。
        assert_eq!(
            items[0].url.as_str(),
            "https://www.tnaflix.com/amateur-porn/test-video/video12345"
        );
        assert_eq!(items[0].title, "Test Title");
        assert_eq!(
            items[0].cover,
            Some(url("https://img.tnaflix.com/thumb/real_12345.jpg"))
        );
        assert_eq!(items[0].duration.as_deref(), Some("12:34"));
        assert_eq!(items[0].date, None);

        // 只有 col-xs-6 的卡片也算；data-original 是第二順位；alt 做 entity 解碼。
        assert_eq!(
            items[1].url.as_str(),
            "https://www.tnaflix.com/asian-porn/other/video67890"
        );
        assert_eq!(items[1].title, "Second & Title");
        assert_eq!(
            items[1].cover,
            Some(url("https://img.tnaflix.com/thumb/67890.jpg"))
        );
        assert_eq!(items[1].duration.as_deref(), Some("01:02:03"));
    }

    #[test]
    fn listing_cards_fall_back_when_fields_missing() {
        let html = r#"
        <div class="col-xs-6">
          <a href="/hd-videos/video-abc_def"><img src="/assets/img/placeholder.svg"/></a>
        </div>
        <div class="col-xs-6"><a href="/hd-videos/no-image/video2"></a></div>
        <div class="col-xs-6"><a>沒有 href</a></div>
        <div class="col-xs-6"><a href="/tags/photo/123">不是影片</a></div>
        <div class="col-xs-6"><a href="/hd-videos/dup"><img alt="Dup"/></a></div>
        <div class="col-xs-6"><a href="/hd-videos/dup"><img alt="Dup again"/></a></div>"#;
        let items = TnaFlix
            .parse_listing(&url("https://www.tnaflix.com/hd-videos"), html)
            .unwrap();
        // 沒有 anchor、href 不含 video、重複網址的卡片都跳過。
        assert_eq!(items.len(), 3);

        // 沒有 alt → 路徑末段：`-`／`_` 換空白。
        assert_eq!(items[0].title, "video abc def");
        // `.svg` 封面被跳過。
        assert_eq!(items[0].cover, None);
        assert_eq!(items[0].duration, None);

        assert_eq!(items[1].title, "video2");
        assert_eq!(items[1].cover, None);

        // 重複網址只留第一張。
        assert_eq!(
            items[2].url.as_str(),
            "https://www.tnaflix.com/hd-videos/dup"
        );
        assert_eq!(items[2].title, "Dup");
    }

    #[test]
    fn listing_cover_prefers_lazy_attributes() {
        let html = r#"
        <div class="col-xs-6"><a href="/a/video1">
          <img src="https://img.tnaflix.com/placeholder.jpg"
               data-thumb="https://img.tnaflix.com/thumb.svg"
               data-original="https://img.tnaflix.com/original.jpg"/>
        </a></div>
        <div class="col-xs-6"><a href="/a/video2">
          <img src="/rel/cover.jpg" alt="Relative"/>
        </a></div>"#;
        let items = TnaFlix
            .parse_listing(&url("https://www.tnaflix.com/asian-porn/2"), html)
            .unwrap();
        // data-src 缺席 → data-original（data-thumb 是 .svg 被跳過；src 是 placeholder）。
        assert_eq!(
            items[0].cover,
            Some(url("https://img.tnaflix.com/original.jpg"))
        );
        // 相對封面以首頁為基準，不是列表頁。
        assert_eq!(
            items[1].cover,
            Some(url("https://www.tnaflix.com/rel/cover.jpg"))
        );
    }

    #[test]
    fn rejects_non_listing_urls() {
        let card = r#"<div class="col-xs-6"><a href="/x/video1"></a></div>"#;
        for text in [
            "https://www.tnaflix.com/",
            "https://www.tnaflix.com",
            "https://example.com/featured",
            "ftp://www.tnaflix.com/featured",
            // 嚴格主機：不是 tnaflix.com 的子網域。
            "https://eviltnaflix.com/featured",
        ] {
            let candidate = url(text);
            assert!(!TnaFlix.matches_listing(&candidate), "{text}");
            assert_eq!(
                TnaFlix.parse_listing(&candidate, card),
                Err(SiteError::UnsupportedUrl),
                "{text}"
            );
        }

        for text in [
            "https://www.tnaflix.com/featured",
            "http://tnaflix.com/asian-porn",
            "https://www.tnaflix.com/search.php?what=asian",
            // 原版 `_listing_url_allowed` 只檢查非根路徑，影片頁也算允許。
            "https://www.tnaflix.com/amateur-porn/x/video123",
        ] {
            assert!(TnaFlix.matches_listing(&url(text)), "{text}");
        }
    }

    #[test]
    fn empty_listing_is_empty() {
        for html in [
            "<html><body></body></html>",
            r#"<div class="col-xs-6">沒有連結</div>"#,
        ] {
            assert!(
                TnaFlix
                    .parse_listing(&url("https://www.tnaflix.com/featured"), html)
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
