//! 帶鏡像輪替的頁面抓取（對照原版 `fetch_with_mirrors`）。
//!
//! 同一個站點可能有多個鏡像網域；某個鏡像被 Cloudflare 攔截或連線失敗時，
//! 換下一個鏡像再試。原版第二輪會清 cookie；這裡沒有清 cookie 的介面，
//! 只做一次輪替（差異記錄在 `rust/AUDIT.md`）。

use anyhow::{Result, anyhow};
use javdl_http::HttpClient;
use url::Url;

/// 抓取頁面；遇到 Cloudflare 攔截頁或錯誤時換下一個鏡像。
pub async fn fetch_with_mirrors(
    client: &HttpClient,
    url: &Url,
    headers: &[(String, String)],
) -> Result<javdl_http::Downloaded> {
    let mut last_error = None;
    for candidate in javdl_sites::mirror_urls(url) {
        match client
            .get_bytes_with_headers(&candidate, None, headers)
            .await
        {
            Ok(page) if !javdl_http::is_cf_interstitial(&page.bytes) => return Ok(page),
            Ok(_) => {
                last_error = Some(anyhow!(
                    "{candidate} 被 Cloudflare 攔截（請在設定填入 cf_clearance）"
                ));
            }
            Err(javdl_http::HttpError::Status(403)) => {
                last_error = Some(anyhow!(
                    "{candidate}: HTTP 403（可能是 Cloudflare；請在設定填入 cf_clearance）"
                ));
            }
            Err(error) => last_error = Some(anyhow!("{candidate}: {error}")),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("取得頁面失敗: {url}")))
}
