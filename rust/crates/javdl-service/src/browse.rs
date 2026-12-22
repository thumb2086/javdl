//! 站點瀏覽：抓列表頁並交給 adapter 解析。

use anyhow::{Result, anyhow};
use javdl_http::HttpClient;
use javdl_sites::{ListingItem, adapter_for_listing, default_adapters, listing_page_url};
use url::Url;

/// 一次列表頁的結果。
#[derive(Debug, Clone)]
pub struct BrowseResult {
    pub items: Vec<ListingItem>,
    /// 抓頁面與圖片時建議帶的 header（例如 Referer）。
    pub headers: Vec<(String, String)>,
}

/// 抓取列表頁的第 `page` 頁（第 1 頁即原網址）。
///
/// 分頁網址由站點 adapter 決定（例如 JableTV 用 `from=`、SupJav 用 `/page/N`）。
pub async fn browse_at(client: &HttpClient, url: &Url, page: u32) -> Result<BrowseResult> {
    let url = listing_page_url(url, page);
    browse(client, &url).await
}

/// 跨站搜尋：每個站點用它的搜尋網址平行抓取；單站失敗不影響其他站。
///
/// 回傳順序固定為站點註冊順序，方便介面穩定顯示。
pub async fn search_all(
    client: &HttpClient,
    query: &str,
) -> Vec<(javdl_core::identity::Site, Result<BrowseResult>)> {
    use javdl_core::identity::Site;

    let sites = [
        Site::JableTv,
        Site::MissAv,
        Site::Hanime1,
        Site::Huangguo,
        Site::HanimeTv,
        Site::TnaFlix,
        Site::Porn91,
        Site::JavDb,
    ];
    let mut tasks = Vec::new();
    for site in sites {
        let Some(url) = javdl_sites::catalog::search_url(site, query) else {
            continue;
        };
        let client = client.clone();
        tasks.push((
            site,
            tokio::spawn(async move { browse(&client, &url).await }),
        ));
    }
    let mut results = Vec::new();
    for (site, task) in tasks {
        let result = match task.await {
            Ok(result) => result,
            Err(error) => Err(anyhow!("搜尋工作失敗: {error}")),
        };
        results.push((site, result));
    }
    results
}

/// 抓取並解析一個列表頁。
pub async fn browse(client: &HttpClient, url: &Url) -> Result<BrowseResult> {
    let adapters = default_adapters();
    let adapter =
        adapter_for_listing(&adapters, url).ok_or_else(|| anyhow!("不支援的列表網址: {url}"))?;

    // 先拜訪站點根目錄，讓 session cookie（Cloudflare 等）有機會建立。
    // 失敗不影響後續，真正的錯誤由列表頁請求回報。
    if let Some(host) = url.host_str()
        && let Ok(root) = Url::parse(&format!("{}://{host}/", url.scheme()))
    {
        let _ = client.get_bytes(&root, None).await;
    }

    let page = crate::fetch::fetch_with_mirrors(client, url, &[])
        .await
        .map_err(|error| anyhow!("{error:#}"))?;
    let html = String::from_utf8_lossy(&page.bytes);
    let items = adapter
        .parse_listing(&page.final_url, &html)
        .map_err(anyhow::Error::from)?;
    Ok(BrowseResult {
        items,
        headers: adapter.media_headers(url),
    })
}
