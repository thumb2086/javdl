//! 91Porn adapter。
//!
//! 對照：
//! - `upstream/FetchJAV_Public/M3U8Sites/Site91Porn.py`
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/legacy/sites_91porn.py`
//!
//! 兩份 Python 原版共用 `SiteCCCDNXYZ`（基底 `M3U8Crawler`），91Porn 專屬的只有：
//! - 影片頁網址：`https://www.91porn.best/<數字>.html`（`website_dirname_pattern`，`re.I`）。
//! - 抓頁面用 cloudscraper，會被 Cloudflare 驗證（cf_clearance）。
//! - 標題：`meta[name=keywords]` 的第一個逗號分隔項目。
//! - 封面：頁面 `thumbnail` 圖檔路徑，主機改寫成 `https://p.<port>.cccdn.xyz`。
//! - 播放來源：封面網址的 `t.jpg` 換成 `v.m3u8`。
//! - m3u8 只帶預設 User-Agent，沒有 Referer（`SiteCCCDNXYZ` 不設 `_extra_headers`）。
//!
//! 移植差異：
//! - 原版用貪婪正則取 `thumbnail` 之後的引號內容；這裡取第一個像圖檔網址的值，
//!   比較不受壓縮 HTML 的後續內容影響。
//! - 原版只有 meta keywords 當標題；這裡加上 og:title、h1、title 備援。
//! - 除了 `t.jpg` → `v.m3u8`，也會掃描頁面上的 m3u8／mp4（含相對路徑與 packer
//!   靜態解包結果），以及同站 iframe 播放器（`Embed`，由 `resolve_sources` 再抓）。
//! - 番號以 `canonical_code` 從標題抽取；原版沒有番號欄位，抽不到時為空字串。
//! - 不執行遠端 JavaScript；`strencode` 混淆的播放位址會明確回報。
//!
//! Cloudflare：`parse_video_page` 只做字串處理；被驗證的頁面由呼叫端先用
//! `HttpClient::set_cookie_override("www.91porn.best", …)` 提供 clearance。
//!
//! 列表頁（`matches_listing`／`parse_listing`）：
//! Python 原版沒有 91Porn 列表頁方法（`M3U8Crawler` 是下載器；全庫唯一的列表類別
//! 是 JableTV 的 `JableTVList`，只取連結／標題／縮圖），所以這裡依 91porn.best 的
//! 實際 HTML（Wayback 2022、2025 首頁快照）移植：
//! - 卡片：`div#videos div.card`；91porn.com 經典版面 `div.videos-text-align` 為備援。
//! - 網址：卡片內第一個通過 `video_id` 的連結（`/<數字>.html`）。
//! - 標題：`div.lines a` → `span.video-title` → `div.video-title` → `img[alt]`。
//! - 封面：`img[data-src]` 優先（lazy load 的 `src` 常是佔位圖），其次 `src`。
//! - 片長：`div.imagelabel-bottom-left span.badge`、`span.duration`。
//! - 日期：`<time datetime>` 或卡片文字裡的 `Added:`（經典版面才有）。

use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::Regex;
use html_escape::decode_html_entities;
use javdl_core::identity::{Site, canonical_code};
use javdl_http::HttpClient;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::packer::unpack_js_eval;
use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, SiteFuture, VideoPage};

pub struct Porn91;

/// 對照原版 `website_pattern`／`website_dirname_pattern` 的 `www.91porn.best`。
///
/// 原版（FetchJAV 的 `config.MIRRORS`、UAV 的設定）都沒有 91Porn 鏡像項目，
/// 所以這裡只接受原版寫死的主機。
const HOSTS: &[&str] = &["www.91porn.best"];

/// 站點基底網域：用來判斷同站 iframe（Embed）。
const BASE_DOMAIN: &str = "91porn.best";

/// `Embed` 的 server 名稱；`token` 是 iframe 的絕對網址。
const EMBED_SERVER: &str = "91porn-iframe";

/// 常見的圖檔副檔名：`thumbnail` 之後的引號值用它判斷是不是封面。
const IMAGE_EXTENSIONS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".gif"];

// ── URL 驗證 ────────────────────────────────────────────────────

/// 對照 `website_dirname_pattern`：`https://www.91porn.best/<數字>.html`。
///
/// 原版用 `re.match(..., flags=re.I)`，所以主機與 `.html` 大小寫不敏感；
/// query、fragment、結尾斜線都不接受（pattern 以 `$` 結尾）。
pub fn video_id(url: &Url) -> Option<String> {
    if url.scheme() != "https"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !HOSTS.contains(&url.host_str().unwrap_or(""))
    {
        return None;
    }
    let file = url.path().strip_prefix('/')?;
    if file.contains('/') {
        return None;
    }
    // re.I：`.HTML` 也算。
    let lower = file.to_ascii_lowercase();
    let id = lower.strip_suffix(".html")?;
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(id.to_owned())
}

/// 網址是否屬於 91Porn 站群（含子網域）。
fn same_site(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    host.strip_suffix(BASE_DOMAIN)
        .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
}

// ── 選擇器與正則 ────────────────────────────────────────────────

static META: LazyLock<Selector> = LazyLock::new(|| Selector::parse("meta").expect("固定 selector"));
static H1: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h1").expect("固定 selector"));
static TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("title").expect("固定 selector"));
static IFRAME: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("iframe[src]").expect("固定 selector"));
static MEDIA: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("video[src], source[src]").expect("固定 selector"));

/// 對照 `re.search(r'://p.+/')`：從 `p.<label>.<…>` 取出 `<label>`。
static P_HOST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"://p\.([^./]+)").expect("固定 regex"));

/// 頁面上的絕對網址（含協定相對 `//host/...`）。
///
/// 排除 `|`：packer 的字典會把網址片段用 `|` 串起來，不能把它們當成一條網址。
static URL_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:https?:)?//[^\s"'<>\\|]+"#).expect("固定 regex"));

/// JavaScript 裡的媒體位址（允許相對路徑）。
static MEDIA_ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:video_url|video_src|videourl|videosrc|source|src|file|url)\s*[:=]\s*["']([^"']+?\.(?:m3u8|mp4)(?:\?[^"']*)?)["']"#,
    )
    .expect("固定 regex")
});

static SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<script[^>]*>(.*?)</script>").expect("固定 regex"));

// ── 標題與中繼資料 ─────────────────────────────────────────────

/// 讀取 `<meta>` 的 `content`；`name`、`property`、`itemprop` 都認。
fn meta_content(document: &Html, key: &str) -> Option<String> {
    for meta in document.select(&META) {
        let value = meta.value();
        let name = value
            .attr("name")
            .or_else(|| value.attr("property"))
            .or_else(|| value.attr("itemprop"))
            .unwrap_or("");
        if !name.eq_ignore_ascii_case(key) {
            continue;
        }
        let Some(content) = value.attr("content") else {
            continue;
        };
        let content = content.trim();
        if !content.is_empty() {
            return Some(content.to_owned());
        }
    }
    None
}

fn first_text(document: &Html, selector: &Selector) -> Option<String> {
    let element = document.select(selector).next()?;
    let text = element.text().collect::<String>().trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// 對照原版：`meta[name=keywords]` 的第一個逗號分隔項目。
///
/// 原版沒有備援；og:title、h1、title 是移植時加的。
fn extract_title(document: &Html) -> Option<String> {
    if let Some(keywords) = meta_content(document, "keywords")
        && let Some(first) = keywords.split(',').next()
    {
        let first = first.trim();
        if !first.is_empty() {
            return Some(first.to_owned());
        }
    }
    meta_content(document, "og:title")
        .or_else(|| first_text(document, &H1))
        .or_else(|| first_text(document, &TITLE))
}

// ── 封面與播放來源 ─────────────────────────────────────────────

/// 還原網址裡常見的跳脫：`\/`、`\uXXXX`、`\xXX` 與 HTML 的 `&amp;`。
fn unescape_urls(text: &str) -> String {
    text.replace("\\/", "/")
        .replace("\\u002F", "/")
        .replace("\\u002f", "/")
        .replace("\\u0026", "&")
        .replace("\\u003D", "=")
        .replace("\\u003d", "=")
        .replace("\\u003F", "?")
        .replace("\\u003f", "?")
        .replace("\\x2F", "/")
        .replace("\\x2f", "/")
        .replace("\\x26", "&")
        .replace("&amp;", "&")
}

/// 對照原版的 `thumbnail` 擷取：`re.search(r'thumbnail.+"')` 之後取 `split('"')[2]`。
///
/// marker 通常結束在屬性值的引號內（`id="video_thumbnail"`），所以下一個引號是
/// 收尾、再下一段才是屬性值。這裡依序檢查每個引號段，取第一個像圖檔網址的值，
/// 比原版固定取第 2 段更不容易被壓縮 HTML 影響。
fn thumbnail_value(html: &str) -> Option<String> {
    let start = html.find("thumbnail")?;
    let rest = &html[start..];
    // 雙引號是 HTML 屬性慣例；找不到時再試單引號。
    quoted_segments(rest, '"').or_else(|| quoted_segments(rest, '\''))
}

/// 掃描引號段（從 marker 之後開始），回傳第一個像圖檔網址的值。
fn quoted_segments(text: &str, quote: char) -> Option<String> {
    let mut fallback = None;
    for segment in text.split(quote).skip(1) {
        // 原版：`re.sub(r'\\', '', ...)`，先去反斜線再判斷。
        let cleaned = decode_html_entities(&segment.replace('\\', "")).into_owned();
        let value = cleaned.trim();
        if !(value.starts_with("http://")
            || value.starts_with("https://")
            || value.starts_with('/'))
        {
            continue;
        }
        let path = value
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if IMAGE_EXTENSIONS.iter().any(|ext| path.ends_with(ext)) {
            return Some(value.to_owned());
        }
        if fallback.is_none() {
            fallback = Some(value.to_owned());
        }
    }
    fallback
}

/// 對照 `re.search(r'://p.+/')` 後的 `split('.')[1]`。
fn cccdn_port(html: &str) -> Option<String> {
    let captures = P_HOST.captures(html).ok()??;
    Some(captures.get(1)?.as_str().to_owned())
}

/// 依原版把縮圖路徑掛到 `https://p.<port>.cccdn.xyz`；不是站內相對路徑時只做一般解析。
fn build_image_url(page: &Url, thumbnail: &str, port: Option<&str>) -> Option<Url> {
    let relative_path = if let Some(path) = thumbnail.strip_prefix('/') {
        // `//host/...` 是協定相對網址，不是站內路徑。
        (!path.starts_with('/')).then(|| format!("/{path}"))
    } else if !thumbnail.contains("://") {
        Some(format!("/{thumbnail}"))
    } else {
        None
    };
    if let (Some(port), Some(path)) = (port, relative_path)
        && let Ok(url) = Url::parse(&format!("https://p.{port}.cccdn.xyz{path}"))
    {
        return Some(url);
    }
    page.join(thumbnail).ok()
}

/// 對照原版 `re.sub('t.jpg', 'v.m3u8', imageUrl)`；沒有 `t.jpg` 時不產生來源。
fn hls_from_cover(cover: &Url) -> Option<Url> {
    let text = cover.as_str();
    if !text.contains("t.jpg") {
        return None;
    }
    Url::parse(&text.replace("t.jpg", "v.m3u8")).ok()
}

/// 去掉網址尾端常見的程式碼標點（`);`、`,` 等）。
fn trim_token(token: &str) -> &str {
    token.trim_end_matches([')', ';', ',', '}', ']'])
}

/// 把一條位址分類成 HLS／MP4；其他一律忽略。
fn source_from_url(raw: &str, base: &Url, headers: &[(String, String)]) -> Option<PlaybackSource> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let url = match Url::parse(raw) {
        Ok(url) => url,
        Err(_) => base.join(raw).ok()?,
    };
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let path = url.path().to_ascii_lowercase();
    if path.ends_with(".m3u8") {
        return Some(PlaybackSource::Hls {
            url,
            headers: headers.to_vec(),
        });
    }
    if path.ends_with(".mp4") {
        return Some(PlaybackSource::DirectMp4 {
            url,
            headers: headers.to_vec(),
        });
    }
    None
}

fn location(source: &PlaybackSource) -> Option<&Url> {
    match source {
        PlaybackSource::Hls { url, .. } | PlaybackSource::DirectMp4 { url, .. } => Some(url),
        PlaybackSource::Embed { .. } => None,
    }
}

/// 依位址去重後加入（Embed 以 server＋token 去重）。
fn push_source(sources: &mut Vec<PlaybackSource>, source: PlaybackSource) {
    let duplicate = sources.iter().any(|existing| match (existing, &source) {
        (
            PlaybackSource::Embed {
                server: left,
                token: left_token,
            },
            PlaybackSource::Embed {
                server: right,
                token: right_token,
            },
        ) => left == right && left_token == right_token,
        _ => match (location(existing), location(&source)) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        },
    });
    if !duplicate {
        sources.push(source);
    }
}

/// 掃描一段文字裡的網址與 JS 媒體指派，分類後去重加入。
fn scan_text(page: &Url, text: &str, sources: &mut Vec<PlaybackSource>) {
    for token in URL_TOKEN.find_iter(text).flatten() {
        if let Some(source) = source_from_url(trim_token(token.as_str()), page, &[]) {
            push_source(sources, source);
        }
    }
    for captures in MEDIA_ASSIGN.captures_iter(text).flatten() {
        let Some(value) = captures.get(1) else {
            continue;
        };
        if let Some(source) = source_from_url(value.as_str(), page, &[]) {
            push_source(sources, source);
        }
    }
}

/// 收集頁面上的 HLS／MP4／Embed 來源。
fn collect_sources(page: &Url, html: &str) -> Vec<PlaybackSource> {
    let normalized = unescape_urls(html);
    let mut sources = Vec::new();

    // 1. 原版：thumbnail → cccdn → `t.jpg` 換 `v.m3u8`。
    let thumbnail = thumbnail_value(html);
    let port = cccdn_port(html);
    if let Some(cover) = thumbnail
        .as_deref()
        .and_then(|raw| build_image_url(page, raw, port.as_deref()))
        && let Some(hls) = hls_from_cover(&cover)
    {
        push_source(
            &mut sources,
            PlaybackSource::Hls {
                url: hls,
                // 原版不帶 Referer。
                headers: Vec::new(),
            },
        );
    }

    // 2. 頁面上出現的網址與 JS 指派（含相對路徑）。
    scan_text(page, &normalized, &mut sources);

    // 3. `<video src>`／`<source src>`（可能是相對路徑）。
    let document = Html::parse_document(html);
    for media in document.select(&MEDIA) {
        let Some(src) = media.value().attr("src") else {
            continue;
        };
        if let Some(source) = source_from_url(src.trim(), page, &[]) {
            push_source(&mut sources, source);
        }
    }

    // 4. packer 靜態解包後再掃一次（不執行 JavaScript）。
    for script in SCRIPT.captures_iter(html).flatten() {
        let Some(body) = script.get(1) else {
            continue;
        };
        let body = body.as_str();
        if !body.contains("eval(function") {
            continue;
        }
        let Some(unpacked) = unpack_js_eval(body) else {
            continue;
        };
        scan_text(page, &unescape_urls(&unpacked), &mut sources);
    }

    // 5. 同站 iframe 播放器：先標成 Embed，交給 resolve_sources。
    for embed in iframe_embeds(page, html) {
        push_source(&mut sources, embed);
    }

    sources
}

/// 同站 iframe → `Embed`；外部 iframe 多半是廣告，不碰。
fn iframe_embeds(page: &Url, html: &str) -> Vec<PlaybackSource> {
    let document = Html::parse_document(html);
    let mut embeds = Vec::new();
    for frame in document.select(&IFRAME) {
        let Some(src) = frame.value().attr("src") else {
            continue;
        };
        let Ok(absolute) = page.join(src.trim()) else {
            continue;
        };
        if !matches!(absolute.scheme(), "http" | "https")
            || !same_site(&absolute)
            || absolute == *page
        {
            continue;
        }
        embeds.push(PlaybackSource::Embed {
            server: EMBED_SERVER.to_owned(),
            token: absolute.to_string(),
        });
    }
    embeds
}

/// 補上 Referer（不覆蓋已存在的）。
fn ensure_referer(headers: &mut Vec<(String, String)>, referer: &Url) {
    if headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("referer"))
    {
        return;
    }
    headers.push(("Referer".to_owned(), referer.to_string()));
}

// ── 列表頁 ─────────────────────────────────────────────────────

/// 列表頁判斷時視為「不是頁面」的靜態資源副檔名。
const ASSET_EXTENSIONS: &[&str] = &[
    ".css", ".js", ".json", ".xml", ".txt", ".ico", ".png", ".jpg", ".jpeg", ".gif", ".webp",
    ".avif", ".svg", ".woff", ".woff2", ".ttf", ".mp4", ".m3u8",
];

/// 站內列表頁：首頁與各種查詢頁（`/?page=2`、`/?sort=hits`、`/?q=…`、`/zh-hans`、
/// `/pages/…`、`/website/list?type=…`）。
///
/// 影片頁（`/<數字>.html` 與舊式 `/view_video.php?viewkey=…`）、靜態資源與
/// 非 `www.91porn.best` 的網址都不算。query／fragment 不影響頁面身分。
fn listing_url(url: &Url) -> bool {
    if url.scheme() != "https"
        || !HOSTS.contains(&url.host_str().unwrap_or(""))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let path = url.path().to_ascii_lowercase();
    if video_id(url).is_some() || path.contains("view_video") {
        return false;
    }
    !ASSET_EXTENSIONS
        .iter()
        .any(|&extension| path.ends_with(extension))
}

static VIDEOS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div#videos").expect("固定 selector"));
/// 91porn.best 的卡片（`div#videos div.card`）＋ 91porn.com 經典版面備援。
static CARD: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("div#videos div.card, div.videos-text-align").expect("固定 selector")
});
static CARD_LINK: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("固定 selector"));
static CARD_TITLE: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("div.lines a, span.video-title, div.video-title").expect("固定 selector")
});
static CARD_IMAGE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("img").expect("固定 selector"));
static CARD_DURATION: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("div.imagelabel-bottom-left span.badge, span.duration").expect("固定 selector")
});
static CARD_TIME: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("time").expect("固定 selector"));

/// 經典版面的 `Added:` 日期（`<span class="info">Added:</span> 2 d <br>`）。
static ADDED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Added:\s*(.+?)\s*(?:From:|Views:|Favorites:|Comments:|Point:|$)")
        .expect("固定 regex")
});

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn element_text(element: ElementRef<'_>) -> String {
    collapse_whitespace(&element.text().collect::<String>())
}

/// lazy load 的佔位圖（`/imgdef/noimage.webp` 等）不是封面。
fn is_placeholder_image(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("noimage") || lower.contains("placeholder")
}

/// 封面：`data-src` 優先，其次 `src`；佔位圖與非 http(s) 網址回 `None`。
fn cover_url(base: &Url, image: ElementRef<'_>) -> Option<Url> {
    let value = image.value();
    let raw = value
        .attr("data-src")
        .map(str::trim)
        .filter(|text| !text.is_empty() && !is_placeholder_image(text))
        .or_else(|| {
            value
                .attr("src")
                .map(str::trim)
                .filter(|text| !text.is_empty() && !is_placeholder_image(text))
        })?;
    let mut cover = base.join(raw).ok()?;
    if !matches!(cover.scheme(), "http" | "https") {
        return None;
    }
    // 站方的 lazy 圖常帶空的 `?`（`...avif?`）；清掉讓網址乾淨。
    if cover.query() == Some("") {
        cover.set_query(None);
    }
    Some(cover)
}

/// 日期：`<time datetime>` 優先，其次卡片文字裡的 `Added:`。
fn added_date(card: ElementRef<'_>) -> Option<String> {
    if let Some(time) = card.select(&CARD_TIME).next() {
        if let Some(datetime) = time
            .value()
            .attr("datetime")
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            return Some(datetime.to_owned());
        }
        let text = element_text(time);
        if !text.is_empty() {
            return Some(text);
        }
    }
    let text = element_text(card);
    let captures = ADDED.captures(&text).ok()??;
    let value = captures.get(1)?.as_str().trim();
    (!value.is_empty()).then_some(value.to_owned())
}

/// 解析單張卡片；沒有可用影片連結的卡片回 `None`。
fn parse_card(card: ElementRef<'_>, base: &Url) -> Option<ListingItem> {
    let mut link = None;
    for candidate in card.select(&CARD_LINK) {
        let Some(href) = candidate.value().attr("href") else {
            continue;
        };
        let Ok(resolved) = base.join(href.trim()) else {
            continue;
        };
        if video_id(&resolved).is_some() {
            link = Some((resolved, candidate));
            break;
        }
    }
    let (url, anchor) = link?;

    let title = card
        .select(&CARD_TITLE)
        .next()
        .map(element_text)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            card.select(&CARD_IMAGE)
                .next()
                .and_then(|image| image.value().attr("alt"))
                .map(collapse_whitespace)
                .filter(|text| !text.is_empty())
        })
        .or_else(|| {
            let text = element_text(anchor);
            (!text.is_empty()).then_some(text)
        })
        .unwrap_or_default();
    let cover = card
        .select(&CARD_IMAGE)
        .next()
        .and_then(|image| cover_url(base, image));
    let duration = card
        .select(&CARD_DURATION)
        .next()
        .map(element_text)
        .filter(|text| !text.is_empty());
    Some(ListingItem {
        url,
        title,
        cover,
        duration,
        date: added_date(card),
    })
}

/// 收集卡片並依網址去重；有影片區塊但 0 筆是合法的空頁。
fn listing_items(base: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
    let document = Html::parse_document(html);
    let cards: Vec<ElementRef<'_>> = document.select(&CARD).collect();
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for card in &cards {
        let Some(item) = parse_card(*card, base) else {
            continue;
        };
        if seen.insert(item.url.clone()) {
            items.push(item);
        }
    }
    if !items.is_empty() {
        return Ok(items);
    }
    if !cards.is_empty() {
        return Err(SiteError::Parse(
            "91Porn 列表卡片缺少可用的影片連結".to_owned(),
        ));
    }
    // 站方確實給了影片區塊，只是沒有影片（例如搜尋 0 筆）。
    if document.select(&VIDEOS).next().is_some() {
        return Ok(Vec::new());
    }
    Err(SiteError::Parse(
        "91Porn 頁面沒有可辨識的影片列表（改版或被阻擋？）".to_owned(),
    ))
}

// ── Adapter ───────────────────────────────────────────────────

impl SiteAdapter for Porn91 {
    fn site(&self) -> Site {
        Site::Porn91
    }

    fn mirror_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    fn matches_listing(&self, url: &Url) -> bool {
        listing_url(url)
    }

    fn parse_listing(&self, url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
        if !listing_url(url) {
            return Err(SiteError::UnsupportedUrl);
        }
        listing_items(url, html)
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        if video_id(url).is_none() {
            return Err(SiteError::UnsupportedUrl);
        }
        let document = Html::parse_document(html);
        let title = extract_title(&document).ok_or(SiteError::MissingField("title"))?;

        let thumbnail = thumbnail_value(html);
        let port = cccdn_port(html);
        let cover = thumbnail
            .as_deref()
            .and_then(|raw| build_image_url(url, raw, port.as_deref()))
            .or_else(|| {
                meta_content(&document, "og:image")
                    .and_then(|raw| url.join(raw.trim()).ok())
                    .filter(|cover| matches!(cover.scheme(), "http" | "https"))
            });

        let sources = collect_sources(url, html);
        if sources.is_empty() {
            if html.contains("strencode") {
                return Err(SiteError::Parse(
                    "91Porn 的播放位址由 strencode JavaScript 混淆，本 adapter 不執行遠端 JavaScript"
                        .to_owned(),
                ));
            }
            return Err(SiteError::MissingField("播放來源"));
        }

        let code = canonical_code(&title);
        Ok(VideoPage {
            url: url.clone(),
            title,
            cover,
            code,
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
            let mut embed_count = 0_usize;
            for source in &page.sources {
                let PlaybackSource::Embed { server, token } = source else {
                    continue;
                };
                if server != EMBED_SERVER {
                    continue;
                }
                embed_count += 1;
                let Ok(embed_url) = Url::parse(token) else {
                    continue;
                };
                let Ok(downloaded) = client.get_bytes(&embed_url, None).await else {
                    continue;
                };
                let html = String::from_utf8_lossy(&downloaded.bytes);
                for extra in collect_sources(&downloaded.final_url, &html) {
                    let extra = match extra {
                        PlaybackSource::Hls { url, mut headers } => {
                            ensure_referer(&mut headers, &downloaded.final_url);
                            PlaybackSource::Hls { url, headers }
                        }
                        PlaybackSource::DirectMp4 { url, mut headers } => {
                            ensure_referer(&mut headers, &downloaded.final_url);
                            PlaybackSource::DirectMp4 { url, headers }
                        }
                        // 不再串接第二層 Embed，避免無限展開。
                        PlaybackSource::Embed { .. } => continue,
                    };
                    push_source(&mut resolved, extra);
                }
            }
            if resolved.is_empty() {
                return Err(SiteError::Parse(if embed_count > 0 {
                    "此影片目前無可用下載來源（Embed 播放器解析失敗、存取受限或改版）".to_owned()
                } else {
                    "此影片目前無可用下載來源".to_owned()
                }));
            }
            Ok(resolved)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).expect("固定測試網址")
    }

    fn video_url() -> Url {
        url("https://www.91porn.best/123456.html")
    }

    fn hls_urls(sources: &[PlaybackSource]) -> Vec<&str> {
        sources
            .iter()
            .filter_map(|source| match source {
                PlaybackSource::Hls { url, .. } => Some(url.as_str()),
                _ => None,
            })
            .collect()
    }

    // ── URL 驗證 ──────────────────────────────────────────────

    #[test]
    fn validates_video_urls() {
        let adapter = Porn91;
        assert_eq!(adapter.site(), Site::Porn91);
        assert!(adapter.matches(&video_url()));
        // re.I：主機由 Url 正規化，`.HTML` 也接受。
        assert!(adapter.matches(&url("HTTPS://WWW.91PORN.BEST/123456.HTML")));
        assert_eq!(video_id(&video_url()).as_deref(), Some("123456"));

        for rejected in [
            "http://www.91porn.best/123456.html",
            "https://91porn.best/123456.html",
            "https://www.91porn.com/123456.html",
            "https://www.91porn.best.evil.example/123456.html",
            "https://www.91porn.best/abc.html",
            "https://www.91porn.best/123456.html?x=1",
            "https://www.91porn.best/123456.html#top",
            "https://www.91porn.best/123456.html/",
            "https://www.91porn.best/123456",
            "https://www.91porn.best/",
            "https://www.91porn.best/12/34.html",
            "https://example.com/123456.html",
        ] {
            assert!(!adapter.matches(&url(rejected)), "應拒絕 {rejected}");
        }
    }

    // ── 影片頁解析 ────────────────────────────────────────────

    const CLASSIC_PAGE: &str = r#"<html><head>
<meta name="keywords" content="測試標題, 自拍, 91porn">
<meta property="og:image" content="https://img.example/og.jpg">
</head><body>
<img id="video_thumbnail" src="/contents/videos/2024/06/t.jpg">
<script>var image_host = "https://p.77.example/cdn";</script>
<script>var video_url = "https://cdn.example/hls/v.m3u8";</script>
</body></html>"#;

    #[test]
    fn parses_classic_page() {
        let parsed = Porn91
            .parse_video_page(&video_url(), CLASSIC_PAGE)
            .expect("應解析成功");
        assert_eq!(parsed.title, "測試標題");
        assert_eq!(parsed.url, video_url());
        // thumbnail 路徑被掛到 cccdn，og:image 不覆蓋原版的封面來源。
        assert_eq!(
            parsed.cover.as_ref().map(Url::as_str),
            Some("https://p.77.cccdn.xyz/contents/videos/2024/06/t.jpg")
        );
        // 原版來源在前，頁面上的 m3u8 在後。
        assert_eq!(
            hls_urls(&parsed.sources),
            vec![
                "https://p.77.cccdn.xyz/contents/videos/2024/06/v.m3u8",
                "https://cdn.example/hls/v.m3u8",
            ]
        );
        assert_eq!(parsed.code, "");
    }

    #[test]
    fn rebuilds_escaped_thumbnail_host() {
        let html = r#"<html><head><meta name="keywords" content="跳脫"></head><body>
<img class="video_thumbnail" src="\/contents\/123\/t.jpg">
<script>var host = "://p.88.abc/";</script>
</body></html>"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(
            parsed.cover.as_ref().map(Url::as_str),
            Some("https://p.88.cccdn.xyz/contents/123/t.jpg")
        );
        assert_eq!(
            hls_urls(&parsed.sources),
            vec!["https://p.88.cccdn.xyz/contents/123/v.m3u8"]
        );
    }

    #[test]
    fn falls_back_to_page_relative_cover() {
        // 沒有 cccdn port 時，縮圖以頁面網址為基準。
        let html = r#"<meta name="keywords" content="相對">
<img class="thumbnail" src="/images/cover.jpg">
<script>var u = "https://cdn.example/v.m3u8";</script>"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(
            parsed.cover.as_ref().map(Url::as_str),
            Some("https://www.91porn.best/images/cover.jpg")
        );
    }

    #[test]
    fn parses_mp4_sources() {
        let html = r#"<meta name="keywords" content="MP4 標題">
<video controls><source src="https://cdn.example/video/1.mp4" type="video/mp4"></video>
<video controls><source src="/media/2.mp4" type="video/mp4"></video>"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(
            parsed.sources,
            vec![
                PlaybackSource::DirectMp4 {
                    url: url("https://cdn.example/video/1.mp4"),
                    headers: Vec::new(),
                },
                PlaybackSource::DirectMp4 {
                    url: url("https://www.91porn.best/media/2.mp4"),
                    headers: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn parses_same_site_embed_only() {
        let html = r#"<meta name="keywords" content="Embed 標題">
<iframe src="/view_video.php?viewkey=abc&amp;embed=1"></iframe>
<iframe src="https://ads.example/banner.html"></iframe>"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(
            parsed.sources,
            vec![PlaybackSource::Embed {
                server: EMBED_SERVER.to_owned(),
                token: "https://www.91porn.best/view_video.php?viewkey=abc&embed=1".to_owned(),
            }]
        );
    }

    #[test]
    fn falls_back_to_og_title() {
        let html = r#"<meta property="og:title" content="OG 標題 &amp; 更多">
<img class="thumbnail" src="/x/t.jpg">"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(parsed.title, "OG 標題 & 更多");
    }

    #[test]
    fn extracts_code_from_title() {
        let html = r#"<meta name="keywords" content="ABC-123 中文字幕 標題">
<script>var u = "https://cdn.example/v.m3u8";</script>"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(parsed.code, "abc-123");
    }

    #[test]
    fn deduplicates_sources() {
        let html = r#"<meta name="keywords" content="重複">
<script>var a = "https://cdn.example/v.m3u8"; var b = "https://cdn.example/v.m3u8";</script>"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(
            hls_urls(&parsed.sources),
            vec!["https://cdn.example/v.m3u8"]
        );
    }

    #[test]
    fn unpacks_packed_source() {
        // 原始 HTML 只有相對路徑的佔位符；解包後才出現完整媒體位址。
        let html = r#"<meta name="keywords" content="打包">
<script>eval(function(p,a,c,k,e,d){body}('var source="0";',2,1,'/packed/v.m3u8'.split('|')))</script>"#;
        let parsed = Porn91
            .parse_video_page(&video_url(), html)
            .expect("應解析成功");
        assert_eq!(
            hls_urls(&parsed.sources),
            vec!["https://www.91porn.best/packed/v.m3u8"]
        );
    }

    #[test]
    fn reports_missing_fields() {
        assert_eq!(
            Porn91.parse_video_page(&video_url(), "<html></html>"),
            Err(SiteError::MissingField("title"))
        );
        let no_source = r#"<meta name="keywords" content="只有標題">"#;
        assert_eq!(
            Porn91.parse_video_page(&video_url(), no_source),
            Err(SiteError::MissingField("播放來源"))
        );
        assert_eq!(
            Porn91.parse_video_page(&url("https://example.com/1.html"), no_source),
            Err(SiteError::UnsupportedUrl)
        );
    }

    #[test]
    fn reports_obfuscated_sources() {
        let html = r#"<meta name="keywords" content="混淆">
<script>var video_url = strencode("abc");</script>"#;
        let error = Porn91
            .parse_video_page(&video_url(), html)
            .expect_err("不應解析成功");
        assert!(
            matches!(&error, SiteError::Parse(message) if message.contains("不執行遠端 JavaScript")),
            "得到 {error:?}"
        );
    }

    // ── 列表頁 ────────────────────────────────────────────────

    fn home_url() -> Url {
        url("https://www.91porn.best/")
    }

    /// 2025 Wayback 快照的實際結構：`div#videos div.card`、`/<id>.html`、
    /// `div.lines a` 標題、`img` 封面、`badge-info` 片長。
    const HOME_LISTING: &str = r#"<html><body>
<div class='row pl-2 pr-2 mb-3' id='videos'>
  <div class='col-lg-3 col-md-3 col-sm-4 col-12 item p-0 pr-1'>
    <div class="card">
      <div class="embed-responsive embed-responsive-16by9 position-relative">
        <a class="visited" href="/48128037.html"><img class="card-img-top lazyimage" src="https://img.pornbest.co/images/node/4812/48128037.avif?" alt="" loading="lazy"></a>
        <div class='imagelabel imagelabel-bottom-left'><span class="badge badge-info">03:34</span></div>
        <div class='imagelabel imagelabel-bottom-right'><span class="badge badge-success"><i class="fa fa-eye"></i> 28.0K</span></div>
      </div>
      <div class="card-body p-2">
        <div class="lines lines3"><a class="visited" href="/48128037.html">第一個標題</a></div>
      </div>
    </div>
  </div>
  <div class='col-lg-3 item p-0 pr-1'>
    <div class="card">
      <div class="embed-responsive">
        <a class="visited" href="/48128035.html"><img class="lazyimage" src="/imgdef/noimage.webp" data-src="http://www.91porn.best/videos0/4812/48128035/t.jpg?1"></a>
      </div>
      <div class="card-body p-2">
        <div class="lines lines3"><a class="visited" href="/48128035.html">  第二個
          標題 </a></div>
      </div>
    </div>
  </div>
</div>
</body></html>"#;

    #[test]
    fn matches_only_listing_urls() {
        for accepted in [
            "https://www.91porn.best/",
            "https://www.91porn.best/?page=2",
            "https://www.91porn.best/?sort=hits",
            "https://www.91porn.best/?q=test",
            "https://www.91porn.best/index.php",
            "https://www.91porn.best/zh-hans",
            "https://www.91porn.best/website/list?type=liked",
        ] {
            assert!(Porn91.matches_listing(&url(accepted)), "應接受 {accepted}");
        }
        for rejected in [
            // 影片頁：本 adapter 的 /<數字>.html 與舊式 view_video.php。
            "https://www.91porn.best/48128037.html",
            "https://www.91porn.best/view_video.php?viewkey=abc",
            // 靜態資源、非站內、非 https。
            "https://www.91porn.best/imgdef/noimage.webp",
            "https://www.91porn.best/site.css",
            "https://91porn.best/",
            "http://www.91porn.best/",
            "https://example.com/",
        ] {
            assert!(!Porn91.matches_listing(&url(rejected)), "應拒絕 {rejected}");
        }
        // 非列表網址進來解析會被明確拒絕。
        assert_eq!(
            Porn91.parse_listing(&video_url(), HOME_LISTING),
            Err(SiteError::UnsupportedUrl)
        );
    }

    #[test]
    fn parses_home_listing() {
        let items = Porn91
            .parse_listing(&home_url(), HOME_LISTING)
            .expect("應解析成功");
        assert_eq!(items.len(), 2);

        assert_eq!(
            items[0].url.as_str(),
            "https://www.91porn.best/48128037.html"
        );
        assert_eq!(items[0].title, "第一個標題");
        // 空的 `?` 會被清掉。
        assert_eq!(
            items[0].cover.as_ref().map(Url::as_str),
            Some("https://img.pornbest.co/images/node/4812/48128037.avif")
        );
        assert_eq!(items[0].duration.as_deref(), Some("03:34"));
        assert_eq!(items[0].date, None);

        assert_eq!(
            items[1].url.as_str(),
            "https://www.91porn.best/48128035.html"
        );
        // 標題的多餘空白會被收斂。
        assert_eq!(items[1].title, "第二個 標題");
        // lazy load：佔位 src 被跳過，改用 data-src。
        assert_eq!(
            items[1].cover.as_ref().map(Url::as_str),
            Some("http://www.91porn.best/videos0/4812/48128035/t.jpg?1")
        );
        assert_eq!(items[1].duration, None);
    }

    #[test]
    fn parses_classic_listing_with_date() {
        // 91porn.com 經典版面：well/videos-text-align、span.duration、
        // span.info 的 Added: 日期。
        let html = r#"<html><body>
<div class="well well-sm videos-text-align">
  <a href="/123456.html">
    <div class="thumb-overlay">
      <img class="img-responsive" src="/thumb/123456.jpg"/>
      <span class="duration">00:04:53</span>
    </div>
    <span class="video-title title-truncate m-t-5">經典標題</span>
  </a>
  <span class="info">Added:</span> 2 d <br />
  <span class="info">Views:</span> 104130
</div>
</body></html>"#;
        let items = Porn91.parse_listing(&home_url(), html).expect("應解析成功");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://www.91porn.best/123456.html");
        assert_eq!(items[0].title, "經典標題");
        assert_eq!(
            items[0].cover.as_ref().map(Url::as_str),
            Some("https://www.91porn.best/thumb/123456.jpg")
        );
        assert_eq!(items[0].duration.as_deref(), Some("00:04:53"));
        assert_eq!(items[0].date.as_deref(), Some("2 d"));
    }

    #[test]
    fn keeps_cards_with_missing_fields_and_skips_cards_without_links() {
        let html = r#"<div id="videos">
  <div class="card"><div class="card-body">
    <div class="lines"><a href="/111.html"></a></div>
  </div></div>
  <div class="card"><div class="card-body">沒有影片連結的卡片</div></div>
</div>"#;
        let items = Porn91.parse_listing(&home_url(), html).expect("應解析成功");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://www.91porn.best/111.html");
        // 缺欄位時保留卡片，欄位為空／None。
        assert_eq!(items[0].title, "");
        assert_eq!(items[0].cover, None);
        assert_eq!(items[0].duration, None);
        assert_eq!(items[0].date, None);
    }

    #[test]
    fn deduplicates_listing_cards() {
        let html = r#"<div id="videos">
  <div class="card"><a href="/222.html">第一張</a></div>
  <div class="card"><a href="/222.html?from=list">重複</a></div>
  <div class="card"><a href="/222.html">又是同一張</a></div>
</div>"#;
        let items = Porn91.parse_listing(&home_url(), html).expect("應解析成功");
        // `?from=list` 不通過 video_id，只有兩張 /222.html 被去重成一筆。
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://www.91porn.best/222.html");
        assert_eq!(items[0].title, "第一張");
    }

    #[test]
    fn empty_video_container_is_an_empty_listing() {
        let items = Porn91
            .parse_listing(&home_url(), r#"<div id="videos"></div>"#)
            .expect("空列表頁");
        assert!(items.is_empty());

        // 沒有影片區塊、也沒有卡片 = 改版或被阻擋。
        let error = Porn91
            .parse_listing(&home_url(), "<p>hello</p>")
            .unwrap_err();
        assert!(matches!(error, SiteError::Parse(_)), "得到 {error:?}");

        // 有卡片但全部沒有可用連結，也要明確報錯而不是假裝 0 筆。
        let error = Porn91
            .parse_listing(
                &home_url(),
                r#"<div id="videos"><div class="card"><a href="/not-a-video">x</a></div></div>"#,
            )
            .unwrap_err();
        assert!(matches!(error, SiteError::Parse(_)), "得到 {error:?}");
    }
}
