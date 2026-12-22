//! SupJav adapter。
//!
//! 對照：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/supjav.py`（以 UAV 為準）
//! - `upstream/FetchJAV_Public/M3U8Sites/SiteSupJav.py`（gateway 多主機）
//!
//! 調查：`rust/research/sites/supjav.md`。
//!
//! 已移植：
//! - URL 驗證：`https://supjav.com/[{zh|ja}/]{數字}.html`（主機不分大小寫、錨定結尾）
//! - 影片頁：`<h1>` → `<title>` 標題（HTML entity 解碼）、`a.btn-server[data-link]` 伺服器清單
//! - Gateway 網址：`data-link` 反轉後 percent-encode，依序嘗試 `lk1`、`lk2`、`supremejav.com`
//! - 播放器靜態解析：TV、EVS／LUC（packer）、FST（`links.hlsN` OR 鏈）、VOE（編碼鏈）、
//!   ST（Streamtape 直接 MP4）、VAS（同源 `/api/stream` POST）
//! - 假 PNG 去殼
//! - 列表頁：`div.post` 卡片（網址、標題、封面、日期）、空搜尋判定、分頁（`page_url`）
//!
//! 未移植（與 Python 原版的差異）：
//! - Gateway 只試 `?c=`，沒有 FetchJAV 的 `?l=` 形式。
//! - 重導向不逐跳驗證：`javdl_http::HttpClient` 會自動跟隨；Python 版手動驗證每一跳。
//! - 鏡像網域只接受 `supjav.com`（與 UAV 相同；FetchJAV 另有 `.net`／`.org`）。
//! - FST 品質探測（`_probe_m3u8`）與 TV／FST 優先序：這裡解析頁面上的每個來源，
//!   順序由伺服器按鈕決定。
//! - 直接 MP4 分段下載與 HLS 解密都在下載層，不在本 adapter。
//! - 分類常數（`CATEGORIES`）與 `search_url` 未移植；列表頁只解析呼叫端給的 HTML。
//! - 列表頁去重以解析後的絕對網址為準（Python 以原始 `href` 字串去重），
//!   封面只保留 http(s) 網址。
//!
//! 全程只做靜態解讀，不執行遠端 JavaScript。

use std::collections::HashSet;
use std::sync::LazyLock;

use base64::Engine as _;
use fancy_regex::Regex;
use html_escape::decode_html_entities;
use javdl_core::identity::Site;
use javdl_http::{Downloaded, HttpClient};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use scraper::{Html, Selector};
use serde_json::Value;
use url::Url;

use crate::packer::unpack_js_eval;
use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, SiteFuture, VideoPage};

pub struct SupJav;

/// Gateway 主機，依序嘗試（對照 FetchJAV 的 `_fetch_server_gateway`）。
const GATEWAY_HOSTS: &[&str] = &["lk1.supremejav.com", "lk2.supremejav.com", "supremejav.com"];

const SUPJAV_REFERER: &str = "https://supjav.com/";

/// 對照 Python `quote(..., safe='')`：只保留 RFC 3986 的 unreserved 字元。
const QUERY_VALUE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

// ── 固定 regex ──────────────────────────────────────────────────

static SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<script[^>]*>(.*?)</script>").expect("固定 regex"));

static URLPLAY_M3U8: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"urlPlay[\s=:'"]+(https?://[^\s'"\\]+\.m3u8[^\s'"\\]*)"#).expect("固定 regex")
});

static ANY_M3U8: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https?://[^\s'"\\]+\.m3u8[^\s'"\\]*"#).expect("固定 regex"));

static LINKS_ASSIGN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:var|let|const)\s+links\s*=\s*").expect("固定 regex"));

static SOURCES_OBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\bsources|["']sources["'])\s*:\s*\[\s*\{([^{}]*)\}"#).expect("固定 regex")
});

static FILE_SELECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?:^|,)\s*(?:file|["']file["'])\s*:\s*(links\.hls[234](?:\s*\|\|\s*links\.hls[234])*)\s*(?=,|$)"#,
    )
    .expect("固定 regex")
});

static TYPE_HLS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:^|,)\s*(?:type|["']type["'])\s*:\s*["']hls["']\s*(?=,|$)"#)
        .expect("固定 regex")
});

static HLS_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"links\.(hls[234])").expect("固定 regex"));

static ST_ROBOTLINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"getElementById\(\s*['"]robotlink['"]\s*\)\.innerHTML\s*=\s*['"]([^'"]*)['"]\s*\+\s*(?:['"]{2}\s*\+\s*)?\(\s*['"]([^'"]*)['"]\s*\)((?:\.substring\(\s*\d+\s*\))+)"#,
    )
    .expect("固定 regex")
});

static SUBSTRING_OFFSET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"substring\(\s*(\d+)\s*\)").expect("固定 regex"));

// ── URL 驗證 ────────────────────────────────────────────────────

/// 從路徑取出站內數字 id：`/[{zh|ja}/]數字.html`。
///
/// Python 的 `re.I` 讓語言前綴也不分大小寫。
fn video_path_id(path: &str) -> Option<&str> {
    let rest = path.strip_prefix('/')?;
    let rest = match rest.split_once('/') {
        Some((first, tail))
            if first.eq_ignore_ascii_case("zh") || first.eq_ignore_ascii_case("ja") =>
        {
            tail
        }
        _ => rest,
    };
    let id = rest.strip_suffix(".html")?;
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(id)
}

/// 對照 `website_dirname_pattern`：回傳站內數字 id（同時是下載資料夾名）。
///
/// 只接受 `https://supjav.com/[{zh|ja}/]{數字}.html`，主機不分大小寫
///（`Url` 會把網域正規化成小寫），且不接受 query、fragment、帳密或非預設埠。
pub fn video_id(url: &Url) -> Option<String> {
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("supjav.com" | "supjav.net" | "supjav.org")
        )
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    video_path_id(url.path()).map(str::to_owned)
}

// ── 影片頁解析 ──────────────────────────────────────────────────

fn element_text(html: &str, pattern: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let selector = Selector::parse(pattern).ok()?;
    let element = document.select(&selector).next()?;
    Some(element.text().collect::<String>().trim().to_owned())
}

/// 對照 `_extract_title`：`<h1>` → `<title>` → 空字串，最後再解一次 HTML entity。
///
/// 注意：空 `<h1>` 不會退回 `<title>`（與 Python 的 `if h1` 判斷一致）。
pub fn extract_title(html: &str) -> String {
    let raw = element_text(html, "h1")
        .or_else(|| element_text(html, "title"))
        .unwrap_or_default();
    decode_html_entities(&raw).into_owned()
}

/// 對照 `_server_links`：`{伺服器名稱（大寫）: data-link}`，同名只取第一個。
pub fn server_links(html: &str) -> Vec<(String, String)> {
    let document = Html::parse_document(html);
    let Ok(selector) = Selector::parse("a.btn-server[data-link]") else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for element in document.select(&selector) {
        let Some(link) = element.value().attr("data-link") else {
            continue;
        };
        let name = element.text().collect::<String>().trim().to_uppercase();
        if name.is_empty() || link.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        links.push((name, link.to_owned()));
    }
    links
}

// ── 列表頁 ─────────────────────────────────────────────────────

/// 對照 `_parse_videos` 的日期 regex：`(?<!\d)(20\d{2}/\d{1,2}/\d{1,2})(?!\d)`。
static LISTING_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<!\d)(20\d{2}/\d{1,2}/\d{1,2})(?!\d)").expect("固定 regex"));

/// 對照 UI 的 `_is_listing_url`：`https://[www.]supjav.com/...` 且不是影片頁。
///
/// 影片頁（`[{zh|ja}/]數字.html`）一律排除，不論有無 query。
fn listing_url(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !matches!(
        url.host_str(),
        Some(
            "supjav.com"
                | "www.supjav.com"
                | "supjav.net"
                | "www.supjav.net"
                | "supjav.org"
                | "www.supjav.org"
        )
    ) {
        return false;
    }
    video_path_id(url.path()).is_none()
}

/// 對照 `SupJavBrowser.page_url`：
/// - `page <= 1`：原網址
/// - 搜尋（`?s=`／`&s=`）：`<root>/page/N/?<query>`
/// - 其他 query：`<base>&page=N`
/// - 路徑型：`<base>/page/N`
///
/// query 判斷沿用 Python 的原始子字串比對（不是解析後的參數），
/// 最後再把組合出的字串解析回 `Url`。
pub fn page_url(base: &Url, page: u32) -> Url {
    if page <= 1 {
        return base.clone();
    }
    let text = base.as_str();
    let next = if text.contains("?s=") || text.contains("&s=") {
        let (root, query) = match text.split_once('?') {
            Some((root, query)) => (root, query),
            None => (text, ""),
        };
        format!("{}/page/{page}/?{query}", root.trim_end_matches('/'))
    } else if text.contains('?') {
        format!("{text}&page={page}")
    } else {
        format!("{}/page/{page}", text.trim_end_matches('/'))
    };
    Url::parse(&next).unwrap_or_else(|_| base.clone())
}

/// 對照 BeautifulSoup 的 `get_text(strip=True)`：各文字節點去空白後直接串接。
fn stripped_text(element: &scraper::ElementRef<'_>) -> String {
    element
        .text()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// 對照 BeautifulSoup 的 `get_text(' ', strip=True)`：以單一空格串接。
fn spaced_text(element: &scraper::ElementRef<'_>) -> String {
    element
        .text()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 找出第一個合法的 `20YY/M/D` 日期（前後不能緊鄰數字）。
fn find_date(text: &str) -> Option<String> {
    LISTING_DATE
        .find(text)
        .ok()
        .flatten()
        .map(|found| found.as_str().to_owned())
}

/// 對照 `_parse_videos` 的縮圖規則：`data-original` → `data-src` → `src`（排除 `data:`），
/// 再相對列表頁網址解析成絕對網址。
fn cover_url(post: &scraper::ElementRef<'_>, base: &Url) -> Option<Url> {
    let Ok(selector) = Selector::parse("img") else {
        return None;
    };
    let img = post.select(&selector).next()?;
    let attr = |name: &str| img.value().attr(name).filter(|value| !value.is_empty());
    let mut raw = attr("data-original")
        .or_else(|| attr("data-src"))
        .unwrap_or("");
    if raw.is_empty() {
        let src = attr("src").unwrap_or("");
        if !src.starts_with("data:") {
            raw = src;
        }
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let resolved = base.join(raw).ok()?;
    // `data:` 等非 HTTP 佔位圖不是可下載的封面。
    matches!(resolved.scheme(), "http" | "https").then_some(resolved)
}

/// 對照 `_is_empty_search`：真正的空搜尋頁，而不是空回應或改版頁。
fn empty_search(document: &Html) -> bool {
    Selector::parse("body.search-no-results, section.no-results")
        .ok()
        .is_some_and(|selector| document.select(&selector).next().is_some())
}

/// 對照 `_parse_videos` 加上 `fetch_page` 的驗證：
/// - 合法空搜尋（`body.search-no-results`／`section.no-results`）回空清單；
/// - 既沒有卡片也不是空搜尋頁時回錯誤（抓取失敗、被阻擋或版面改版），
///   不把失敗誤報成空清單。
fn listing_items(url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
    let document = Html::parse_document(html);
    let Ok(post_selector) = Selector::parse("div.post") else {
        return Err(SiteError::Parse("div.post selector".to_owned()));
    };
    let Ok(link_selector) = Selector::parse(r#"a[href*=".html"]"#) else {
        return Err(SiteError::Parse(r#"a[href*=".html"] selector"#.to_owned()));
    };
    let Ok(meta_selector) = Selector::parse("div.meta") else {
        return Err(SiteError::Parse("div.meta selector".to_owned()));
    };

    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for post in document.select(&post_selector) {
        let Some(anchor) = post.select(&link_selector).next() else {
            continue;
        };
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        let Ok(item_url) = url.join(href) else {
            continue;
        };
        if !seen.insert(item_url.clone()) {
            continue;
        }
        let raw_title = anchor
            .value()
            .attr("title")
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| stripped_text(&anchor));
        // 與 Python 相同：BeautifulSoup 解一次 entity，`html.unescape` 再解一次。
        let title = decode_html_entities(&raw_title).into_owned();
        let cover = cover_url(&post, url);
        let date = post
            .select(&meta_selector)
            .next()
            .and_then(|meta| find_date(&spaced_text(&meta)));
        items.push(ListingItem {
            url: item_url,
            title,
            cover,
            duration: None,
            date,
        });
    }

    if items.is_empty() && !empty_search(&document) {
        return Err(SiteError::Parse(
            "無法辨識的 SupJav 列表頁（可能是抓取失敗、Cloudflare 阻擋或版面改版）".to_owned(),
        ));
    }
    Ok(items)
}

// ── Gateway 網址 ───────────────────────────────────────────────

/// 把 `data-link` 反轉後 percent-encode，產生所有 gateway 候選網址。
///
/// 對照 `SUPREMEJAV.format(quote(link[::-1], safe=''))` 加上 FetchJAV 的主機輪替。
pub fn gateway_urls(token: &str) -> Vec<Url> {
    let reversed: String = token.chars().rev().collect();
    let encoded = utf8_percent_encode(&reversed, QUERY_VALUE);
    GATEWAY_HOSTS
        .iter()
        .filter_map(|host| Url::parse(&format!("https://{host}/supjav.php?c={encoded}")).ok())
        .collect()
}

// ── 來源網址防護 ───────────────────────────────────────────────

/// 對照 `_public_https_url`：只接受無帳密的公開 HTTPS 網址。
///
/// 這是網址層的防護，不能取代部署環境的 DNS／網路政策。
fn is_public_https(url: &Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_lowercase();
            if domain.is_empty()
                || domain == "localhost"
                || domain.ends_with(".localhost")
                || domain.ends_with(".local")
                || domain.ends_with(".internal")
            {
                return false;
            }
            // 純數字／0x 標籤的「網域」其實是數字位址的變形，一律拒絕。
            domain.contains('.')
                && !domain.split('.').all(|label| {
                    !label.is_empty()
                        && (label.chars().all(|c| c.is_ascii_digit())
                            || label.strip_prefix("0x").is_some_and(|rest| {
                                !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit())
                            }))
                })
        }
        Some(url::Host::Ipv4(address)) => {
            !(address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_multicast()
                || address.is_unspecified()
                || address.is_broadcast())
        }
        Some(url::Host::Ipv6(address)) => {
            !(address.is_loopback()
                || address.is_multicast()
                || address.is_unspecified()
                || address.is_unique_local()
                || address.is_unicast_link_local())
        }
        None => false,
    }
}

fn public_https_url(raw: &str) -> Option<Url> {
    let cleaned = decode_html_entities(&raw.replace("\\/", "/"))
        .trim()
        .to_owned();
    let url = Url::parse(&cleaned).ok()?;
    is_public_https(&url).then_some(url)
}

fn valid_hls_url(raw: &str) -> Option<Url> {
    let url = public_https_url(raw)?;
    if !url.path().to_lowercase().ends_with(".m3u8") {
        return None;
    }
    Some(url)
}

// ── 播放器靜態解析 ─────────────────────────────────────────────

fn script_bodies(html: &str) -> Vec<String> {
    SCRIPT
        .captures_iter(html)
        .flatten()
        .filter_map(|captures| captures.get(1).map(|body| body.as_str().to_owned()))
        .collect()
}

/// 對照 `_extract_m3u8`：優先用 `urlPlay` 之後的網址，否則第一個 `.m3u8`。
fn extract_m3u8(body: &str) -> Option<String> {
    let body = body.replace("\\/", "/");
    if let Ok(Some(captures)) = URLPLAY_M3U8.captures(&body)
        && let Some(found) = captures.get(1)
    {
        return Some(found.as_str().to_owned());
    }
    ANY_M3U8
        .find(&body)
        .ok()
        .flatten()
        .map(|found| found.as_str().to_owned())
}

/// 對照 `_extract_packed_m3u8`：解 Dean Edwards packer 後找 m3u8（EVS／LUC／FST）。
fn extract_packed_m3u8(html: &str) -> Option<String> {
    for script in script_bodies(html) {
        if !script.contains("eval(function") || !script.contains("m3u8") {
            continue;
        }
        let Some(unpacked) = unpack_js_eval(&script) else {
            continue;
        };
        if let Some(found) = ANY_M3U8.find(&unpacked).ok().flatten() {
            return Some(found.as_str().to_owned());
        }
    }
    None
}

/// 對照 `_extract_fc2stream_links`：讀 FST 播放器的靜態 `links` 表，
/// 依播放器宣告的 `links.hlsN || ...` 順序取值。
///
/// 只理解 JSON 資料與已知的 OR 表示式，不執行遠端 JavaScript。
fn extract_fc2stream_links(html: &str, embed_url: &Url) -> Option<String> {
    if !is_public_https(embed_url) {
        return None;
    }
    for raw_script in script_bodies(html) {
        let script = if raw_script.contains("eval(function") {
            match unpack_js_eval(&raw_script) {
                Some(unpacked) => unpacked,
                None => continue,
            }
        } else {
            raw_script
        };
        for assignment in LINKS_ASSIGN.find_iter(&script).flatten() {
            let rest = &script[assignment.end()..];
            // 等同 Python 的 `JSONDecoder().raw_decode`：只讀第一個 JSON 值。
            let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            let Some(Ok(Value::Object(links))) = values.next() else {
                continue;
            };
            let tail = &rest[values.byte_offset()..];
            for source in SOURCES_OBJECT.captures_iter(tail).flatten() {
                let Some(fields) = source.get(1) else {
                    continue;
                };
                let fields = fields.as_str();
                let Some(selection) = FILE_SELECTION.captures(fields).ok().flatten() else {
                    continue;
                };
                let Some(chain) = selection.get(1) else {
                    continue;
                };
                let hls_type = TYPE_HLS.find(fields).ok().flatten().is_some();
                for key in HLS_KEY.captures_iter(chain.as_str()).flatten() {
                    let Some(name) = key.get(1) else {
                        continue;
                    };
                    let Some(value) = links.get(name.as_str()).and_then(Value::as_str) else {
                        continue;
                    };
                    if value.trim().is_empty() {
                        continue;
                    }
                    let cleaned = decode_html_entities(&value.replace("\\/", "/"))
                        .trim()
                        .to_owned();
                    let Ok(joined) = embed_url.join(&cleaned) else {
                        continue;
                    };
                    let candidate = if hls_type {
                        is_public_https(&joined).then_some(joined)
                    } else {
                        valid_hls_url(joined.as_str())
                    };
                    if let Some(url) = candidate {
                        return Some(url.to_string());
                    }
                }
            }
        }
    }
    None
}

fn rot13(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'a'..='z' => {
                char::from_u32((c as u32 - 'a' as u32 + 13) % 26 + 'a' as u32).unwrap_or(c)
            }
            'A'..='Z' => {
                char::from_u32((c as u32 - 'A' as u32 + 13) % 26 + 'A' as u32).unwrap_or(c)
            }
            other => other,
        })
        .collect()
}

const VOE_NOISE: &[&str] = &["@$", "^^", "~@", "%?", "*~", "!!", "#&", "_"];

fn decode_voe_payload(payload: &Value) -> Option<String> {
    let first = payload.as_array()?.first()?.as_str()?;
    let mut encoded = rot13(first);
    for noise in VOE_NOISE {
        encoded = encoded.replace(noise, "");
    }
    let engine = base64::engine::general_purpose::STANDARD;
    let shifted = engine.decode(encoded.as_bytes()).ok()?;
    if !shifted.is_ascii() {
        return None;
    }
    let mut shifted: Vec<u8> = shifted
        .iter()
        .map(|byte| byte.checked_sub(3))
        .collect::<Option<Vec<u8>>>()?;
    shifted.reverse();
    let reversed = String::from_utf8(shifted).ok()?;
    let decoded = engine.decode(reversed.as_bytes()).ok()?;
    let data: Value = serde_json::from_slice(&decoded).ok()?;
    let source = data.get("source")?.as_str()?;
    valid_hls_url(source).map(|url| url.to_string())
}

/// 對照 `_extract_voe_m3u8`：ROT13 → 去噪音 → Base64 → 每字元 -3 → 反轉 → Base64 → JSON。
fn extract_voe_m3u8(html: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let selector = Selector::parse(r#"script[type="application/json"]"#).ok()?;
    for element in document.select(&selector) {
        let text: String = element.text().collect();
        let Ok(payload) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(source) = decode_voe_payload(&payload) {
            return Some(source);
        }
    }
    None
}

/// 對照 `_streamtape_direct_url`：重組 `#robotlink` 的 `substring()` 運算。
///
/// 靜態 div 文字是誘餌，只有 JS 算出來的值帶有效 token；這裡只做字串算術。
fn streamtape_direct_url(html: &str) -> Option<String> {
    let captures = ST_ROBOTLINK.captures(html).ok().flatten()?;
    let prefix = captures.get(1)?.as_str();
    let suffix = captures.get(2)?.as_str();
    let operations = captures.get(3)?.as_str();
    let mut tail = suffix.to_owned();
    for offset in SUBSTRING_OFFSET.captures_iter(operations).flatten() {
        let Some(digits) = offset.get(1) else {
            continue;
        };
        let Ok(index) = digits.as_str().parse::<usize>() else {
            continue;
        };
        tail = tail.get(index..).unwrap_or("").to_owned();
    }
    let link = format!("{prefix}{tail}").trim_start_matches('/').to_owned();
    if !link.contains("get_video") {
        return None;
    }
    Some(format!("https://{link}"))
}

// ── 假 PNG 去殼 ────────────────────────────────────────────────

/// 去掉 SupJav 片段前面的假 PNG 標頭。
///
/// 對照 `_strip_fake_header`：從第一個 `0x47` 開始，往後每 188 bytes 檢查
/// 共 5 次同步；找不到就回傳空 vec。本來就是純 TS 的資料原樣回傳。
pub fn strip_fake_header(data: &[u8]) -> Vec<u8> {
    if data.first() == Some(&0x47) {
        return data.to_vec();
    }
    // 至少要能容納 5 個封包起點：4 個間隔 + 1。
    let Some(limit) = data.len().checked_sub(188 * 4 + 1) else {
        return Vec::new();
    };
    let limit = limit.min(8000);
    let mut search_from = 0;
    while search_from <= limit {
        let Some(offset) = data[search_from..]
            .iter()
            .position(|byte| *byte == 0x47)
            .map(|index| search_from + index)
        else {
            break;
        };
        if offset > limit {
            break;
        }
        if (0..5).all(|n| data.get(offset + 188 * n) == Some(&0x47)) {
            return data[offset..].to_vec();
        }
        search_from = offset + 1;
    }
    Vec::new()
}

// ── Adapter ────────────────────────────────────────────────────

fn origin_of(url: &Url) -> String {
    match url.port() {
        Some(port) => format!("{}://{}:{port}", url.scheme(), url.host_str().unwrap_or("")),
        None => format!("{}://{}", url.scheme(), url.host_str().unwrap_or("")),
    }
}

fn embed_headers(embed_url: &Url) -> Vec<(String, String)> {
    vec![
        ("Referer".to_owned(), embed_url.to_string()),
        ("Origin".to_owned(), origin_of(embed_url)),
    ]
}

async fn fetch_gateway(client: &HttpClient, token: &str) -> Option<Downloaded> {
    let headers = [("Referer".to_owned(), SUPJAV_REFERER.to_owned())];
    for url in gateway_urls(token) {
        if let Ok(downloaded) = client.get_bytes_with_headers(&url, None, &headers).await {
            return Some(downloaded);
        }
    }
    None
}

/// 對照 VAS 的同源 `/api/stream` POST：從嵌入網址取 filecode，
/// 保留原 query（去掉 `filecode`），回傳 API 網址與 JSON payload。
fn vas_request(embed_url: &Url, body: &str) -> Option<(Url, String)> {
    if !body.contains("/api/stream") {
        return None;
    }
    let filecode = embed_url.path().trim_end_matches('/').rsplit('/').next()?;
    if filecode.is_empty() || !filecode.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut api_url = embed_url.clone();
    api_url.set_path("/api/stream");
    api_url.set_query(None);
    {
        let mut query = api_url.query_pairs_mut();
        for (key, value) in embed_url.query_pairs().filter(|(key, _)| key != "filecode") {
            query.append_pair(&key, &value);
        }
    }
    let payload = serde_json::json!({
        "filecode": filecode,
        "device": "web",
        "codecs": [],
    })
    .to_string();
    Some((api_url, payload))
}

async fn resolve_vas(client: &HttpClient, embed_url: &Url, body: &str) -> Option<String> {
    let (api_url, payload) = vas_request(embed_url, body)?;
    let mut headers = embed_headers(embed_url);
    headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
    let response = client
        .request("POST", &api_url, &headers, Some(payload.as_bytes()))
        .await
        .ok()?;
    let data: Value = serde_json::from_slice(&response.bytes).ok()?;
    let streaming = data.get("streaming_url")?.as_str()?;
    valid_hls_url(streaming).map(|url| url.to_string())
}

fn hls_source(raw: &str, headers: Vec<(String, String)>) -> Option<PlaybackSource> {
    let url = valid_hls_url(raw)?;
    Some(PlaybackSource::Hls { url, headers })
}

fn mp4_source(raw: &str, headers: Vec<(String, String)>) -> Option<PlaybackSource> {
    let url = public_https_url(raw)?;
    Some(PlaybackSource::DirectMp4 { url, headers })
}

async fn resolve_embed(client: &HttpClient, server: &str, token: &str) -> Option<PlaybackSource> {
    let downloaded = fetch_gateway(client, token).await?;
    let body = String::from_utf8_lossy(&downloaded.bytes).into_owned();
    let embed_url = downloaded.final_url;
    let headers = embed_headers(&embed_url);
    match server {
        // TV 的 m3u8 只認 SupJav 當 Referer。
        "TV" => extract_m3u8(&body).and_then(|url| {
            hls_source(
                &url,
                vec![("Referer".to_owned(), SUPJAV_REFERER.to_owned())],
            )
        }),
        "EVS" | "LUC" => extract_packed_m3u8(&body).and_then(|url| hls_source(&url, headers)),
        "FST" => extract_fc2stream_links(&body, &embed_url)
            .or_else(|| extract_packed_m3u8(&body))
            .and_then(|url| hls_source(&url, headers)),
        "VOE" => extract_voe_m3u8(&body).and_then(|url| hls_source(&url, headers)),
        "ST" => streamtape_direct_url(&body).and_then(|url| mp4_source(&url, headers)),
        "VAS" => resolve_vas(client, &embed_url, &body)
            .await
            .and_then(|url| hls_source(&url, headers)),
        // 其他播放器：先試 packer，再退回一般 m3u8。
        _ => extract_packed_m3u8(&body)
            .or_else(|| extract_m3u8(&body))
            .and_then(|url| hls_source(&url, headers)),
    }
}

fn location(source: &PlaybackSource) -> Option<&Url> {
    match source {
        PlaybackSource::Hls { url, .. } | PlaybackSource::DirectMp4 { url, .. } => Some(url),
        PlaybackSource::Embed { .. } => None,
    }
}

fn duplicates(existing: &[PlaybackSource], candidate: &PlaybackSource) -> bool {
    let Some(candidate) = location(candidate) else {
        return false;
    };
    existing
        .iter()
        .filter_map(location)
        .any(|url| url == candidate)
}

impl SiteAdapter for SupJav {
    fn site(&self) -> Site {
        Site::SupJav
    }

    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    fn matches_listing(&self, url: &Url) -> bool {
        listing_url(url)
    }

    fn page_url(&self, base: &Url, page: u32) -> Url {
        // 對照原版：搜尋結果用 `/page/N/?s=…`，其餘用 `?page=N` 或 `/page/N`。
        if page <= 1 {
            return base.clone();
        }
        let is_search = base
            .query()
            .unwrap_or("")
            .split('&')
            .any(|pair| pair.starts_with("s="));
        if is_search {
            let mut url = base.clone();
            let path = url.path().trim_end_matches('/').to_owned();
            url.set_path(&format!("{path}/page/{page}/"));
            return url;
        }
        if base.query().is_some() {
            return crate::set_query_param(base, "page", &page.to_string());
        }
        let mut url = base.clone();
        let path = url.path().trim_end_matches('/').to_owned();
        url.set_path(&format!("{path}/page/{page}"));
        url
    }

    fn parse_listing(&self, url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
        listing_items(url, html)
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        let id = video_id(url).ok_or(SiteError::UnsupportedUrl)?;
        let servers = server_links(html);
        if servers.is_empty() {
            return Err(SiteError::MissingField("a.btn-server[data-link]"));
        }
        Ok(VideoPage {
            url: url.clone(),
            title: extract_title(html),
            cover: None,
            code: id,
            sources: servers
                .into_iter()
                .map(|(server, token)| PlaybackSource::Embed { server, token })
                .collect(),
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
                if let Some(playback) = resolve_embed(client, server, token).await
                    && !duplicates(&resolved, &playback)
                {
                    resolved.push(playback);
                }
            }
            if resolved.is_empty() {
                return Err(SiteError::Parse(format!(
                    "此影片目前無可用下載來源（頁面來源 {}；來源失效、存取受限或播放器改版）",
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

    fn ts_stream(packets: usize) -> Vec<u8> {
        let mut data = vec![0u8; packets * 188];
        for index in 0..packets {
            data[index * 188] = 0x47;
        }
        data
    }

    #[test]
    fn validates_video_urls() {
        assert_eq!(
            video_id(&url("https://supjav.com/433866.html")).as_deref(),
            Some("433866")
        );
        assert_eq!(
            video_id(&url("https://supjav.com/zh/12345.html")).as_deref(),
            Some("12345")
        );
        assert_eq!(
            video_id(&url("https://supjav.com/ja/12345.html")).as_deref(),
            Some("12345")
        );
        // 主機大小寫由 Url 正規化，仍然接受。
        assert_eq!(
            video_id(&url("https://SUPJAV.COM/123.html")).as_deref(),
            Some("123")
        );
        // FetchJAV 的鏡像網域。
        assert_eq!(
            video_id(&url("https://supjav.net/123.html")).as_deref(),
            Some("123")
        );
        assert_eq!(
            video_id(&url("https://supjav.org/zh/123.html")).as_deref(),
            Some("123")
        );

        assert_eq!(video_id(&url("https://supjav.com/433866.html/x")), None);
        assert_eq!(video_id(&url("https://supjav.com/433866.html?x=1")), None);
        assert_eq!(video_id(&url("https://supjav.com/433866.html#top")), None);
        assert_eq!(video_id(&url("https://www.supjav.com/433866.html")), None);
        assert_eq!(video_id(&url("https://supjav.com/en/12345.html")), None);
        assert_eq!(video_id(&url("https://supjav.com/12345.html/")), None);
        assert_eq!(video_id(&url("https://supjav.com/abc.html")), None);
        assert_eq!(video_id(&url("https://supjav.com/123.html.evil")), None);
        assert_eq!(video_id(&url("http://supjav.com/12345.html")), None);
        assert_eq!(video_id(&url("https://supjav.com/")), None);
        assert_eq!(video_id(&url("https://example.com/12345.html")), None);

        assert!(SupJav.matches(&url("https://supjav.com/1.html")));
        assert!(!SupJav.matches(&url("https://supjav.com/category/amateur")));
        assert_eq!(SupJav.site(), Site::SupJav);
    }

    #[test]
    fn extracts_titles() {
        let html = "<html><head><title>備援 &amp; 標題</title></head>\
                    <body><h1>  主要 &amp; 標題  </h1></body></html>";
        assert_eq!(extract_title(html), "主要 & 標題");

        let fallback = "<html><head><title>備援 &amp; 標題</title></head><body></body></html>";
        assert_eq!(extract_title(fallback), "備援 & 標題");

        // 空 h1 不會退回 title（與 Python 的 `if h1` 判斷一致）。
        let empty_h1 = "<html><head><title>備援</title></head><body><h1> </h1></body></html>";
        assert_eq!(extract_title(empty_h1), "");

        assert_eq!(extract_title("<html></html>"), "");
    }

    #[test]
    fn collects_unique_server_links() {
        let html = r#"
            <a class="btn-server" data-link="token-tv">TV</a>
            <a class="btn-server" data-link="token-tv-2">tv</a>
            <a class="btn-server" data-link="token-fst">FST</a>
            <a data-link="token-other">TV</a>
            <a class="btn-server">VOE</a>
            <a class="btn-server" data-link="">ST</a>
        "#;
        assert_eq!(
            server_links(html),
            vec![
                ("TV".to_owned(), "token-tv".to_owned()),
                ("FST".to_owned(), "token-fst".to_owned()),
            ]
        );
    }

    const VIDEO_PAGE: &str = r#"<html><head><title>x</title></head><body>
        <h1>FC2-PPV-1234567 標題 &amp; 更多</h1>
        <a class="btn-server" data-link="dHv">TV</a>
        <a class="btn-server" data-link="dGs">FST</a>
    </body></html>"#;

    #[test]
    fn parses_video_page() {
        let page = SupJav
            .parse_video_page(&url("https://supjav.com/zh/433866.html"), VIDEO_PAGE)
            .unwrap();
        assert_eq!(page.title, "FC2-PPV-1234567 標題 & 更多");
        assert_eq!(page.cover, None);
        assert_eq!(page.code, "433866");
        assert_eq!(page.url.as_str(), "https://supjav.com/zh/433866.html");
        assert_eq!(
            page.sources,
            vec![
                PlaybackSource::Embed {
                    server: "TV".to_owned(),
                    token: "dHv".to_owned(),
                },
                PlaybackSource::Embed {
                    server: "FST".to_owned(),
                    token: "dGs".to_owned(),
                },
            ]
        );

        assert_eq!(
            SupJav.parse_video_page(&url("https://example.com/1.html"), VIDEO_PAGE),
            Err(SiteError::UnsupportedUrl)
        );
        assert_eq!(
            SupJav.parse_video_page(&url("https://supjav.com/1.html"), "<h1>空</h1>"),
            Err(SiteError::MissingField("a.btn-server[data-link]"))
        );
    }

    #[test]
    fn builds_gateway_urls() {
        // data-link 反轉：ab+/c → c/+ba，再 percent-encode。
        let urls = gateway_urls("ab+/c");
        assert_eq!(
            urls.iter().map(Url::as_str).collect::<Vec<_>>(),
            vec![
                "https://lk1.supremejav.com/supjav.php?c=c%2F%2Bba",
                "https://lk2.supremejav.com/supjav.php?c=c%2F%2Bba",
                "https://supremejav.com/supjav.php?c=c%2F%2Bba",
            ]
        );
        assert!(gateway_urls("").len() == GATEWAY_HOSTS.len());
    }

    #[test]
    fn extracts_tv_m3u8() {
        let with_url_play = r#"<script>var config = { urlPlay: "https:\/\/cdn.example\/tv\/index.m3u8?t=1&s=2" };</script>"#;
        assert_eq!(
            extract_m3u8(with_url_play).as_deref(),
            Some("https://cdn.example/tv/index.m3u8?t=1&s=2")
        );
        let first_m3u8 = r#"<video src="https://cdn.example/tv/other.m3u8?x=1"></video>"#;
        assert_eq!(
            extract_m3u8(first_m3u8).as_deref(),
            Some("https://cdn.example/tv/other.m3u8?x=1")
        );
        assert_eq!(extract_m3u8("<html></html>"), None);
    }

    #[test]
    fn extracts_packed_m3u8() {
        let html = r#"<script>eval(function(p,a,c,k,e,d){body}('var u="0";',2,1,'https://cdn.example/evs/index.m3u8'.split('|')))</script>"#;
        assert_eq!(
            extract_packed_m3u8(html).as_deref(),
            Some("https://cdn.example/evs/index.m3u8")
        );
        assert_eq!(extract_packed_m3u8("<html></html>"), None);
    }

    #[test]
    fn decodes_voe_payload() {
        let json = r#"{"source":"https://cdn.example/voe/index.m3u8?token=abc"}"#;
        let first = base64::engine::general_purpose::STANDARD.encode(json.as_bytes());
        let reversed: String = first.chars().rev().collect();
        let shifted: String = reversed
            .chars()
            .map(|c| char::from_u32(c as u32 + 3).unwrap_or(c))
            .collect();
        let second = base64::engine::general_purpose::STANDARD.encode(shifted.as_bytes());
        let encoded = rot13(&second);
        let html = format!(
            r#"<script type="application/json">{}</script>"#,
            serde_json::json!([encoded])
        );
        assert_eq!(
            extract_voe_m3u8(&html).as_deref(),
            Some("https://cdn.example/voe/index.m3u8?token=abc")
        );
        assert_eq!(extract_voe_m3u8("<html></html>"), None);
    }

    #[test]
    fn reconstructs_streamtape_url() {
        let html = r#"<script>document.getElementById('robotlink').innerHTML = '//tapecontent.net/get_video?id=abc&token=' + ('XXsecret').substring(2);</script>"#;
        assert_eq!(
            streamtape_direct_url(html).as_deref(),
            Some("https://tapecontent.net/get_video?id=abc&token=secret")
        );
        // 沒有 get_video 的重組結果一律丟棄。
        let decoy = r#"<script>document.getElementById('robotlink').innerHTML = '/decoy' + ('XX').substring(1);</script>"#;
        assert_eq!(streamtape_direct_url(decoy), None);
    }

    #[test]
    fn extracts_fst_links_in_player_order() {
        let html = r#"<script>
            var links = {"hls2": "https://cdn.example/low/index.m3u8", "hls4": "/high/index.m3u8"};
            var player = { sources: [{ file: links.hls4 || links.hls2, type: "hls" }] };
        </script>"#;
        let embed = url("https://embed.example/e/abc");
        assert_eq!(
            extract_fc2stream_links(html, &embed).as_deref(),
            Some("https://embed.example/high/index.m3u8")
        );

        // 非 hls 型別時，值必須是 .m3u8。
        let txt = r#"<script>
            var links = {"hls3": "https://cdn.example/stream.txt"};
            var player = { sources: [{ file: links.hls3, type: "mp4" }] };
        </script>"#;
        assert_eq!(extract_fc2stream_links(txt, &embed), None);
    }

    #[test]
    fn builds_vas_stream_request() {
        let embed = url("https://vas.example/e/AbC123?foo=1&filecode=AbC123");
        let (api, payload) = vas_request(&embed, "<script>/api/stream</script>").unwrap();
        assert_eq!(api.as_str(), "https://vas.example/api/stream?foo=1");
        let payload: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["filecode"].as_str(), Some("AbC123"));
        assert_eq!(payload["device"].as_str(), Some("web"));
        assert_eq!(vas_request(&embed, "沒有 API 標記"), None);
        assert_eq!(
            vas_request(&url("https://vas.example/e/a-b"), "/api/stream"),
            None
        );
    }

    #[test]
    fn strips_fake_png_header() {
        let mut fake_png = b"\x89PNG\r\n\x1a\n".to_vec();
        fake_png.extend(ts_stream(5));
        assert_eq!(strip_fake_header(&fake_png), ts_stream(5));

        // 本來就是 TS：原樣回傳。
        let plain = ts_stream(6);
        assert_eq!(strip_fake_header(&plain), plain);

        // 只有 4 個封包同步 → 不算有效 TS。
        let mut too_short = b"\x89PNG\r\n\x1a\n".to_vec();
        too_short.extend(ts_stream(4));
        assert!(strip_fake_header(&too_short).is_empty());

        assert!(strip_fake_header(b"not a ts stream").is_empty());
        assert!(strip_fake_header(&[]).is_empty());
    }

    #[test]
    fn rejects_non_public_sources() {
        assert!(public_https_url("https://cdn.example/v.m3u8").is_some());
        assert!(public_https_url("http://cdn.example/v.m3u8").is_none());
        assert!(public_https_url("https://localhost/v.m3u8").is_none());
        assert!(public_https_url("https://127.0.0.1/v.m3u8").is_none());
        assert!(public_https_url("https://192.168.1.1/v.m3u8").is_none());
        assert!(public_https_url("https://user:pass@cdn.example/v.m3u8").is_none());
        assert!(valid_hls_url("https://cdn.example/v.mp4").is_none());
    }

    // ── 列表頁 ──────────────────────────────────────────────────

    #[test]
    fn matches_listing_urls() {
        for text in [
            "https://supjav.com/",
            "https://supjav.com/popular",
            "https://supjav.com/popular?sort=week",
            "https://supjav.com/category/amateur",
            "https://supjav.com/?s=fc2",
            "https://supjav.com/page/2",
            "https://supjav.com/zh/popular",
            "https://www.supjav.com/category/amateur",
        ] {
            assert!(SupJav.matches_listing(&url(text)), "{text}");
        }
        for text in [
            "https://supjav.com/12345.html",
            "https://supjav.com/zh/12345.html",
            "https://supjav.com/ja/12345.html?x=1",
            "http://supjav.com/",
            "https://example.com/",
        ] {
            assert!(!SupJav.matches_listing(&url(text)), "{text}");
        }
    }

    #[test]
    fn builds_listing_page_urls() {
        let category = url("https://supjav.com/category/uncensored-jav");
        assert_eq!(
            page_url(&category, 2).as_str(),
            "https://supjav.com/category/uncensored-jav/page/2"
        );
        assert_eq!(
            page_url(&url("https://supjav.com/popular?sort=week"), 2).as_str(),
            "https://supjav.com/popular?sort=week&page=2"
        );
        assert_eq!(
            page_url(&url("https://supjav.com/"), 2).as_str(),
            "https://supjav.com/page/2"
        );
        assert_eq!(
            page_url(&url("https://supjav.com/?s=fc2"), 2).as_str(),
            "https://supjav.com/page/2/?s=fc2"
        );
        // `&s=` 形式與 `?s=` 走同一條規則。
        assert_eq!(
            page_url(&url("https://supjav.com/search?x=1&s=abc"), 2).as_str(),
            "https://supjav.com/search/page/2/?x=1&s=abc"
        );
        // 第一頁（含 0）維持原網址。
        assert_eq!(page_url(&category, 1), category);
        assert_eq!(page_url(&category, 0), category);
    }

    const LISTING_PAGE: &str = r#"<html><body>
        <div class="post">
            <a href="/12345.html" title="第一 &amp; 標題">
                <img data-original="https://img.supjav.com/1.jpg" src="data:image/png;base64,placeholder">
            </a>
            <div class="meta">2026/07/12 <span>100 Views</span></div>
        </div>
        <div class="post">
            <a href="https://supjav.com/zh/222.html">第二 &amp;amp; 標題</a>
            <img data-src="/thumb/2.jpg">
            <div class="meta">張貼於 2026/1/2</div>
        </div>
        <div class="post">
            <a href="https://supjav.com/12345.html" title="重複網址"></a>
            <div class="meta">2025/01/01</div>
        </div>
        <div class="post">
            <a href="/333.html" title="只有佔位圖"></a>
            <img src="data:image/gif;base64,placeholder">
        </div>
        <div class="post"><span>沒有連結</span></div>
        <script src="/cdn-cgi/challenge-platform/script.js"></script>
    </body></html>"#;

    #[test]
    fn parses_listing_cards() {
        let items = SupJav
            .parse_listing(&url("https://supjav.com/category/amateur"), LISTING_PAGE)
            .unwrap();
        assert_eq!(items.len(), 3);

        assert_eq!(items[0].url.as_str(), "https://supjav.com/12345.html");
        assert_eq!(items[0].title, "第一 & 標題");
        assert_eq!(
            items[0].cover.as_ref().map(Url::as_str),
            Some("https://img.supjav.com/1.jpg")
        );
        assert_eq!(items[0].date.as_deref(), Some("2026/07/12"));
        assert_eq!(items[0].duration, None);

        // 相對網址解析成絕對，title 屬性缺席時用文字。
        assert_eq!(items[1].url.as_str(), "https://supjav.com/zh/222.html");
        // 與 Python 相同：BeautifulSoup 解一次 entity，html.unescape 再解一次。
        assert_eq!(items[1].title, "第二 & 標題");
        assert_eq!(
            items[1].cover.as_ref().map(Url::as_str),
            Some("https://supjav.com/thumb/2.jpg")
        );
        assert_eq!(items[1].date.as_deref(), Some("2026/1/2"));

        // data: 佔位圖不算封面。
        assert_eq!(items[2].url.as_str(), "https://supjav.com/333.html");
        assert_eq!(items[2].cover, None);
        assert_eq!(items[2].date, None);
    }

    #[test]
    fn treats_explicit_empty_search_as_empty_listing() {
        let body = r#"<html><body class="search search-no-results"><main><p>Nothing Found</p></main></body></html>"#;
        let section = r#"<html><body><section class="no-results not-found"><p>Nothing Found</p></section></body></html>"#;
        let search = url("https://supjav.com/?s=appt");
        assert_eq!(SupJav.parse_listing(&search, body), Ok(Vec::new()));
        assert_eq!(SupJav.parse_listing(&search, section), Ok(Vec::new()));
    }

    #[test]
    fn rejects_unrecognized_listing_pages() {
        let page = url("https://supjav.com/?s=appt");
        for html in [
            "",
            "<html><body>Upstream unavailable</body></html>",
            r#"<div class="post"><span>沒有連結</span></div>"#,
        ] {
            assert!(
                matches!(SupJav.parse_listing(&page, html), Err(SiteError::Parse(_))),
                "{html}"
            );
        }
    }

    #[test]
    fn finds_listing_dates() {
        assert_eq!(
            find_date("2026/07/12 100 Views").as_deref(),
            Some("2026/07/12")
        );
        assert_eq!(find_date("發佈 2026/1/2").as_deref(), Some("2026/1/2"));
        assert_eq!(find_date("12026/07/12"), None);
        assert_eq!(find_date("2026/07/123"), None);
        assert_eq!(find_date("1999/07/12"), None);
    }
}
