//! JavDB adapter。
//!
//! 對照：
//! - `upstream/FetchJAV_Public/M3U8Sites/SiteJavDB.py`
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/legacy/sites_javdb.py`
//!
//! **JavDB（javdb.com）是 metadata／列表站，不是影片下載來源：這是 metadata-only，
//! 不能直接下載。** 影片頁只提供番號、標題、封面、樣品圖與磁力連結，沒有
//! HLS／MP4 播放位址，預覽播放器也要登入才看得到；因此 `sources` 正常是空的，
//! 只有在頁面真的出現 `<video>`／`<source>`／`og:video` 時才抽取。
//!
//! 與 Python 原版的差異：
//! - Python 原版其實是針對 `javdb.live` 鏡像（`https://www.javdb.live/\d+\.html`），
//!   用 `meta name="keywords"` 取標題、用 `m3u8|...|src` 字串重組 m3u8。該站與
//!   javdb.com 不同，這裡依任務要求移植 javdb.com 的影片頁格式。
//! - 磁力連結無法用 `PlaybackSource` 表示（只有 HLS／MP4／Embed），所以忽略。
//! - Python 原版沒有列表頁解析；`matches_listing`／`parse_listing` 是依
//!   javdb.com 現行 HTML（`div.movie-list div.item` 卡片）新增的。
//!
//! 影片頁網址：`https://javdb.com/v/{英數字 id}`（例如 `/v/a8D74O`）。
//! query／fragment 允許（`?locale=zh`、`#magnet-links` 很常見），主機只接受
//! `javdb.com`；鏡像網域（如 javdb586.com）刻意不接受。

use std::collections::HashSet;

use javdl_core::identity::{Site, canonical_code};
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, VideoPage};

pub struct JavDb;

/// 影片頁只接受這些主機（不做萬用字元，避免吃到鏡像或釣魚網域）。
const HOSTS: &[&str] = &["javdb.com"];

// ── URL 驗證 ────────────────────────────────────────────────────

/// 從路徑取出影片 id：`/v/{英數字}`。
fn video_path_id(path: &str) -> Option<&str> {
    let id = path.strip_prefix("/v/")?;
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    Some(id)
}

/// 驗證並回傳影片 id。
///
/// 只接受 `https://javdb.com/v/{英數字}`：拒絕其他主機、帳密、非預設埠與
/// 尾斜線／多餘路徑。query 與 fragment 不影響頁面身分，保留接受。
pub fn video_id(url: &Url) -> Option<String> {
    if url.scheme() != "https"
        || !HOSTS.contains(&url.host_str().unwrap_or(""))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    video_path_id(url.path()).map(str::to_owned)
}

// ── 共用小工具 ─────────────────────────────────────────────────

/// 解析固定的 CSS selector；失敗時回可回報的錯誤，不 panic。
fn selector(css: &str) -> Result<Selector, SiteError> {
    Selector::parse(css).map_err(|_| SiteError::Parse(format!("JavDB 選擇器無效: {css}")))
}

/// 元素所有子文字（未正規化）。
fn element_text(element: &ElementRef<'_>) -> String {
    element.text().collect::<String>()
}

/// 把連續空白（含換行）壓成單一空格並去除前後空白。
fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first_text(document: &Html, css: &str) -> Option<String> {
    let selector = selector(css).ok()?;
    let element = document.select(&selector).next()?;
    let text = collapsed(&element_text(&element));
    (!text.is_empty()).then_some(text)
}

fn first_attr(document: &Html, css: &str, name: &str) -> Option<String> {
    let selector = selector(css).ok()?;
    let element = document.select(&selector).next()?;
    let value = element.value().attr(name)?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

// ── 影片頁解析 ─────────────────────────────────────────────────

/// 標題：`<h2 class="title is-4">` 全文（含番號），退回 `<title>`。
fn extract_title(document: &Html) -> Result<String, SiteError> {
    if let Some(title) = first_text(document, "h2.title") {
        return Ok(title);
    }
    if let Some(title) = first_text(document, "title") {
        return Ok(strip_site_suffix(&title));
    }
    Err(SiteError::MissingField("h2.title"))
}

/// 去掉 `<title>` 的站名尾綴（`... | JavDB 成人影片資料庫`）。
fn strip_site_suffix(text: &str) -> String {
    match text.split_once(" | ") {
        Some((head, tail)) if tail.starts_with("JavDB") => head.trim().to_owned(),
        _ => text.to_owned(),
    }
}

/// 番號：頁面上的番號欄位優先，最後才從標題推測。
fn extract_code(document: &Html, title: &str) -> String {
    for raw in [
        first_attr(
            document,
            "[data-magnet-submit-number-value]",
            "data-magnet-submit-number-value",
        ),
        first_text(document, "div.panel-block.first-block span.value"),
        first_text(document, "h2.title strong"),
    ]
    .into_iter()
    .flatten()
    {
        let code = normalize_code(&raw);
        if !code.is_empty() {
            return code;
        }
    }
    canonical_code(title)
}

/// 正規化番號；`canonical_code` 認不得時退回小寫原文。
fn normalize_code(raw: &str) -> String {
    let code = canonical_code(raw);
    if code.is_empty() {
        raw.trim().to_lowercase()
    } else {
        code
    }
}

/// 封面：`img.video-cover[src]`，退回 `og:image`。
fn extract_cover(document: &Html, page: &Url) -> Option<Url> {
    for raw in [
        first_attr(document, "img.video-cover", "src"),
        first_attr(document, r#"meta[property="og:image"]"#, "content"),
    ]
    .into_iter()
    .flatten()
    {
        let Ok(joined) = page.join(raw.trim()) else {
            continue;
        };
        if matches!(joined.scheme(), "http" | "https") {
            return Some(joined);
        }
    }
    None
}

/// 抽取頁面上明確宣告的播放來源（`<video>`／`<source>`／`og:video`）。
///
/// 只做靜態解讀，不掃描 script 字串（避免把廣告或其他資源當成播放來源），
/// 也不執行遠端 JavaScript。JavDB 正常沒有這些元素，回空 Vec。
fn extract_sources(document: &Html, page: &Url) -> Vec<PlaybackSource> {
    let Ok(selector) = selector(
        r#"video[src], video[data-src], video source[src],
           meta[property="og:video"][content],
           meta[property="og:video:url"][content],
           meta[property="og:video:secure_url"][content]"#,
    ) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut sources = Vec::new();
    for element in document.select(&selector) {
        let raw = if element.value().name() == "meta" {
            element.value().attr("content")
        } else {
            element
                .value()
                .attr("src")
                .or_else(|| element.value().attr("data-src"))
        };
        let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
            continue;
        };
        let Ok(joined) = page.join(raw) else {
            continue;
        };
        if !matches!(joined.scheme(), "http" | "https") || !seen.insert(joined.to_string()) {
            continue;
        }
        let headers = vec![("Referer".to_owned(), page.to_string())];
        if joined.path().to_ascii_lowercase().ends_with(".m3u8") {
            sources.push(PlaybackSource::Hls {
                url: joined,
                headers,
            });
        } else {
            sources.push(PlaybackSource::DirectMp4 {
                url: joined,
                headers,
            });
        }
    }
    sources
}

// ── 列表頁 ─────────────────────────────────────────────────────

/// 站內任何不是 `/v/` 影片路徑的頁面都算列表頁（首頁、搜尋、標籤、演員、
/// 片商、排行榜…）；實際有沒有卡片由 `parse_listing` 判定。
fn listing_url(url: &Url) -> bool {
    url.scheme() == "https"
        && HOSTS.contains(&url.host_str().unwrap_or(""))
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && !url.path().starts_with("/v/")
}

/// 對照 javdb.com 的卡片：`div.movie-list div.item > a.box[href]`。
///
/// 網址、標題、封面、日期都是選填；不是 `/v/` 影片連結的卡片跳過，
/// 同一部影片重複出現只保留第一筆。
fn listing_items(url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
    let document = Html::parse_document(html);
    let cards = selector("div.movie-list div.item")?;
    let anchors = selector("a.box[href]")?;
    let titles = selector("div.video-title")?;
    let images = selector("div.cover img")?;
    let metas = selector("div.meta")?;

    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for card in document.select(&cards) {
        let Some(anchor) = card.select(&anchors).next() else {
            continue;
        };
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        let Ok(item_url) = url.join(href) else {
            continue;
        };
        if video_id(&item_url).is_none() || !seen.insert(item_url.clone()) {
            continue;
        }
        let title = card
            .select(&titles)
            .next()
            .map(|element| collapsed(&element_text(&element)))
            .filter(|text| !text.is_empty())
            .or_else(|| anchor.value().attr("title").map(collapsed))
            .unwrap_or_default();
        let cover = card.select(&images).next().and_then(|image| {
            let value = image.value();
            let raw = value.attr("src").or_else(|| value.attr("data-src"))?.trim();
            let joined = url.join(raw).ok()?;
            matches!(joined.scheme(), "http" | "https").then_some(joined)
        });
        let date = card
            .select(&metas)
            .next()
            .map(|element| collapsed(&element_text(&element)))
            .filter(|text| !text.is_empty());
        items.push(ListingItem {
            url: item_url,
            title,
            cover,
            duration: None,
            date,
        });
    }
    Ok(items)
}

// ── Adapter ────────────────────────────────────────────────────

impl SiteAdapter for JavDb {
    fn site(&self) -> Site {
        Site::JavDb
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
        listing_items(url, html)
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        video_id(url).ok_or(SiteError::UnsupportedUrl)?;
        let document = Html::parse_document(html);
        let title = extract_title(&document)?;
        let cover = extract_cover(&document, url);
        let code = extract_code(&document, &title);
        let sources = extract_sources(&document, url);
        Ok(VideoPage {
            url: url.clone(),
            title,
            cover,
            code,
            sources,
        })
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
            video_id(&url("https://javdb.com/v/a8D74O")).as_deref(),
            Some("a8D74O")
        );
        assert_eq!(
            video_id(&url("https://javdb.com/v/WERQ?locale=zh")).as_deref(),
            Some("WERQ")
        );
        // 主機由 Url 正規化成小寫。
        assert_eq!(
            video_id(&url("https://JAVDB.com/v/WERQ#magnet-links")).as_deref(),
            Some("WERQ")
        );

        for bad in [
            "http://javdb.com/v/a8D74O",
            "https://www.javdb.com/v/a8D74O",
            "https://javdb.com/v/",
            "https://javdb.com/v/a8D74O/",
            "https://javdb.com/v/a8-D74O",
            "https://javdb.com/v/a8D74O/extra",
            "https://javdb.com/video_codes/APKH",
            "https://javdb586.com/v/a8D74O",
            "https://example.com/v/a8D74O",
            // Python 原版的 javdb.live 鏡像不在本站支援範圍。
            "https://www.javdb.live/123.html",
        ] {
            assert_eq!(video_id(&url(bad)), None, "{bad}");
        }

        assert!(JavDb.matches(&url("https://javdb.com/v/a8D74O")));
        assert!(!JavDb.matches(&url("https://javdb.com/")));
        assert_eq!(JavDb.site(), Site::JavDb);
    }

    #[test]
    fn matches_listing_pages() {
        for good in [
            "https://javdb.com/",
            "https://javdb.com/search?q=abc",
            "https://javdb.com/tags?c10=1",
            "https://javdb.com/actors/k4MBP",
            "https://javdb.com/video_codes/APKH",
            "https://javdb.com/rankings/movies?p=daily",
            "https://javdb.com/?page=2",
        ] {
            assert!(JavDb.matches_listing(&url(good)), "{good}");
        }
        for bad in [
            "https://javdb.com/v/a8D74O",
            "https://javdb.com/v/a8D74O/magnet_submissions",
            "http://javdb.com/",
            "https://example.com/",
        ] {
            assert!(!JavDb.matches_listing(&url(bad)), "{bad}");
        }
    }

    const VIDEO_PAGE: &str = r#"<!DOCTYPE html>
<html><head>
<title>APKH-201 範例標題 | JavDB 成人影片資料庫</title>
</head><body>
<h2 class="title is-4">
  <strong>APKH-201 </strong>
  <strong class="current-title">【FANZA限定】範例 &amp; 標題</strong>
</h2>
<div class="video-meta-panel">
  <div class="column column-video-cover">
    <a data-fancybox="gallery" href="https://c0.jdbstatic.com/covers/a8/a8D74O.jpg">
      <img class="video-cover" width="600" height="404" src="https://c0.jdbstatic.com/covers/a8/a8D74O.jpg" />
    </a>
  </div>
  <nav class="panel movie-panel-info">
    <div class="panel-block first-block">
      <strong>番號:</strong>
      &nbsp;<span class="value"><a href="/video_codes/APKH">APKH</a>-201</span>
    </div>
  </nav>
</div>
<div data-magnet-submit-number-value="APKH-201"></div>
</body></html>"#;

    #[test]
    fn parses_video_metadata() {
        let page = JavDb
            .parse_video_page(&url("https://javdb.com/v/a8D74O"), VIDEO_PAGE)
            .unwrap();
        assert_eq!(page.title, "APKH-201 【FANZA限定】範例 & 標題");
        assert_eq!(
            page.cover,
            Some(url("https://c0.jdbstatic.com/covers/a8/a8D74O.jpg"))
        );
        assert_eq!(page.code, "apkh-201");
        // metadata-only：JavDB 不提供播放來源。
        assert!(page.sources.is_empty());
        assert_eq!(page.url, url("https://javdb.com/v/a8D74O"));
    }

    #[test]
    fn falls_back_to_title_tag_and_derives_code() {
        let html = r#"<html><head><title>ABC-123 備援標題 | JavDB 成人影片資料庫</title></head><body></body></html>"#;
        let page = JavDb
            .parse_video_page(&url("https://javdb.com/v/abc12"), html)
            .unwrap();
        assert_eq!(page.title, "ABC-123 備援標題");
        assert_eq!(page.cover, None);
        assert_eq!(page.code, "abc-123");
    }

    #[test]
    fn extracts_declared_player_sources() {
        let html = r#"<html><body>
<h2 class="title is-4"><strong>ABC-123</strong> 標題</h2>
<video poster="https://c0.jdbstatic.com/covers/a8/a8D74O.jpg">
  <source src="/media/preview/index.m3u8?token=1" />
</video>
<meta property="og:video" content="https://cdn.example/trailer.mp4" />
<video src="data:video/mp4;base64,AAAA"></video>
</body></html>"#;
        let page = JavDb
            .parse_video_page(&url("https://javdb.com/v/a8D74O"), html)
            .unwrap();
        let referer = vec![(
            "Referer".to_owned(),
            "https://javdb.com/v/a8D74O".to_owned(),
        )];
        assert_eq!(
            page.sources,
            vec![
                PlaybackSource::Hls {
                    url: url("https://javdb.com/media/preview/index.m3u8?token=1"),
                    headers: referer.clone(),
                },
                PlaybackSource::DirectMp4 {
                    url: url("https://cdn.example/trailer.mp4"),
                    headers: referer,
                },
            ]
        );
    }

    #[test]
    fn reports_missing_title() {
        assert_eq!(
            JavDb.parse_video_page(&url("https://example.com/v/a8D74O"), "<html></html>"),
            Err(SiteError::UnsupportedUrl)
        );
        assert_eq!(
            JavDb.parse_video_page(
                &url("https://javdb.com/v/a8D74O"),
                "<html><body></body></html>"
            ),
            Err(SiteError::MissingField("h2.title"))
        );
    }

    const LISTING_PAGE: &str = r#"<html><body>
<div class="movie-list h cols-4 vcols-8">
  <div class="item">
    <a href="/v/a8D74O" class="box" title="第一標題">
      <div class="cover"><img loading="lazy" src="https://c0.jdbstatic.com/covers/a8/a8D74O.jpg" /></div>
      <div class="video-title"><strong>APKH-201</strong> 第一標題</div>
      <div class="meta">11/25/2026</div>
    </a>
  </div>
  <div class="item">
    <a href="/v/WERQ" class="box" title="第二標題">
      <div class="cover"><img data-src="/covers/we/WERQ.jpg" /></div>
      <div class="video-title">  </div>
      <div class="meta">  </div>
    </a>
  </div>
  <div class="item">
    <a href="/v/a8D74O" class="box" title="重複">
      <div class="video-title">重複</div>
    </a>
  </div>
  <div class="item">
    <a href="/actors/k4MBP" class="box" title="不是影片">
      <div class="video-title">演員</div>
    </a>
  </div>
  <div class="item"><span>沒有連結</span></div>
</div>
</body></html>"#;

    #[test]
    fn parses_listing_cards() {
        let items = JavDb
            .parse_listing(&url("https://javdb.com/"), LISTING_PAGE)
            .unwrap();
        assert_eq!(items.len(), 2);

        assert_eq!(items[0].url.as_str(), "https://javdb.com/v/a8D74O");
        assert_eq!(items[0].title, "APKH-201 第一標題");
        assert_eq!(
            items[0].cover.as_ref().map(Url::as_str),
            Some("https://c0.jdbstatic.com/covers/a8/a8D74O.jpg")
        );
        assert_eq!(items[0].date.as_deref(), Some("11/25/2026"));
        assert_eq!(items[0].duration, None);

        // 沒有標題／日期時退回 anchor 的 title 屬性，封面支援 data-src。
        assert_eq!(items[1].url.as_str(), "https://javdb.com/v/WERQ");
        assert_eq!(items[1].title, "第二標題");
        assert_eq!(
            items[1].cover.as_ref().map(Url::as_str),
            Some("https://javdb.com/covers/we/WERQ.jpg")
        );
        assert_eq!(items[1].date, None);
    }

    #[test]
    fn empty_listing_is_empty() {
        assert!(
            JavDb
                .parse_listing(&url("https://javdb.com/"), "<html><body></body></html>")
                .unwrap()
                .is_empty()
        );
    }
}
