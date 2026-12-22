//! MissAV adapter。
//!
//! 對照 `upstream/UAV-Downloader/src/uav_downloader/sites/missav.py`（UAV 版）：
//! - `enrich_missav_title`（48-89 行）
//! - `website_pattern` 與 `validate_url`（159-177 行）
//! - `get_url_infos` 的 m3u8 抽取（203-251 行）
//! - `MissAVBrowser` 的列表頁解析、空頁與動態頁判定（254-481 行）
//!
//! 差異：原版用 BeautifulSoup 當 og:title 的備援；這裡先只用正則。

use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::Regex;
use javdl_core::identity::{Site, canonical_code, url_slug};
use percent_encoding::percent_decode_str;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::packer::unpack_js_eval;
use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, VideoPage};

pub struct MissAv;

const HOSTS: &[&str] = &[
    "missav.ai",
    "www.missav.ai",
    "missav.ws",
    "www.missav.ws",
    "missav.live",
    "www.missav.live",
    "missav123.com",
    "www.missav123.com",
];

const LANGUAGE_PREFIXES: &[&str] = &["cn", "en", "ja", "ko", "ms", "th"];

// ── URL 驗證 ────────────────────────────────────────────────────

/// 對照 `validate_url`：回傳影片 slug，或 `None`。
pub fn video_slug(url: &Url) -> Option<String> {
    if url.scheme() != "https" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    if !HOSTS.contains(&url.host_str().unwrap_or("")) {
        return None;
    }
    let mut parts: Vec<&str> = url
        .path_segments()?
        .filter(|part| !part.is_empty())
        .collect();
    if parts.first().is_some_and(|part| is_dm(part)) {
        parts.remove(0);
    }
    if parts
        .first()
        .is_some_and(|part| LANGUAGE_PREFIXES.contains(part))
    {
        parts.remove(0);
    }
    if parts.len() != 1 {
        return None;
    }
    let slug = parts[0];
    let lower = slug.to_lowercase();
    let valid_shape = slug
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid_shape
        || lower == "fc2"
        || lower == "1pondo"
        || !slug.chars().any(|c| c.is_ascii_digit())
        || is_dm(slug)
    {
        return None;
    }
    Some(slug.to_owned())
}

fn is_dm(value: &str) -> bool {
    let lower = value.to_lowercase();
    lower
        .strip_prefix("dm")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

// ── 標題版本補強 ────────────────────────────────────────────────

const SUFFIX_TAGS: &[(&str, &str)] = &[
    ("-uncensored-leak", "-UNCENSORED-LEAK"),
    ("-chinese-subtitle", "-CHINESE-SUBTITLE"),
    ("-chinese-subtitles", "-CHINESE-SUBTITLE"),
    ("-english-subtitle", "-ENGLISH-SUBTITLE"),
    ("-english-subtitles", "-ENGLISH-SUBTITLE"),
    ("-reducing-mosaic", "-REDUCING-MOSAIC"),
    ("-reduced-mosaic", "-REDUCING-MOSAIC"),
];

/// 對照 `enrich_missav_title`：把版本後綴標記補進標題，避免不同版本撞名。
pub fn enrich_title(title: &str, url_or_slug: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return title.to_owned();
    }
    let raw = url_or_slug.trim();
    let slug = if raw.contains('/') || raw.contains(':') {
        match Url::parse(raw) {
            Ok(url) => {
                let path = percent_decode_str(url.path())
                    .decode_utf8_lossy()
                    .trim_end_matches('/')
                    .to_owned();
                path.rsplit('/').next().unwrap_or("").to_lowercase()
            }
            Err(_) => String::new(),
        }
    } else {
        raw.to_lowercase()
    };

    for (suffix, tag) in SUFFIX_TAGS {
        if !slug.ends_with(suffix) {
            continue;
        }
        let tag_clean = tag.trim_matches(['-', '_']).to_uppercase();
        let first_token = title
            .split_once(char::is_whitespace)
            .map(|(first, _)| first)
            .unwrap_or(title)
            .to_uppercase();
        if first_token.contains(&tag_clean) {
            return title.to_owned();
        }

        let base_code = slug[..slug.len() - suffix.len()].trim_end_matches(['-', '_']);
        let pattern = format!(r"^({})(?=\b|[\s_-]|$)", slug_pattern(base_code));
        if let Ok(regex) = Regex::new(&format!("(?i){pattern}"))
            && let Ok(Some(found)) = regex.captures(title)
            && let Some(group) = found.get(1)
        {
            let end = found.get(0).map(|whole| whole.end()).unwrap_or(group.end());
            return format!("{}{tag}{}", group.as_str().to_uppercase(), &title[end..]);
        }

        let mut parts = title.splitn(2, char::is_whitespace);
        let first = parts.next().unwrap_or("");
        if first.chars().any(|c| c.is_ascii_digit()) {
            let rest = parts
                .next()
                .map(|rest| format!(" {rest}"))
                .unwrap_or_default();
            return format!("{}{tag}{rest}", first.to_uppercase());
        }
        return format!("{}{tag} {title}", base_code.to_uppercase())
            .trim()
            .to_owned();
    }
    title.to_owned()
}

/// 把 base code 轉成 `re.escape` 後再替換 `\-`／`\_` 的等價 pattern。
fn slug_pattern(base: &str) -> String {
    base.chars()
        .map(|c| match c {
            '-' | '_' => "[-_]".to_owned(),
            c if c.is_ascii_alphanumeric() => c.to_string(),
            c => format!("\\{c}"),
        })
        .collect()
}

// ── 頁面解析 ────────────────────────────────────────────────────

static OG_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"og:title"\s+content="([^"]+)""#).expect("固定 regex"));
static OG_IMAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"og:image"\s+content="([^"]+)""#).expect("固定 regex"));
static SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<script[^>]*>(.*?)</script>").expect("固定 regex"));
static SOURCE_M3U8: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"source\s*=\s*[\\']*(https?://[^'\\;\s]+\.m3u8)").expect("固定 regex")
});
static ANY_M3U8: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(https?://[^'\\;\s]+\.m3u8)").expect("固定 regex"));

fn capture(regex: &Regex, text: &str) -> Option<String> {
    let captures = regex.captures(text).ok()??;
    Some(captures.get(1)?.as_str().to_owned())
}

fn find_m3u8(html: &str) -> Option<String> {
    for script in SCRIPT.captures_iter(html).flatten() {
        let Some(body) = script.get(1) else {
            continue;
        };
        let body = body.as_str();
        if !body.contains("eval(function") || !body.contains("m3u8") {
            continue;
        }
        let Some(unpacked) = unpack_js_eval(body) else {
            continue;
        };
        if let Some(url) = capture(&SOURCE_M3U8, &unpacked) {
            return Some(url);
        }
        if let Some(url) = capture(&ANY_M3U8, &unpacked) {
            return Some(url);
        }
    }
    None
}

// ── 列表頁 ──────────────────────────────────────────────────────

/// 站內列表類路徑的第一段（分類節點 `dmNNN` 另外判斷）。
const LISTING_SECTIONS: &[&str] = &[
    "actresses",
    "directors",
    "genres",
    "labels",
    "makers",
    "search",
    "series",
    "tags",
];

/// 對照 `_EMPTY_LISTING_RECORDS`：站方表示「查無資料」的多語訊息。
const EMPTY_LISTING_RECORDS: &[&str] = &[
    "No records",
    "未有記錄",
    "未有记录",
    "結果が見つかりません",
    "기록 없음",
    "Tiada rekod",
    "ไม่มีบันทึก",
];

/// 對照 `_SEARCH_HEADING_MARKERS`：搜尋結果頁 `<h1>` 的多語標記。
const SEARCH_HEADING_MARKERS: &[&str] = &[
    "Search result of",
    "的搜尋結果",
    "的搜寻结果",
    "の検索結果",
    "의 검색 결과",
    "Hasil carian",
    "ผลการค้นหาของ",
];

/// 分頁網址：對照 `MissAVBrowser.page_url`。
///
/// 第 1 頁（含以下）回傳原網址；其餘追加 `page=N`，已有 query 時用 `&` 串接。
pub fn page_url(base: &Url, page: u32) -> Url {
    if page <= 1 {
        return base.clone();
    }
    let mut url = base.clone();
    url.query_pairs_mut().append_pair("page", &page.to_string());
    url
}

static CARD: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.thumbnail").expect("固定 selector"));
static CARD_FALLBACK: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"div.group, article.video-item, div[class*="grid"] > div"#)
        .expect("固定 selector")
});
static CARD_LINK: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("固定 selector"));
static CARD_IMAGE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("img").expect("固定 selector"));
static CARD_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.my-2 a, div.truncate a").expect("固定 selector"));
static CARD_DURATION: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("span.absolute.bottom-1.right-1").expect("固定 selector"));
static EMPTY_MARKERS: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("body.search-no-results, section.no-results, div.no-results")
        .expect("固定 selector")
});
static EMPTY_TEXT: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.text-nord13").expect("固定 selector"));
static DYNAMIC_MARKERS: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(
        r#"[x-init*="recombee.SearchItems"], [x-show*="recommendItems.length"], template[x-for*="recommendItems"]"#,
    )
    .expect("固定 selector")
});
static FILTERS_LINK: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(r#"a[href*="/search/"][href*="filters="]"#).expect("固定 selector")
});
static H1: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h1").expect("固定 selector"));

/// 節點是否位於 `<template>` 之內（對照 `card.find_parent('template')`）。
///
/// template 的內容掛在一個 Fragment 節點底下，所以要用原始節點往上走，
/// 不能只走元素。
fn in_template(element: ElementRef<'_>) -> bool {
    let mut node = Some(*element);
    while let Some(current) = node {
        if current
            .value()
            .as_element()
            .is_some_and(|value| value.name() == "template")
        {
            return true;
        }
        node = current.parent();
    }
    false
}

/// 對照 `_is_empty_search.explicit`：節點本身與祖先都必須是可見的實際節點。
///
/// 客戶端模板裡也會有「查無資料」字樣，不能把它當成真的 0 筆。
fn is_explicit(element: ElementRef<'_>) -> bool {
    let mut node = Some(*element);
    while let Some(current) = node {
        if let Some(value) = current.value().as_element()
            && (value.name() == "template"
                || value.attr("hidden").is_some()
                || value.attr("x-show").is_some()
                || value.attr("x-if").is_some()
                || value.attr("aria-hidden") == Some("true"))
        {
            return false;
        }
        node = current.parent();
    }
    true
}

/// 文字內容：逐段 trim 後以 `separator` 串接。
///
/// 對照 BeautifulSoup 的 `get_text(separator, strip=True)`。
fn text_content(element: ElementRef<'_>, separator: &str) -> String {
    let mut parts = Vec::new();
    for piece in element.text() {
        let piece = piece.trim();
        if !piece.is_empty() {
            parts.push(piece);
        }
    }
    parts.join(separator)
}

/// 卡片內第一個可用的影片連結。
///
/// 對照 `_parse_videos` 的連結迴圈與 `_clean_usable_video_url`：
/// 略過空連結、`#`／`?` 開頭、含空白或控制字元的 href、搜尋頁，
/// 只留 https、無帳密、無自訂 port 的影片網址（去掉 query 與 fragment）。
fn card_video_url(card: ElementRef<'_>, base: &Url) -> Option<Url> {
    for link in card.select(&CARD_LINK) {
        let Some(href) = link.attr("href") else {
            continue;
        };
        if href.is_empty() || href.starts_with('#') || href.starts_with('?') {
            continue;
        }
        // urljoin/urlsplit 會靜默吃掉 tab 與換行，所以先自行擋掉。
        if href
            .chars()
            .any(|c| c.is_whitespace() || (c as u32) < 0x20 || c == '\u{7f}')
        {
            continue;
        }
        let Ok(mut resolved) = base.join(href) else {
            continue;
        };
        if resolved.path().to_ascii_lowercase().contains("/search/") {
            continue;
        }
        if resolved.scheme() != "https"
            || !resolved.username().is_empty()
            || resolved.password().is_some()
            || resolved.port().is_some()
        {
            continue;
        }
        resolved.set_query(None);
        resolved.set_fragment(None);
        if video_slug(&resolved).is_some() {
            return Some(resolved);
        }
    }
    None
}

/// 封面網址：空字串或非 http(s) 時回 `None`，相對網址以頁面為基準解析。
fn resolve_cover(base: &Url, raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let cover = base.join(raw).ok()?;
    matches!(cover.scheme(), "http" | "https").then_some(cover)
}

/// 解析單一影片卡片（對照 `_parse_videos` 的單卡流程）。
fn parse_card(card: ElementRef<'_>, base: &Url) -> Option<ListingItem> {
    if in_template(card)
        || card
            .attr("x-show")
            .unwrap_or("")
            .contains("recommendItems.length")
    {
        return None;
    }
    let url = card_video_url(card, base)?;
    let image = card.select(&CARD_IMAGE).next();
    let (cover, alt) = match image {
        Some(img) => {
            let raw = img
                .attr("data-src")
                .filter(|value| !value.is_empty())
                .or_else(|| img.attr("src"))
                .unwrap_or("");
            (
                resolve_cover(base, raw),
                img.attr("alt").unwrap_or("").to_owned(),
            )
        }
        None => (None, String::new()),
    };
    let mut title = alt;
    if let Some(title_link) = card.select(&CARD_TITLE).next() {
        let text = text_content(title_link, "");
        if !text.is_empty() {
            title = text;
        }
    }
    let title = enrich_title(&title, url.as_str());
    let duration = card
        .select(&CARD_DURATION)
        .next()
        .map(|span| text_content(span, ""))
        .filter(|text| !text.is_empty());
    Some(ListingItem {
        url,
        title,
        cover,
        duration,
        date: None,
    })
}

/// 收集頁面上的影片卡片，依網址去重（對照 `_parse_videos`）。
fn parse_cards(document: &Html, base: &Url) -> Vec<ListingItem> {
    let mut cards: Vec<ElementRef<'_>> = document.select(&CARD).collect();
    if cards.is_empty() {
        cards = document.select(&CARD_FALLBACK).collect();
    }
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for card in cards {
        let Some(item) = parse_card(card, base) else {
            continue;
        };
        if !seen.insert(item.url.clone()) {
            continue;
        }
        items.push(item);
    }
    items
}

/// 對照 `_is_empty_search`：這是「真的 0 筆」的空頁嗎？
fn is_empty_search(document: &Html, url: &Url) -> bool {
    if url.path().contains("/search/") {
        for marker in document.select(&EMPTY_MARKERS) {
            if is_explicit(marker) {
                return true;
            }
        }
    }
    // 空結果訊息不分搜尋頁或分類頁，原版也是全部檢查。
    for node in document.select(&EMPTY_TEXT) {
        let text = text_content(node, "");
        if EMPTY_LISTING_RECORDS.contains(&text.as_str()) && is_explicit(node) {
            return true;
        }
    }
    false
}

/// 對照 `_is_dynamic_search`：搜尋頁只是 JS shell（結果由前端渲染）嗎？
fn is_dynamic_search(document: &Html, url: &Url) -> bool {
    if !url.path().contains("/search/") {
        return false;
    }
    if document.select(&DYNAMIC_MARKERS).next().is_none() {
        return false;
    }
    if document.select(&FILTERS_LINK).next().is_some() {
        return true;
    }
    document
        .select(&H1)
        .next()
        .map(|heading| text_content(heading, " "))
        .is_some_and(|text| {
            SEARCH_HEADING_MARKERS
                .iter()
                .any(|marker| text.contains(marker))
        })
}

impl SiteAdapter for MissAv {
    fn site(&self) -> Site {
        Site::MissAv
    }

    fn mirror_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn matches(&self, url: &Url) -> bool {
        video_slug(url).is_some()
    }

    /// 對照 `segment_worker_cap = 4`。
    fn segment_worker_cap(&self) -> Option<usize> {
        Some(4)
    }

    fn matches_listing(&self, url: &Url) -> bool {
        if url.scheme() != "https" || !HOSTS.contains(&url.host_str().unwrap_or("")) {
            return false;
        }
        // 影片頁不是列表頁（例如 /dm1151/092014_887 或 /cn/sone-543）。
        if video_slug(url).is_some() {
            return false;
        }
        let Some(segments) = url.path_segments() else {
            return false;
        };
        let parts: Vec<&str> = segments.filter(|part| !part.is_empty()).collect();

        // 跳過分類節點 /dmNNN/ 與語言前綴；順序以站方實際網址為主，也容許顛倒。
        let mut index = 0;
        let mut routed = false;
        if parts.first().is_some_and(|part| is_dm(part)) {
            routed = true;
            index += 1;
        }
        if parts
            .get(index)
            .is_some_and(|part| LANGUAGE_PREFIXES.contains(part))
        {
            index += 1;
        }
        if !routed && parts.get(index).is_some_and(|part| is_dm(part)) {
            routed = true;
            index += 1;
        }

        if routed {
            // 分類頁：/dmNNN/<分類>；只有 /dmNNN 本身不算。
            return parts.len() > index;
        }

        parts.get(index).is_some_and(|part| {
            LISTING_SECTIONS
                .iter()
                .any(|section| section.eq_ignore_ascii_case(part))
        })
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        let title = capture(&OG_TITLE, html).ok_or(SiteError::MissingField("og:title"))?;
        let title = enrich_title(&title, url.as_str());
        let cover = capture(&OG_IMAGE, html).and_then(|image| url.join(&image).ok());
        let m3u8 = find_m3u8(html).ok_or(SiteError::MissingField("m3u8"))?;
        let host = url.host_str().unwrap_or("");
        Ok(VideoPage {
            url: url.clone(),
            title,
            cover,
            code: canonical_code(&url_slug(url.as_str())),
            sources: vec![PlaybackSource::Hls {
                url: Url::parse(&m3u8)?,
                headers: vec![
                    ("Referer".to_owned(), format!("https://{host}/")),
                    ("Origin".to_owned(), format!("https://{host}")),
                ],
            }],
        })
    }

    fn parse_listing(&self, url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
        let document = Html::parse_document(html);
        let items = parse_cards(&document, url);
        if !items.is_empty() || is_empty_search(&document, url) {
            return Ok(items);
        }
        // 只有 JS shell 的搜尋頁不是「0 筆」，而是無法靜態解析。
        if is_dynamic_search(&document, url) {
            return Err(SiteError::Parse(
                "MissAV 搜尋頁由 JavaScript 動態渲染，沒有靜態結果".to_owned(),
            ));
        }
        Err(SiteError::Parse(
            "MissAV 頁面沒有可辨識的影片列表（改版或被阻擋？）".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn validates_video_urls() {
        assert_eq!(
            video_slug(&url("https://missav.ai/sone-543")).as_deref(),
            Some("sone-543")
        );
        assert_eq!(
            video_slug(&url("https://missav.ai/cn/sone-543-chinese-subtitle")).as_deref(),
            Some("sone-543-chinese-subtitle")
        );
        assert_eq!(
            video_slug(&url("https://missav.ai/dm1151/092014_887")).as_deref(),
            Some("092014_887")
        );
        assert_eq!(
            video_slug(&url("https://www.missav.ws/en/mdhg0020/")).as_deref(),
            Some("mdhg0020")
        );

        assert_eq!(
            video_slug(&url("https://missav.ai/dm278/chinese-subtitle")),
            None
        );
        assert_eq!(video_slug(&url("https://missav.ai/dm539/new")), None);
        assert_eq!(video_slug(&url("https://missav.ai/dm541/fc2")), None);
        assert_eq!(video_slug(&url("http://missav.ai/sone-543")), None);
        assert_eq!(video_slug(&url("https://jable.tv/videos/x/")), None);
        assert_eq!(video_slug(&url("https://missav.ai/sone-543?x=1")), None);
    }

    #[test]
    fn enriches_variant_titles() {
        assert_eq!(
            enrich_title(
                "sone-543 標題",
                "https://missav.ai/sone-543-chinese-subtitle"
            ),
            "SONE-543-CHINESE-SUBTITLE 標題"
        );
        // 已經有標記就不重複加。
        assert_eq!(
            enrich_title(
                "SONE-543-CHINESE-SUBTITLE 標題",
                "sone-543-chinese-subtitle"
            ),
            "SONE-543-CHINESE-SUBTITLE 標題"
        );
    }

    #[test]
    fn parses_page_with_packed_source() {
        let html = r#"<html><head>
<meta property="og:title" content="SONE-543 標題" />
<meta property="og:image" content="https://img.example/cover.jpg" />
</head><body>
<script>eval(function(p,a,c,k,e,d){body}('source=0 1',2,2,'https://cdn.example/v.m3u8|;'.split('|')))</script>
</body></html>"#;
        let parsed = MissAv
            .parse_video_page(&url("https://missav.ai/sone-543"), html)
            .unwrap();
        assert_eq!(parsed.title, "SONE-543 標題");
        assert_eq!(
            parsed.cover.unwrap().as_str(),
            "https://img.example/cover.jpg"
        );
        assert_eq!(parsed.code, "sone-543");
        match &parsed.sources[0] {
            PlaybackSource::Hls { url, headers } => {
                assert_eq!(url.as_str(), "https://cdn.example/v.m3u8");
                assert!(headers.iter().any(|(name, _)| name == "Referer"));
            }
            other => panic!("預期 HLS，得到 {other:?}"),
        }
    }

    // ── 列表頁 ──────────────────────────────────────────────────

    const LIST_BASE: &str = "https://missav.ai/dm539/new";

    fn listing_html(body: &str) -> String {
        format!("<html><body>{body}</body></html>")
    }

    #[test]
    fn matches_listing_urls() {
        for accepted in [
            "https://missav.ai/dm539/new",
            "https://www.missav.ws/dm296/en/today-hot/",
            "https://missav.live/cn/search/sone-543",
            "https://missav123.com/actresses/Yua%20Mikami",
            "https://missav.ai/tags/chinese-subtitle",
            "https://missav.ai/makers/s1",
            "https://missav.ai/genres/drama",
        ] {
            assert!(MissAv.matches_listing(&url(accepted)), "應接受 {accepted}");
        }
        for rejected in [
            // 影片頁
            "https://missav.ai/sone-543",
            "https://missav.ai/cn/sone-543-chinese-subtitle",
            "https://missav.ai/dm1151/092014_887",
            // 只有分類節點、首頁、非站內頁面、http
            "https://missav.ai/dm278",
            "https://missav.ai/",
            "https://missav.ai/api/list",
            "https://jable.tv/videos/abc-123/",
            "http://missav.ai/dm539/new",
        ] {
            assert!(!MissAv.matches_listing(&url(rejected)), "應拒絕 {rejected}");
        }
    }

    #[test]
    fn builds_page_urls() {
        let base = url("https://missav.ai/dm539/new");
        assert_eq!(page_url(&base, 1).as_str(), "https://missav.ai/dm539/new");
        assert_eq!(page_url(&base, 0).as_str(), "https://missav.ai/dm539/new");
        assert_eq!(
            page_url(&base, 2).as_str(),
            "https://missav.ai/dm539/new?page=2"
        );

        let with_query = url("https://missav.ai/search/sone?filters=abc");
        assert_eq!(
            page_url(&with_query, 3).as_str(),
            "https://missav.ai/search/sone?filters=abc&page=3"
        );
    }

    #[test]
    fn parses_listing_cards() {
        let html = listing_html(
            r#"
<div class="grid gap-4">
  <div class="thumbnail">
    <a href="/sone-543-chinese-subtitle">
      <img data-src="https://img.example/sone-543.jpg" alt="alt 標題">
    </a>
    <div class="my-2"><a href="/sone-543-chinese-subtitle">SONE-543 標題</a></div>
    <span class="absolute bottom-1 right-1">2:05:33</span>
  </div>
  <div class="thumbnail">
    <a href="https://missav.ai/mdhg0020"><img src="/cover/mdhg0020.jpg" alt="MDHG-0020"></a>
    <span class="absolute bottom-1 right-1">45:10</span>
  </div>
</div>"#,
        );
        let items = MissAv.parse_listing(&url(LIST_BASE), &html).unwrap();
        assert_eq!(items.len(), 2);

        assert_eq!(
            items[0].url.as_str(),
            "https://missav.ai/sone-543-chinese-subtitle"
        );
        assert_eq!(items[0].title, "SONE-543-CHINESE-SUBTITLE 標題");
        assert_eq!(
            items[0].cover.as_ref().map(Url::as_str),
            Some("https://img.example/sone-543.jpg")
        );
        assert_eq!(items[0].duration.as_deref(), Some("2:05:33"));
        assert_eq!(items[0].date, None);

        assert_eq!(items[1].url.as_str(), "https://missav.ai/mdhg0020");
        assert_eq!(items[1].title, "MDHG-0020");
        assert_eq!(
            items[1].cover.as_ref().map(Url::as_str),
            Some("https://missav.ai/cover/mdhg0020.jpg")
        );
        assert_eq!(items[1].duration.as_deref(), Some("45:10"));
    }

    #[test]
    fn skips_template_dynamic_cards_and_duplicates() {
        let html = listing_html(
            r#"
<template>
  <div class="thumbnail"><a href="/template-001"><img src="/a.jpg"></a></div>
</template>
<div class="thumbnail" x-show="recommendItems.length > 0">
  <a href="/recommend-001"><img src="/b.jpg"></a>
</div>
<div class="thumbnail"><a href="/sone-543"><img src="/c.jpg" alt="第一張"></a></div>
<div class="thumbnail"><a href="/sone-543?from=list"><img src="/d.jpg" alt="重複"></a></div>"#,
        );
        let items = MissAv.parse_listing(&url(LIST_BASE), &html).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://missav.ai/sone-543");
        assert_eq!(items[0].title, "第一張");
    }

    #[test]
    fn falls_back_to_alternate_card_selectors() {
        let html = listing_html(
            r#"
<article class="video-item">
  <a href="/abc-123"><img src="https://img.example/abc.jpg" alt="ABC-123"></a>
</article>"#,
        );
        let items = MissAv.parse_listing(&url(LIST_BASE), &html).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://missav.ai/abc-123");
        assert_eq!(items[0].title, "ABC-123");
    }

    #[test]
    fn handles_missing_cover_and_unusable_links() {
        let html = listing_html(
            r##"
<div class="thumbnail">
  <a href="#">錨點</a>
  <a href="?page=2">查詢字串</a>
  <a href="/search/sone">搜尋頁</a>
  <a href="/bad	slug">含 tab</a>
  <a href="/sone-543">文字標題</a>
</div>"##,
        );
        let items = MissAv.parse_listing(&url(LIST_BASE), &html).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://missav.ai/sone-543");
        assert_eq!(items[0].title, "");
        assert_eq!(items[0].cover, None);
        assert_eq!(items[0].duration, None);
    }

    #[test]
    fn empty_search_is_not_an_error() {
        let html = listing_html(
            r#"<h1>Search result of "xyz"</h1><div class="text-nord13">No records</div>"#,
        );
        let items = MissAv
            .parse_listing(&url("https://missav.ai/search/xyz"), &html)
            .unwrap();
        assert!(items.is_empty());

        let html = listing_html(r#"<div class="no-results">沒有結果</div>"#);
        let items = MissAv
            .parse_listing(&url("https://missav.ai/search/xyz"), &html)
            .unwrap();
        assert!(items.is_empty());
    }

    #[test]
    fn dynamic_search_shell_is_a_parse_error() {
        let html = listing_html(
            r#"
<h1>Search result of "xyz"</h1>
<div x-init="recombee.SearchItems('xyz')"></div>"#,
        );
        let error = MissAv
            .parse_listing(&url("https://missav.ai/search/xyz"), &html)
            .unwrap_err();
        assert!(matches!(error, SiteError::Parse(_)), "得到 {error:?}");

        // 有 filters 連結時，不靠 h1 也能判定是動態頁。
        let html = listing_html(
            r#"
<div x-show="recommendItems.length > 0"></div>
<a href="/search/xyz?filters=actress">篩選</a>"#,
        );
        let error = MissAv
            .parse_listing(&url("https://missav.ai/search/xyz"), &html)
            .unwrap_err();
        assert!(matches!(error, SiteError::Parse(_)), "得到 {error:?}");
    }

    #[test]
    fn template_empty_message_is_not_trusted() {
        // 空結果字樣在 template 裡 = 還沒渲染，不能當成真的 0 筆。
        let html = listing_html(
            r#"
<h1>Search result of "xyz"</h1>
<template><div class="text-nord13">No records</div></template>
<div x-init="recombee.SearchItems('xyz')"></div>"#,
        );
        let error = MissAv
            .parse_listing(&url("https://missav.ai/search/xyz"), &html)
            .unwrap_err();
        assert!(matches!(error, SiteError::Parse(_)), "得到 {error:?}");
    }

    #[test]
    fn unrecognized_page_is_a_parse_error() {
        let html = listing_html("<p>hello</p>");
        let error = MissAv.parse_listing(&url(LIST_BASE), &html).unwrap_err();
        assert!(matches!(error, SiteError::Parse(_)), "得到 {error:?}");
    }
}
