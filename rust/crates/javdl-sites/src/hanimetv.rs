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
//!
//! 未移植（與 Python 原版的差異）：
//! - 握手：原版執行站方 vendor JavaScript 產生 `x-signature`，再以 AES-256-GCM
//!   加解密 payload。本 adapter 不執行遠端 JavaScript，允許的依賴也沒有 AES-GCM，
//!   因此無法完成握手、拿不到真正的 m3u8。
//! - 目錄 API（`search_hvs`）：原版用它補標題／封面、解析正規 slug 與列表頁。
//!   `parse_video_page` 是純字串處理，沒有網路，也無法輸出列表；列表頁因此不支援。
//! - 解析度偏好：`SiteAdapter` 介面沒有這個參數。
//! - 片長：原版另外抓 m3u8 統計 `#EXTINF`，屬於下載層。
//!
//! 原版 `validate_url` 也接受 http；這裡依站點實際情形只收 https，
//! 並把 host 收緊成 `hanime.tv` 與其子網域（原版是「host 含 hanime.tv」）。

use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::Regex;
use html_escape::decode_html_entities;
use javdl_core::identity::Site;
use javdl_http::HttpClient;
use scraper::{Html, Selector};
use url::Url;

use crate::{PlaybackSource, SiteAdapter, SiteError, SiteFuture, VideoPage};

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

// ── Adapter ───────────────────────────────────────────────────

impl SiteAdapter for HanimeTv {
    fn site(&self) -> Site {
        Site::HanimeTv
    }

    fn matches(&self, url: &Url) -> bool {
        video_slug(url).is_some()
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
}
