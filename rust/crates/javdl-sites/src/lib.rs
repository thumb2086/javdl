//! 站點 adapter：影片頁解析與站點註冊。
//!
//! 對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/`
//! - `upstream/FetchJAV_Public/M3U8Sites/`

pub mod catalog;
pub mod hanime1_tags;
pub mod jabletv;
pub mod missav;
pub mod packer;
pub mod sidebar_data;

// 站點移植中；子代理各自只改自己的檔案。
pub mod hanime1;
pub mod hanimetv;
pub mod huangguo;
pub mod javdb;
pub mod porn91;
pub mod supjav;
pub mod tnaflix;

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use javdl_core::identity::Site;
use javdl_http::HttpClient;
use url::Url;

/// 站點 adapter 的 async 回傳型別（為了讓 trait 保持 dyn-compatible）。
pub type SiteFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "JableTV、MissAV adapter 已移植";

// ── 模型 ────────────────────────────────────────────────────────

/// 一個可下載的播放來源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackSource {
    Hls {
        url: Url,
        headers: Vec<(String, String)>,
    },
    DirectMp4 {
        url: Url,
        headers: Vec<(String, String)>,
    },
    /// 播放器入口：需要站點 adapter 再解析（例如 SupJav 的 `data-link` token）。
    Embed { server: String, token: String },
}

/// 從影片頁解析出來的資訊。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoPage {
    /// 影片頁網址。
    pub url: Url,
    /// 原始標題（尚未做檔名清理）。
    pub title: String,
    pub cover: Option<Url>,
    /// 正規化番號；無法辨識時為空字串。
    pub code: String,
    /// 已解析或待解析的來源。
    pub sources: Vec<PlaybackSource>,
}

/// 一筆列表頁的影片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingItem {
    pub url: Url,
    pub title: String,
    pub cover: Option<Url>,
    /// 原站顯示的片長字串。
    pub duration: Option<String>,
    /// 原站顯示的日期字串。
    pub date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteError {
    /// 不是這個 adapter 支援的網址。
    UnsupportedUrl,
    /// 頁面缺少必要欄位（可能被阻擋或改版）。
    MissingField(&'static str),
    InvalidUrl(url::ParseError),
    /// 站方回應無法解析。
    Parse(String),
}

impl fmt::Display for SiteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SiteError::UnsupportedUrl => write!(f, "不支援的網址"),
            SiteError::MissingField(field) => {
                write!(f, "頁面缺少欄位: {field}（可能被阻擋或改版）")
            }
            SiteError::InvalidUrl(error) => write!(f, "網址無效: {error}"),
            SiteError::Parse(message) => write!(f, "頁面解析失敗: {message}"),
        }
    }
}

impl std::error::Error for SiteError {}

impl From<url::ParseError> for SiteError {
    fn from(error: url::ParseError) -> Self {
        SiteError::InvalidUrl(error)
    }
}

// ── Adapter 介面 ───────────────────────────────────────────────

pub trait SiteAdapter: Send + Sync {
    fn site(&self) -> Site;

    /// 這個網址是否屬於本站的影片頁。
    fn matches(&self, url: &Url) -> bool;

    /// 解析影片頁 HTML。只做純字串處理。
    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError>;

    /// 這個網址是否是本站的列表／搜尋頁。
    fn matches_listing(&self, _url: &Url) -> bool {
        false
    }

    /// 解析列表頁 HTML，取出影片卡片。
    fn parse_listing(&self, _url: &Url, _html: &str) -> Result<Vec<ListingItem>, SiteError> {
        Err(SiteError::UnsupportedUrl)
    }

    /// 抓播放清單、分段與圖片時要帶的 header（例如 Referer）。
    fn media_headers(&self, _page: &Url) -> Vec<(String, String)> {
        Vec::new()
    }

    /// 每部影片的分段 worker 上限（對照原版 `segment_worker_cap`）。
    fn segment_worker_cap(&self) -> Option<usize> {
        None
    }

    /// 本站的鏡像主機（被 Cloudflare 或其他原因阻擋時輪替用）。
    fn mirror_hosts(&self) -> &'static [&'static str] {
        &[]
    }

    /// 列表頁第 `page` 頁的網址（對照原版各站點的 `page_url`）。
    ///
    /// 預設加上（或取代）`page` 查詢參數；站點規則不同時各自覆寫。
    fn page_url(&self, base: &Url, page: u32) -> Url {
        with_page_param(base, page)
    }

    /// 把 `Embed` 入口解析成真正的播放來源。
    ///
    /// 預設只回傳已解析的 HLS／MP4，忽略 Embed。
    fn resolve_sources<'a>(
        &'a self,
        _client: &'a HttpClient,
        page: &'a VideoPage,
        _html: &'a str,
    ) -> SiteFuture<'a, Result<Vec<PlaybackSource>, SiteError>> {
        Box::pin(async move {
            Ok(page
                .sources
                .iter()
                .filter(|source| !matches!(source, PlaybackSource::Embed { .. }))
                .cloned()
                .collect())
        })
    }
}

/// 建立內建 adapter 清單。
pub fn default_adapters() -> Vec<Box<dyn SiteAdapter>> {
    vec![
        Box::new(jabletv::JableTv) as Box<dyn SiteAdapter>,
        Box::new(missav::MissAv),
        Box::new(hanime1::Hanime1),
        Box::new(huangguo::Huangguo),
        Box::new(javdb::JavDb),
        Box::new(hanimetv::HanimeTv),
        Box::new(tnaflix::TnaFlix),
        Box::new(porn91::Porn91),
        // SupJav 目前站方不可用（連 curl_cffi 也 403），暫不註冊。
        // adapter 保留在 supjav.rs，站方恢復後加回來即可。
    ]
}

/// 找出第一個支援這個網址的 adapter。
pub fn adapter_for<'a>(
    adapters: &'a [Box<dyn SiteAdapter>],
    url: &Url,
) -> Option<&'a dyn SiteAdapter> {
    adapters
        .iter()
        .find(|adapter| adapter.matches(url))
        .map(|adapter| adapter.as_ref())
}

/// 找出支援這個列表頁的 adapter。
pub fn adapter_for_listing<'a>(
    adapters: &'a [Box<dyn SiteAdapter>],
    url: &Url,
) -> Option<&'a dyn SiteAdapter> {
    adapters
        .iter()
        .find(|adapter| adapter.matches_listing(url))
        .map(|adapter| adapter.as_ref())
}

// ── 分頁 ──────────────────────────────────────────────────────

/// 設定（或取代）一個查詢參數。
pub fn set_query_param(base: &Url, key: &str, value: &str) -> Url {
    let mut url = base.clone();
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(existing, _)| existing != key)
        .map(|(existing, value)| (existing.into_owned(), value.into_owned()))
        .collect();
    {
        let mut query = url.query_pairs_mut();
        query.clear();
        for (existing, value) in &pairs {
            query.append_pair(existing, value);
        }
        query.append_pair(key, value);
    }
    url
}

/// 通用分頁：加上（或取代）`page` 查詢參數；第 1 頁回傳原網址。
pub fn with_page_param(base: &Url, page: u32) -> Url {
    if page <= 1 {
        return base.clone();
    }
    set_query_param(base, "page", &page.to_string())
}

/// 列表頁第 `page` 頁的網址；找不到 adapter 時用通用的 `page` 參數。
pub fn listing_page_url(url: &Url, page: u32) -> Url {
    let adapters = default_adapters();
    match adapter_for_listing(&adapters, url) {
        Some(adapter) => adapter.page_url(url, page),
        None => with_page_param(url, page),
    }
}

/// 同一網址在該站所有鏡像主機的版本（原主機優先；對照原版 `fetch_with_mirrors`）。
pub fn mirror_urls(url: &Url) -> Vec<Url> {
    let adapters = default_adapters();
    let adapter = adapter_for(&adapters, url).or_else(|| adapter_for_listing(&adapters, url));
    let Some(adapter) = adapter else {
        return vec![url.clone()];
    };
    let mut urls = vec![url.clone()];
    for host in adapter.mirror_hosts() {
        let host = host.strip_prefix("www.").unwrap_or(host);
        let current = url
            .host_str()
            .unwrap_or("")
            .strip_prefix("www.")
            .unwrap_or(url.host_str().unwrap_or(""));
        if host == current {
            continue;
        }
        let mut candidate = url.clone();
        if candidate.set_host(Some(host)).is_ok() && !urls.contains(&candidate) {
            urls.push(candidate);
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn registry_finds_jabletv() {
        let adapters = default_adapters();
        let url = Url::parse("https://jable.tv/videos/abc-123/").unwrap();
        assert_eq!(adapter_for(&adapters, &url).unwrap().site(), Site::JableTv);

        let other = Url::parse("https://example.com/videos/abc-123/").unwrap();
        assert!(adapter_for(&adapters, &other).is_none());
    }

    #[test]
    fn page_urls_follow_site_rules() {
        // 第 1 頁就是原網址。
        for base in [
            "https://missav.ai/dm1/new",
            "https://jable.tv/new-release/",
            "https://hanime1.me/?genre=abc",
        ] {
            assert_eq!(listing_page_url(&url(base), 1).as_str(), base);
        }

        // MissAV：加上 page 參數。
        assert_eq!(
            listing_page_url(&url("https://missav.ai/dm1/new"), 2).as_str(),
            "https://missav.ai/dm1/new?page=2"
        );
        // 已有參數時用 &，並取代舊的 page。
        assert_eq!(
            listing_page_url(&url("https://missav.ai/dm1/new?page=2&sort=hot"), 3).as_str(),
            "https://missav.ai/dm1/new?sort=hot&page=3"
        );

        // JableTV：分類頁用 /?from=N，搜尋頁用 &from=N。
        assert_eq!(
            listing_page_url(&url("https://jable.tv/new-release/"), 2).as_str(),
            "https://jable.tv/new-release/?from=2"
        );
        assert_eq!(
            listing_page_url(&url("https://jable.tv/search/abc/?q=x"), 2).as_str(),
            "https://jable.tv/search/abc/?q=x&from=2"
        );
    }

    #[test]
    fn mirror_urls_prefers_original_host() {
        let original = url("https://missav.ai/ssis-413");
        let urls = mirror_urls(&original);
        assert_eq!(urls[0], original);
        assert!(urls.iter().any(|url| url.host_str() == Some("missav.ws")));
        // 未知站點只有原網址。
        let unknown = url("https://example.com/a");
        assert_eq!(mirror_urls(&unknown), vec![unknown]);
    }

    #[test]
    fn supjav_and_tnaflix_page_urls() {
        let supjav = supjav::SupJav;
        assert_eq!(
            supjav
                .page_url(&url("https://supjav.com/zh/category/abc"), 2)
                .as_str(),
            "https://supjav.com/zh/category/abc/page/2"
        );
        assert_eq!(
            supjav
                .page_url(&url("https://supjav.com/zh/?s=abc"), 2)
                .as_str(),
            "https://supjav.com/zh/page/2/?s=abc"
        );

        let tnaflix = tnaflix::TnaFlix;
        assert_eq!(
            tnaflix
                .page_url(&url("https://www.tnaflix.com/new"), 3)
                .as_str(),
            "https://www.tnaflix.com/new/3"
        );
        // 路徑尾端是數字時取代，不累加。
        assert_eq!(
            tnaflix
                .page_url(&url("https://www.tnaflix.com/new/2"), 3)
                .as_str(),
            "https://www.tnaflix.com/new/3"
        );
    }
}
