//! 站點 adapter：影片頁解析與站點註冊。
//!
//! 對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/`
//! - `upstream/FetchJAV_Public/M3U8Sites/`

pub mod catalog;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_finds_jabletv() {
        let adapters = default_adapters();
        let url = Url::parse("https://jable.tv/videos/abc-123/").unwrap();
        assert_eq!(adapter_for(&adapters, &url).unwrap().site(), Site::JableTv);

        let other = Url::parse("https://example.com/videos/abc-123/").unwrap();
        assert!(adapter_for(&adapters, &other).is_none());
    }
}
