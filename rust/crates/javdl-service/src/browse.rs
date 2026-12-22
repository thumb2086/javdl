//! 站點瀏覽：抓列表頁並交給 adapter 解析。

use anyhow::{Result, anyhow};
use javdl_http::HttpClient;
use javdl_sites::{ListingItem, adapter_for_listing, default_adapters};
use url::Url;

/// 一次列表頁的結果。
#[derive(Debug, Clone)]
pub struct BrowseResult {
    pub items: Vec<ListingItem>,
    /// 抓頁面與圖片時建議帶的 header（例如 Referer）。
    pub headers: Vec<(String, String)>,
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

    let page = client
        .get_bytes(url, None)
        .await
        .map_err(|error| match error {
            javdl_http::HttpError::Status(403) => anyhow!(
                "取得列表頁失敗: {url}（HTTP 403，可能是 Cloudflare；請在設定填入 cf_clearance）"
            ),
            other => anyhow!("取得列表頁失敗: {url}: {other}"),
        })?;
    let html = String::from_utf8_lossy(&page.bytes);
    let items = adapter
        .parse_listing(&page.final_url, &html)
        .map_err(anyhow::Error::from)?;
    Ok(BrowseResult {
        items,
        headers: adapter.media_headers(url),
    })
}
