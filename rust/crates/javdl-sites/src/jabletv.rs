//! JableTV adapter。
//!
//! 對照 `upstream/UAV-Downloader/src/uav_downloader/sites/jabletv.py`：
//! - `website_pattern = r'https://jable\.tv/videos/[a-z0-9_-]+/\Z'`
//! - `SiteJableTV_Backup` 的 `fs1.app` 鏡像
//! - `_parse_page`：og:title、og:image、第一個 https m3u8
//! - 列表頁：`JableTVList`（分頁 `?from=N`）與 `JableTVBrowser.fetch_page`（卡片解析）

use javdl_core::identity::{Site, canonical_code, url_slug};
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, VideoPage};

pub struct JableTv;

const HOSTS: &[&str] = &["jable.tv", "fs1.app"];

/// 列表頁接受的 host。原版 `apps/browse.py` 以 `https://(www.)?(jable.tv|fs1.app)/`
/// 判定列表頁，所以接受 `www.` 前綴；影片頁則維持嚴格的無前綴形式。
const LISTING_HOSTS: &[&str] = &["jable.tv", "www.jable.tv", "fs1.app", "www.fs1.app"];

fn is_video_path(path: &str) -> bool {
    let Some(slug) = path
        .strip_prefix("/videos/")
        .and_then(|rest| rest.strip_suffix('/'))
    else {
        return false;
    };
    !slug.is_empty()
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && !slug.contains("//")
}

/// 站點列表頁的下一頁網址。
///
/// 對照 `JableTVList.loadPageAtIndex`：分頁參數是 1 起算的 `from`
/// （`<列表 URL>?from=<頁碼>`；搜尋頁則是 `?q=<關鍵字>&from=<頁碼>`）。
/// 第 1 頁就是原網址；既有 query（`q`、`sort_by`、`t` 等）保留，
/// 已有的 `from` 會被換掉而不是重複附加。
pub fn page_url(base: &Url, page: u32) -> Url {
    if page <= 1 {
        return base.clone();
    }
    let mut url = base.clone();
    let existing: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "from")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (key, value) in &existing {
            pairs.append_pair(key, value);
        }
        pairs.append_pair("from", &page.to_string());
    }
    url
}

impl SiteAdapter for JableTv {
    fn site(&self) -> Site {
        Site::JableTv
    }

    fn mirror_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn matches(&self, url: &Url) -> bool {
        // FetchJAV 接受 www 前綴；UAV 較嚴格。此處依 FetchJAV 行為。
        let host = url.host_str().unwrap_or("");
        let host = host.strip_prefix("www.").unwrap_or(host);
        url.scheme() == "https" && HOSTS.contains(&host) && is_video_path(url.path())
    }

    fn matches_listing(&self, url: &Url) -> bool {
        // 站內任何不是影片頁的頁面都算列表頁：首頁、/latest-updates/、/hot/、
        // /new-release/、/categories/…、/tags/…、/search/… 等。
        url.scheme() == "https"
            && LISTING_HOSTS.contains(&url.host_str().unwrap_or(""))
            && !is_video_path(url.path())
    }

    fn page_url(&self, base: &Url, page: u32) -> Url {
        // 對照原版：搜尋頁用 `&from=N`，分類頁用 `/?from=N`。
        if page <= 1 {
            return base.clone();
        }
        if base.query().is_some() {
            return crate::set_query_param(base, "from", &page.to_string());
        }
        let mut url = base.clone();
        let path = url.path().trim_end_matches('/').to_owned();
        url.set_path(&format!("{path}/"));
        url.set_query(Some(&format!("from={page}")));
        url
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        // 精確擷取，不用貪婪的 `.+`：壓縮成單行的 HTML 會抓到最後一個分隔符。
        let title = capture(r#"og:title"\s+content="([^"]+)""#, html)?
            .ok_or(SiteError::MissingField("og:title"))?;
        let image = capture(r#"og:image"\s+content="([^"]+)""#, html)?;
        let m3u8 =
            find(r#"https://[^\s"']+\.m3u8"#, html)?.ok_or(SiteError::MissingField("m3u8"))?;

        let cover = image.as_deref().and_then(|image| url.join(image).ok());
        let code = canonical_code(&url_slug(url.as_str()));
        Ok(VideoPage {
            url: url.clone(),
            title,
            cover,
            code,
            sources: vec![PlaybackSource::Hls {
                url: Url::parse(&m3u8)?,
                headers: vec![("Referer".to_owned(), url.to_string())],
            }],
        })
    }

    fn parse_listing(&self, url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
        // 對照 `JableTVBrowser.fetch_page`：div.video-img-box 內的
        // div.detail h6 a（網址／標題）、img（data-src 優先、src 備援）、span.label（片長）。
        let cards = selector("div.video-img-box")?;
        let links = selector("div.detail h6 a")?;
        let images = selector("img")?;
        let labels = selector("span.label")?;

        let document = Html::parse_document(html);
        let mut items = Vec::new();
        for card in document.select(&cards) {
            let Some(anchor) = card.select(&links).next() else {
                continue;
            };
            let Some(href) = anchor
                .value()
                .attr("href")
                .map(str::trim)
                .filter(|href| !href.is_empty())
            else {
                continue;
            };
            // 相對網址以列表頁 URL 為基準解析；解析失敗的卡片跳過。
            let Ok(link) = url.join(href) else {
                continue;
            };
            let cover = card.select(&images).next().and_then(|image| {
                let image = image.value();
                let source = image
                    .attr("data-src")
                    .filter(|text| !text.trim().is_empty())
                    .or_else(|| image.attr("src").filter(|text| !text.trim().is_empty()))?;
                url.join(source.trim()).ok()
            });
            let duration = card
                .select(&labels)
                .next()
                .map(|label| element_text(&label))
                .filter(|text| !text.is_empty());
            items.push(ListingItem {
                url: link,
                title: element_text(&anchor),
                cover,
                duration,
                // 列表卡片沒有日期欄位（原版 fetch_page 也不抽）。
                date: None,
            });
        }
        Ok(items)
    }
}

/// 解析固定的 CSS selector；失敗時回可回報的錯誤，不 panic。
fn selector(css: &str) -> Result<Selector, SiteError> {
    Selector::parse(css).map_err(|_| SiteError::Parse(format!("JableTV 選擇器無效: {css}")))
}

/// 取元素所有子文字並去除前後空白。
fn element_text(element: &ElementRef<'_>) -> String {
    element.text().collect::<String>().trim().to_owned()
}

fn capture(pattern: &str, text: &str) -> Result<Option<String>, SiteError> {
    let regex = fancy_regex::Regex::new(pattern).map_err(|_| SiteError::MissingField("regex"))?;
    let captures = regex
        .captures(text)
        .map_err(|_| SiteError::MissingField("regex"))?;
    Ok(captures.and_then(|captures| captures.get(1).map(|group| group.as_str().to_owned())))
}

fn find(pattern: &str, text: &str) -> Result<Option<String>, SiteError> {
    let regex = fancy_regex::Regex::new(pattern).map_err(|_| SiteError::MissingField("regex"))?;
    let found = regex
        .find(text)
        .map_err(|_| SiteError::MissingField("regex"))?;
    Ok(found.map(|match_| match_.as_str().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<html><head>
<meta property="og:title" content="ABC-123 標題" />
<meta property="og:image" content="https://img.example/cover.jpg" />
</head><body>
<script>var source = "https://cdn.example/video/index.m3u8";</script>
</body></html>"#;

    const LISTING: &str = r#"<html><body>
<div id="list_videos_common_videos_list">
  <div class="video-img-box mb-e-20">
    <div class="img-box cover-md">
      <a href="/videos/abc-123/">
        <img class="lazyload" data-src="https://img.example/abc.jpg" src="https://img.example/placeholder.jpg" />
        <span class="label">12:34</span>
      </a>
    </div>
    <div class="detail">
      <h6 class="title"><a href="/videos/abc-123/">ABC-123 標題</a></h6>
    </div>
  </div>
  <div class="video-img-box mb-e-20">
    <div class="img-box cover-md">
      <a href="/videos/def-456/">
        <img src="https://img.example/def.jpg" />
      </a>
    </div>
    <div class="detail">
      <h6 class="title"><a href="/videos/def-456/">DEF-456 標題</a></h6>
    </div>
  </div>
</div>
</body></html>"#;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn video_url() -> Url {
        url("https://jable.tv/videos/abc-123/")
    }

    #[test]
    fn matches_canonical_video_urls() {
        let adapter = JableTv;
        assert!(adapter.matches(&video_url()));
        assert!(adapter.matches(&url("https://fs1.app/videos/abc_1-2/")));
        assert!(!adapter.matches(&url("http://jable.tv/videos/abc-123/")));
        assert!(adapter.matches(&url("https://www.jable.tv/videos/abc-123/")));
        assert!(!adapter.matches(&url("https://jable.tv/videos/abc-123")));
        assert!(!adapter.matches(&url("https://jable.tv/videos/ABC-123/")));
        assert!(!adapter.matches(&url("https://jable.tv/tags/abc/")));
    }

    #[test]
    fn matches_listing_pages() {
        let adapter = JableTv;
        for listing in [
            "https://jable.tv/",
            "https://www.jable.tv/latest-updates/",
            "https://jable.tv/hot/",
            "https://jable.tv/new-release/",
            "https://fs1.app/categories/xxx/",
            "https://www.fs1.app/tags/abc/",
            "https://jable.tv/search/?q=abc",
        ] {
            assert!(adapter.matches_listing(&url(listing)), "{listing}");
        }
        assert!(!adapter.matches_listing(&video_url()));
        assert!(!adapter.matches_listing(&url("http://jable.tv/hot/")));
        assert!(!adapter.matches_listing(&url("https://example.com/hot/")));
    }

    #[test]
    fn parses_video_page() {
        let parsed = JableTv.parse_video_page(&video_url(), PAGE).unwrap();
        assert_eq!(parsed.title, "ABC-123 標題");
        assert_eq!(
            parsed.cover,
            Some(Url::parse("https://img.example/cover.jpg").unwrap())
        );
        assert_eq!(parsed.code, "abc-123");
        match &parsed.sources[0] {
            PlaybackSource::Hls { url, .. } => {
                assert_eq!(url.as_str(), "https://cdn.example/video/index.m3u8");
            }
            other => panic!("預期 HLS，得到 {other:?}"),
        }
    }

    #[test]
    fn reports_missing_fields() {
        let url = video_url();
        assert_eq!(
            JableTv.parse_video_page(&url, "<html></html>"),
            Err(SiteError::MissingField("og:title"))
        );
        let no_m3u8 = r#"<meta property="og:title" content="x" />"#;
        assert_eq!(
            JableTv.parse_video_page(&url, no_m3u8),
            Err(SiteError::MissingField("m3u8"))
        );
    }

    #[test]
    fn parses_listing_cards() {
        let items = JableTv
            .parse_listing(&url("https://jable.tv/latest-updates/"), LISTING)
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url.as_str(), "https://jable.tv/videos/abc-123/");
        assert_eq!(items[0].title, "ABC-123 標題");
        assert_eq!(items[0].cover, Some(url("https://img.example/abc.jpg")));
        assert_eq!(items[0].duration.as_deref(), Some("12:34"));
        assert_eq!(items[0].date, None);
        // 沒有 data-src 時退回 src；沒有 span.label 時片長為 None。
        assert_eq!(items[1].url.as_str(), "https://jable.tv/videos/def-456/");
        assert_eq!(items[1].cover, Some(url("https://img.example/def.jpg")));
        assert_eq!(items[1].duration, None);
    }

    #[test]
    fn skips_cards_without_links() {
        let html = r#"
<div class="video-img-box"><div class="detail"><h6><a>沒有 href</a></h6></div></div>
<div class="video-img-box"><div class="detail"><h6>沒有連結</h6></div><img data-src="https://img.example/x.jpg" /></div>
<div class="video-img-box"><div class="detail"><h6><a href="/videos/ok-1/">OK</a></h6></div></div>"#;
        let items = JableTv
            .parse_listing(&url("https://jable.tv/hot/"), html)
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://jable.tv/videos/ok-1/");
        assert_eq!(items[0].title, "OK");
    }

    #[test]
    fn missing_image_is_none() {
        let html = r#"<div class="video-img-box">
  <div class="detail"><h6><a href="/videos/no-img-1/">沒有圖</a></h6></div>
</div>"#;
        let items = JableTv
            .parse_listing(&url("https://jable.tv/hot/"), html)
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].cover, None);
    }

    #[test]
    fn resolves_relative_listing_urls() {
        let html = r#"
<div class="video-img-box">
  <img data-src="../media/cover.jpg" />
  <div class="detail"><h6><a href="../videos/rel-1/">相對</a></h6></div>
</div>
<div class="video-img-box">
  <div class="detail"><h6><a href="/videos/rel-2/">根相對</a></h6></div>
</div>"#;
        let items = JableTv
            .parse_listing(&url("https://jable.tv/latest-updates/"), html)
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url.as_str(), "https://jable.tv/videos/rel-1/");
        assert_eq!(
            items[0].cover,
            Some(url("https://jable.tv/media/cover.jpg"))
        );
        assert_eq!(items[1].url.as_str(), "https://jable.tv/videos/rel-2/");
    }

    #[test]
    fn empty_listing_is_empty() {
        assert!(
            JableTv
                .parse_listing(&url("https://jable.tv/hot/"), "<html><body></body></html>")
                .unwrap()
                .is_empty()
        );
        assert!(
            JableTv
                .parse_listing(
                    &url("https://jable.tv/hot/"),
                    r#"<div id="list_videos_common_videos_list"></div>"#
                )
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn page_url_first_page_is_unchanged() {
        let base = url("https://jable.tv/latest-updates/");
        assert_eq!(page_url(&base, 0).as_str(), base.as_str());
        assert_eq!(page_url(&base, 1).as_str(), base.as_str());
    }

    #[test]
    fn page_url_appends_from() {
        assert_eq!(
            page_url(&url("https://jable.tv/latest-updates/"), 3).as_str(),
            "https://jable.tv/latest-updates/?from=3"
        );
        // 搜尋頁：保留 q，加上 from。
        assert_eq!(
            page_url(&url("https://jable.tv/search/?q=abc"), 2).as_str(),
            "https://jable.tv/search/?q=abc&from=2"
        );
        // 既有排序與 from 都保留／更新，不重複。
        assert_eq!(
            page_url(&url("https://jable.tv/hot/?t=week&from=2"), 4).as_str(),
            "https://jable.tv/hot/?t=week&from=4"
        );
    }
}
