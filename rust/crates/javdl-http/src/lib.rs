//! 共用 HTTP client 與 TLS 指紋模擬。
//!
//! 對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/base.py`（requests／curl_cffi session）
//! - `upstream/FetchJAV_Public/M3U8Sites/M3U8Crawler.py`（cf_clearance override）
//!
//! 依賴研究：`rust/research/http-hls.md`。
//! `wreq` 走 BoringSSL，可做 JA3／JA4 與 HTTP/2 指紋模擬。

use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use futures_util::StreamExt;
use url::Url;
use wreq::cookie::Jar;
use wreq_util::{Emulation, Profile};

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "wreq client、代理、Cookie 覆寫、分段下載已移植";

/// 共用的瀏覽器 User-Agent。
///
/// Cloudflare 的 `cf_clearance` 與取得時的 UA 綁定；登入視窗與 HTTP
/// 請求必須使用同一個字串。
pub const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36";

// ── Windows 系統代理 ─────────────────────────────────────────

/// 讀取 Windows 系統代理（WinINet 設定）。
///
/// 只支援固定代理；PAC（AutoConfigURL）需要執行腳本，無法直接轉成代理網址，會回傳 `None`。
/// 非 Windows 平台一律回傳 `None`。
pub fn system_proxy() -> Option<String> {
    #[cfg(windows)]
    {
        fn query(name: &str) -> Option<String> {
            let output = std::process::Command::new("reg")
                .args([
                    "query",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
                    "/v",
                    name,
                ])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.lines()
                .find(|line| line.trim_start().starts_with(name))
                .and_then(|line| line.split_whitespace().last().map(str::to_owned))
        }

        let enabled = query("ProxyEnable")
            .map(|value| value.trim().eq_ignore_ascii_case("0x1") || value.trim() == "1")
            .unwrap_or(false);
        if !enabled {
            return None;
        }
        parse_proxy_server(&query("ProxyServer")?)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 把 WinINet 的 `ProxyServer` 值轉成代理網址。
///
/// 形式可能是 `host:port`，或 `http=host:port;https=host:port;socks=host:port`。
pub fn parse_proxy_server(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if !value.contains('=') {
        return Some(format!("http://{value}"));
    }
    let mut http = None;
    let mut socks = None;
    for entry in value.split(';') {
        let Some((scheme, address)) = entry.split_once('=') else {
            continue;
        };
        let address = address.trim();
        if address.is_empty() {
            continue;
        }
        match scheme.trim().to_ascii_lowercase().as_str() {
            "http" | "https" => {
                http.get_or_insert(address.to_owned());
            }
            "socks" => socks = Some(address.to_owned()),
            _ => {}
        }
    }
    http.map(|address| format!("http://{address}"))
        .or_else(|| socks.map(|address| format!("socks5h://{address}")))
}

/// 是否為 Cloudflare 的攔截頁：HTTP 200，但內容是 challenge 而不是真正的頁面。
pub fn is_cf_interstitial(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8192)];
    let text = String::from_utf8_lossy(head).to_ascii_lowercase();
    text.contains("just a moment")
        || text.contains("cf_chl")
        || text.contains("challenge-platform")
        || text.contains("_cf_chl_opt")
}

/// 由名稱取得瀏覽器指紋 profile（診斷用；未知名稱回 `None`）。
pub fn profile_from_name(name: &str) -> Option<Profile> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "chrome100" => Profile::Chrome100,
        "chrome104" => Profile::Chrome104,
        "chrome110" => Profile::Chrome110,
        "chrome116" => Profile::Chrome116,
        "chrome120" => Profile::Chrome120,
        "chrome124" => Profile::Chrome124,
        "chrome127" => Profile::Chrome127,
        "chrome131" => Profile::Chrome131,
        "chrome136" => Profile::Chrome136,
        "chrome140" => Profile::Chrome140,
        "chrome143" => Profile::Chrome143,
        "chrome146" => Profile::Chrome146,
        "chrome147" | "chrome" => Profile::Chrome147,
        "chrome148" => Profile::Chrome148,
        "chrome149" => Profile::Chrome149,
        "edge145" => Profile::Edge145,
        _ => return None,
    })
}

// ── 設定 ─────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// 自訂 User-Agent；`None` 表示用模擬瀏覽器 profile 的預設值。
    pub user_agent: Option<String>,
    /// 瀏覽器指紋 profile。
    pub profile: Profile,
    /// 代理網址：http、https、socks4、socks4a、socks5、socks5h。
    pub proxy: Option<String>,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            user_agent: None,
            profile: Profile::Chrome147,
            proxy: None,
        }
    }
}

// ── 錯誤 ─────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum HttpError {
    Transport(wreq::Error),
    /// 非 2xx 的 HTTP 狀態。
    Status(u16),
    /// 無效的 HTTP method。
    InvalidMethod,
    /// 伺服器忽略 Range，回傳完整內容。
    RangeIgnored,
    /// 本機寫入失敗。
    Io(std::io::Error),
    /// 使用者取消。
    Cancelled,
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HttpError::Transport(error) => write!(f, "HTTP 連線失敗: {error}"),
            HttpError::Status(status) => write!(f, "HTTP {status}"),
            HttpError::InvalidMethod => write!(f, "無效的 HTTP method"),
            HttpError::RangeIgnored => write!(f, "伺服器忽略 Range 請求"),
            HttpError::Io(error) => write!(f, "寫入失敗: {error}"),
            HttpError::Cancelled => write!(f, "已取消"),
        }
    }
}

impl std::error::Error for HttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HttpError::Transport(error) => Some(error),
            HttpError::Io(error) => Some(error),
            HttpError::Status(_)
            | HttpError::InvalidMethod
            | HttpError::RangeIgnored
            | HttpError::Cancelled => None,
        }
    }
}

impl From<std::io::Error> for HttpError {
    fn from(error: std::io::Error) -> Self {
        HttpError::Io(error)
    }
}

impl From<wreq::Error> for HttpError {
    fn from(error: wreq::Error) -> Self {
        HttpError::Transport(error)
    }
}

// ── Client ──────────────────────────────────────────────────────

/// 某個 host 的明確覆寫（Cloudflare clearance 等）。
///
/// `cf_clearance` 必須與取得時的 User-Agent 成對使用，所以兩者一起存。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieOverride {
    pub cookie: String,
    pub user_agent: Option<String>,
}

/// 可共用的 HTTP client。
///
/// `wreq::Client` 內部是 Arc，clone 很便宜；Cookie jar 與覆寫表也共用。
#[derive(Clone)]
pub struct HttpClient {
    client: wreq::Client,
    jar: Arc<Jar>,
    /// 依 host 明確覆寫的 `Cookie`／`User-Agent` header（例如 `cf_clearance`）。
    cookie_overrides: Arc<RwLock<HashMap<String, CookieOverride>>>,
}

impl HttpClient {
    pub fn new(options: ClientOptions) -> Result<Self, HttpError> {
        let jar = Arc::new(Jar::default());
        let emulation = Emulation::builder().profile(options.profile).build();
        let mut builder = wreq::Client::builder()
            .cookie_provider(jar.clone())
            .emulation(emulation)
            // wreq 預設「不跟隨重導向」，瀏覽器行為要明確設定。
            .redirect(wreq::redirect::Policy::limited(10));
        if let Some(user_agent) = options.user_agent {
            builder = builder.user_agent(user_agent);
        }
        if let Some(proxy) = options.proxy {
            builder = builder.proxy(wreq::Proxy::all(proxy)?);
        }
        Ok(Self {
            client: builder.build()?,
            jar,
            cookie_overrides: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    pub fn jar(&self) -> &Arc<Jar> {
        &self.jar
    }

    /// 設定或清除某個 host 的 `Cookie` header 覆寫值。
    pub fn set_cookie_override(&self, host: &str, value: Option<String>) {
        self.set_override(
            host,
            value.map(|cookie| CookieOverride {
                cookie,
                user_agent: None,
            }),
        );
    }

    /// 設定或清除某個 host 的完整覆寫（Cookie＋User-Agent）。
    pub fn set_override(&self, host: &str, value: Option<CookieOverride>) {
        let mut overrides = self
            .cookie_overrides
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match value {
            Some(value) => {
                overrides.insert(host.to_lowercase(), value);
            }
            None => {
                overrides.remove(&host.to_lowercase());
            }
        }
    }

    fn cookie_override(&self, url: &Url) -> Option<CookieOverride> {
        let host = url.host_str()?.to_lowercase();
        self.cookie_overrides
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&host)
            .cloned()
    }

    /// 套用 host 覆寫：Cookie 與（必要時）配對的 User-Agent。
    fn apply_override(&self, mut request: wreq::RequestBuilder, url: &Url) -> wreq::RequestBuilder {
        if let Some(override_) = self.cookie_override(url) {
            if !override_.cookie.is_empty() {
                request = request.header(wreq::header::COOKIE, override_.cookie);
            }
            if let Some(user_agent) = override_.user_agent {
                request = request.header(wreq::header::USER_AGENT, user_agent);
            }
        }
        request
    }

    /// 下載完整內容，或指定 byte range。
    ///
    /// Range 被伺服器忽略時會回 `200` 與完整內容；呼叫端要用
    /// [`Downloaded::is_partial`] 判斷，不能假設一定是 `206`。
    pub async fn get_bytes(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
    ) -> Result<Downloaded, HttpError> {
        self.get_bytes_with_headers(url, range, &[]).await
    }

    /// 同上，但可帶自訂 header（例如站點的 Referer）。
    ///
    /// 明確的 Cookie 覆寫與 Range header 會在自訂 header 之後套用，確保不被蓋掉。
    pub async fn get_bytes_with_headers(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
        headers: &[(String, String)],
    ) -> Result<Downloaded, HttpError> {
        let mut all = headers.to_vec();
        if let Some((start, end)) = range {
            all.push(("Range".to_owned(), format!("bytes={start}-{end}")));
            // 壓縮會讓 byte offset 與內容對不上。
            all.push(("Accept-Encoding".to_owned(), "identity".to_owned()));
        }
        self.request("GET", url, &all, None).await
    }

    /// 只帶 Range 的下載：`bytes={start}-[{end}]`。
    pub async fn get_range(
        &self,
        url: &Url,
        start: u64,
        end: Option<u64>,
        headers: &[(String, String)],
    ) -> Result<Downloaded, HttpError> {
        let mut all = headers.to_vec();
        let range = match end {
            Some(end) => format!("bytes={start}-{end}"),
            None => format!("bytes={start}-"),
        };
        all.push(("Range".to_owned(), range));
        all.push(("Accept-Encoding".to_owned(), "identity".to_owned()));
        self.request("GET", url, &all, None).await
    }

    /// 通用請求：method、headers、optional body。    ///
    /// 對照原版：POST 用於播放器 API（例如黃果的 `/api/videos/{id}/episodes/{ep}/playback`）。
    ///
    /// GET 是幂等的，連線層錯誤會重試 2 次（對照原版 requests adapter 的 max_retries）。
    pub async fn request(
        &self,
        method: &str,
        url: &Url,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<Downloaded, HttpError> {
        let method =
            wreq::Method::from_bytes(method.as_bytes()).map_err(|_| HttpError::InvalidMethod)?;
        let retrying = method == wreq::Method::GET;
        let mut attempt = 0;
        let response = loop {
            attempt += 1;
            let mut request = self.client.request(method.clone(), url.as_str());
            for (name, value) in headers {
                request = request.header(name.as_str(), value.as_str());
            }
            request = self.apply_override(request, url);
            if let Some(body) = body {
                request = request.body(body.to_vec());
            }
            match request.send().await {
                Ok(response) => break response,
                Err(error) if retrying && attempt < 3 && error.is_connect() => {
                    tokio::time::sleep(std::time::Duration::from_millis(300 * attempt)).await;
                }
                Err(error) => return Err(error.into()),
            }
        };
        let status = response.status();
        if !status.is_success() {
            return Err(HttpError::Status(status.as_u16()));
        }
        let is_partial = status == wreq::StatusCode::PARTIAL_CONTENT;
        let content_range = response
            .headers()
            .get(wreq::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_content_range);
        // wreq 只暴露最終請求的 Uri；重導向後它是最後一次請求的位址。
        let final_url = Url::parse(&response.uri().to_string()).unwrap_or_else(|_| url.clone());
        let bytes = response.bytes().await?;
        Ok(Downloaded {
            bytes: bytes.to_vec(),
            is_partial,
            content_range,
            final_url,
        })
    }

    /// 串流下載到 writer（大檔用，不整段放進記憶體）。
    ///
    /// `range_start` 有值時送 `Range: bytes={start}-`。若伺服器忽略 Range
    /// 且 `start > 0`，會在寫入前回 [`HttpError::RangeIgnored`]，
    /// 呼叫端可清掉 `.part` 重抓。
    pub async fn download_to_writer<W: Write>(
        &self,
        url: &Url,
        headers: &[(String, String)],
        range_start: Option<u64>,
        cancel: &AtomicBool,
        writer: W,
    ) -> Result<StreamInfo, HttpError> {
        self.download_range_to_writer(url, headers, range_start, None, cancel, writer)
            .await
    }

    /// 與 [`HttpClient::download_to_writer`] 相同，但可指定結束 byte（含）。
    ///
    /// 用於多連線分段下載；伺服器忽略結束範圍時會在收到預期長度後停止。
    pub async fn download_range_to_writer<W: Write>(
        &self,
        url: &Url,
        headers: &[(String, String)],
        range_start: Option<u64>,
        range_end: Option<u64>,
        cancel: &AtomicBool,
        mut writer: W,
    ) -> Result<StreamInfo, HttpError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(HttpError::Cancelled);
        }
        let mut all = headers.to_vec();
        if range_start.is_some() || range_end.is_some() {
            let start = range_start.unwrap_or(0);
            let end = range_end.map(|end| end.to_string()).unwrap_or_default();
            all.push(("Range".to_owned(), format!("bytes={start}-{end}")));
        }
        all.push(("Accept-Encoding".to_owned(), "identity".to_owned()));

        let mut request = self.client.get(url.as_str());
        for (name, value) in &all {
            request = request.header(name.as_str(), value.as_str());
        }
        request = self.apply_override(request, url);
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(HttpError::Status(status.as_u16()));
        }
        let is_partial = status == wreq::StatusCode::PARTIAL_CONTENT;
        if range_start.is_some_and(|start| start > 0) && !is_partial {
            return Err(HttpError::RangeIgnored);
        }
        let content_range = response
            .headers()
            .get(wreq::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_content_range);
        if let Some(start) = range_start
            && start > 0
            && content_range.map(|range| range.start) != Some(start)
        {
            return Err(HttpError::RangeIgnored);
        }
        let final_url = Url::parse(&response.uri().to_string()).unwrap_or_else(|_| url.clone());

        let mut stream = response.bytes_stream();
        let mut written = 0_u64;
        // 伺服器若忽略結束範圍，收到預期長度就停止。
        let expected = match (range_start, range_end) {
            (_, Some(end)) => {
                let start = content_range.map(|range| range.start).unwrap_or(0);
                Some(end.saturating_sub(start) + 1)
            }
            _ => None,
        };
        while let Some(chunk) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                return Err(HttpError::Cancelled);
            }
            let chunk = chunk?;
            let allowed = expected
                .map(|expected| (expected - written).min(chunk.len() as u64) as usize)
                .unwrap_or(chunk.len());
            writer.write_all(&chunk[..allowed])?;
            written += allowed as u64;
            if expected.is_some_and(|expected| written >= expected) {
                break;
            }
        }
        writer.flush()?;
        Ok(StreamInfo {
            status: status.as_u16(),
            is_partial,
            content_range,
            final_url,
            written,
        })
    }
}

/// `Content-Range: bytes start-end/total`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    /// `*` 或無法解析時為 `None`。
    pub total: Option<u64>,
}

/// 串流下載的結果。
#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub status: u16,
    pub is_partial: bool,
    pub content_range: Option<ContentRange>,
    pub final_url: Url,
    /// 這次實際寫入的位元組數。
    pub written: u64,
}

fn parse_content_range(value: &str) -> Option<ContentRange> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some(ContentRange {
        start: start.trim().parse().ok()?,
        end: end.trim().parse().ok()?,
        total: match total.trim() {
            "*" => None,
            total => Some(total.parse().ok()?),
        },
    })
}

/// 一次下載的結果。
#[derive(Debug, Clone)]
pub struct Downloaded {
    pub bytes: Vec<u8>,
    /// 伺服器是否真的回 `206 Partial Content`。
    pub is_partial: bool,
    /// 回應的 `Content-Range`（有 Range 請求且伺服器支援時）。
    pub content_range: Option<ContentRange>,
    /// 跟隨重導向後的最終網址；相對網址要用它解析。
    pub final_url: Url,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_default_client() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        assert!(client.jar().is_empty());
    }

    #[test]
    fn cookie_override_is_host_scoped() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let url = Url::parse("https://jable.tv/videos/x/").unwrap();
        assert_eq!(client.cookie_override(&url), None);

        client.set_cookie_override("JABLE.TV", Some("cf_clearance=abc".to_owned()));
        assert_eq!(
            client.cookie_override(&url),
            Some(CookieOverride {
                cookie: "cf_clearance=abc".to_owned(),
                user_agent: None
            })
        );

        client.set_override(
            "jable.tv",
            Some(CookieOverride {
                cookie: "cf_clearance=abc".to_owned(),
                user_agent: Some("UA/1".to_owned()),
            }),
        );
        assert_eq!(
            client.cookie_override(&url).unwrap().user_agent.as_deref(),
            Some("UA/1")
        );

        client.set_cookie_override("jable.tv", None);
        assert_eq!(client.cookie_override(&url), None);
    }

    #[test]
    fn parses_content_range() {
        assert_eq!(
            parse_content_range("bytes 0-1/100"),
            Some(ContentRange {
                start: 0,
                end: 1,
                total: Some(100)
            })
        );
        assert_eq!(
            parse_content_range("bytes 5-9/*"),
            Some(ContentRange {
                start: 5,
                end: 9,
                total: None
            })
        );
        assert_eq!(parse_content_range("garbage"), None);
    }

    #[test]
    fn parses_windows_proxy_server_values() {
        assert_eq!(
            parse_proxy_server("127.0.0.1:7890").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7890").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_proxy_server("socks=127.0.0.1:1080").as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        assert_eq!(parse_proxy_server("  "), None);
    }

    #[test]
    fn detects_cloudflare_challenge_pages() {
        assert!(is_cf_interstitial(
            b"<html><head><title>Just a moment...</title></head><body><script>window._cf_chl_opt={}</script></body></html>"
        ));
        assert!(!is_cf_interstitial(
            b"<html><body>normal page</body></html>"
        ));
    }
}
