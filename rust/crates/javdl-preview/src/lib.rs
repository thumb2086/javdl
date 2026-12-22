//! 本機 HLS 串流預覽代理。
//!
//! 為什麼需要：WebView2 的 `<video>` 不能直接播 HLS，而且站點分段常有
//! Referer／Cookie 限制。這個代理只綁 `127.0.0.1`，把播放清單改寫成
//! 自己的網址，並在轉發時帶上該次預覽的 headers。
//!
//! 安全邊界：
//! - 只綁 loopback。
//! - 每次預覽一個隨機 token；沒有 token 一律 403。
//! - 只允許 http(s)，並拒絕本機／私有位址（避免 SSRF）。
//! - 不寫任何檔案。

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use javdl_http::{HttpClient, HttpError};
use serde::Deserialize;
use url::{Host, Url};

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "本機 HLS 預覽代理已建立";

struct Inner {
    port: u16,
    client: HttpClient,
    sessions: Mutex<HashMap<String, Vec<(String, String)>>>,
}

/// 可 clone 的預覽伺服器；所有副本共用 session 表。
#[derive(Clone)]
pub struct PreviewServer {
    inner: Arc<Inner>,
}

#[derive(Clone)]
struct PreviewState {
    inner: Arc<Inner>,
}

#[derive(Debug, Deserialize)]
struct ProxyQuery {
    url: String,
}

impl PreviewServer {
    /// 在隨機的 loopback 連接埠啟動。
    pub async fn start(client: HttpClient) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let inner = Arc::new(Inner {
            port,
            client,
            sessions: Mutex::new(HashMap::new()),
        });
        let router = Router::new()
            .route("/hls/{token}", get(proxy))
            .layer(axum::middleware::from_fn(cors))
            .with_state(PreviewState {
                inner: Arc::clone(&inner),
            });
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self { inner })
    }

    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// 註冊一次預覽的 headers，回傳隨機 token。
    pub fn register(&self, headers: Vec<(String, String)>) -> Result<String, &'static str> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "無法產生隨機 token")?;
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(token.clone(), headers);
        Ok(token)
    }

    /// 某個來源的代理網址。
    pub fn proxy_url(&self, token: &str, target: &Url) -> String {
        proxy_url(self.inner.port, token, target)
    }
}

fn proxy_url(port: u16, token: &str, target: &Url) -> String {
    let encoded: String =
        url::form_urlencoded::byte_serialize(target.as_str().as_bytes()).collect();
    format!("http://127.0.0.1:{port}/hls/{token}?url={encoded}")
}

// ── 請求處理 ───────────────────────────────────────────────────

/// 代理要能從 `tauri://localhost`（或 dev 的 http://localhost）被 hls.js 讀取，
/// 所以每個回應都加上 CORS。端點本身仍受 token 與 loopback 綁定保護。
async fn cors(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut response = if request.method() == axum::http::Method::OPTIONS {
        Response::new(Body::empty())
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("Content-Length, Content-Range, Accept-Ranges"),
    );
    response
}

async fn proxy(
    State(state): State<PreviewState>,
    Path(token): Path<String>,
    Query(query): Query<ProxyQuery>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let session = {
        state
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&token)
            .cloned()
    }
    .ok_or(StatusCode::FORBIDDEN)?;

    let target = Url::parse(&query.url).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !is_public_target(&target) {
        return Err(StatusCode::FORBIDDEN);
    }

    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_range);

    let downloaded = match range {
        Some((start, end)) => {
            state
                .inner
                .client
                .get_range(&target, start, end, &session)
                .await
        }
        None => {
            state
                .inner
                .client
                .get_bytes_with_headers(&target, None, &session)
                .await
        }
    }
    .map_err(|error| match error {
        HttpError::Status(status) => {
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
        }
        _ => StatusCode::BAD_GATEWAY,
    })?;

    // 播放清單：改寫所有子網址再回傳。
    if downloaded.bytes.starts_with(b"#EXTM3U") {
        let text = String::from_utf8_lossy(&downloaded.bytes);
        let rewritten = rewrite_playlist(&text, &downloaded.final_url, &token, state.inner.port);
        let mut response = Response::new(Body::from(rewritten));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        return Ok(response);
    }

    let mut builder = Response::builder()
        .status(if downloaded.is_partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, content_type(&target))
        .header(header::ACCEPT_RANGES, "bytes");
    if downloaded.is_partial
        && let Some((start, end)) = range
    {
        let end = end.unwrap_or(start + downloaded.bytes.len().saturating_sub(1) as u64);
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/*"));
    }
    builder
        .body(Body::from(downloaded.bytes))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// `Range: bytes=start-[end]`。
fn parse_range(value: &str) -> Option<(u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes=")?;
    let (start, end) = rest.split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end = match end.trim() {
        "" => None,
        end => Some(end.parse().ok()?),
    };
    Some((start, end))
}

fn content_type(url: &Url) -> &'static str {
    let extension = url
        .path()
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "m3u8" => "application/vnd.apple.mpegurl",
        "ts" => "video/mp2t",
        "mp4" | "m4v" => "video/mp4",
        "m4s" => "video/iso.segment",
        "vtt" => "text/vtt",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

// ── 播放清單改寫 ───────────────────────────────────────────────

/// 把 playlist 裡的每個 URI（含 `URI="..."` 屬性）換成代理網址。
fn rewrite_playlist(text: &str, base: &Url, token: &str, port: u16) -> String {
    let mut output = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            output.push('\n');
        } else if trimmed.starts_with('#') {
            output.push_str(&rewrite_uri_attributes(line, base, token, port));
            output.push('\n');
        } else {
            match base.join(trimmed) {
                Ok(resolved) => output.push_str(&proxy_url(port, token, &resolved)),
                Err(_) => output.push_str(trimmed),
            }
            output.push('\n');
        }
    }
    output
}

fn rewrite_uri_attributes(line: &str, base: &Url, token: &str, port: u16) -> String {
    let mut output = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(index) = rest.find("URI=\"") {
        let (before, after) = rest.split_at(index);
        output.push_str(before);
        let after = &after["URI=\"".len()..];
        match after.find('"') {
            Some(end) => {
                let uri = &after[..end];
                output.push_str("URI=\"");
                match base.join(uri) {
                    Ok(resolved) => output.push_str(&proxy_url(port, token, &resolved)),
                    Err(_) => output.push_str(uri),
                }
                output.push('"');
                rest = &after[end + 1..];
            }
            None => {
                output.push_str("URI=\"");
                output.push_str(after);
                rest = "";
            }
        }
    }
    output.push_str(rest);
    output
}

// ── SSRF 防護 ──────────────────────────────────────────────────

/// 只允許公開的 http(s) 目標。
///
/// 注意：這裡不解析 DNS；網域之後若解析到私有位址（DNS rebinding），
/// 仍可能繞過。第一版先擋字面上的本機／私有位址。
fn is_public_target(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.to_ascii_lowercase();
            domain != "localhost" && !domain.ends_with(".localhost") && !domain.ends_with(".local")
        }
        Some(Host::Ipv4(address)) => is_public_ipv4(address),
        Some(Host::Ipv6(address)) => is_public_ipv6(address),
        None => false,
    }
}

fn is_public_ipv4(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    let shared = octets[0] == 100 && (octets[1] & 0xc0) == 64; // 100.64/10
    !(address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_unspecified()
        || address.is_broadcast()
        || address.is_documentation()
        || shared)
}

fn is_public_ipv6(address: Ipv6Addr) -> bool {
    !(address.is_loopback()
        || address.is_unspecified()
        || address.is_unique_local()
        || address.is_unicast_link_local())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn blocks_local_and_private_targets() {
        assert!(is_public_target(&url("https://example.com/v.m3u8")));
        assert!(!is_public_target(&url("http://localhost:8080/x")));
        assert!(!is_public_target(&url("http://127.0.0.1/x")));
        assert!(!is_public_target(&url("http://192.168.1.10/x")));
        assert!(!is_public_target(&url("http://10.0.0.1/x")));
        assert!(!is_public_target(&url("http://169.254.1.1/x")));
        assert!(!is_public_target(&url("http://[::1]/x")));
        assert!(!is_public_target(&url("file:///C:/x")));
    }

    #[test]
    fn rewrites_playlist_uris() {
        let base = url("https://cdn.example/path/index.m3u8?token=1");
        let text = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:1.0,\nseg0.ts\n";
        let rewritten = rewrite_playlist(text, &base, "tok", 9000);
        assert!(rewritten.contains("/hls/tok?url="));
        assert!(rewritten.contains("https%3A%2F%2Fcdn.example%2Fpath%2Fseg0.ts"));
        assert!(rewritten.contains("https%3A%2F%2Fcdn.example%2Fpath%2Fkey.bin"));
        assert!(
            rewritten
                .contains("#EXT-X-KEY:METHOD=AES-128,URI=\"http://127.0.0.1:9000/hls/tok?url=")
        );
    }

    #[test]
    fn parses_range_headers() {
        assert_eq!(parse_range("bytes=0-1023"), Some((0, Some(1023))));
        assert_eq!(parse_range("bytes=500-"), Some((500, None)));
        assert_eq!(parse_range("bytes=abc-"), None);
        assert_eq!(parse_range("items=0-1"), None);
    }

    #[test]
    fn picks_content_type_by_extension() {
        assert_eq!(content_type(&url("https://x/a.ts")), "video/mp2t");
        assert_eq!(
            content_type(&url("https://x/a.m3u8")),
            "application/vnd.apple.mpegurl"
        );
        assert_eq!(
            content_type(&url("https://x/a.key")),
            "application/octet-stream"
        );
    }
}
