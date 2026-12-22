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
//!
//! 效能：
//! - 成功的媒體回應以「URL＋Range」為鍵快取在記憶體，總量上限 128 MB，
//!   超過時淘汰最久未用的項目（LRU）。
//! - HEAD 與 GET 走同一條路徑，回傳相同標頭但不回 body。

use std::collections::{BTreeMap, HashMap};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use javdl_http::{HttpClient, HttpError};
use serde::Deserialize;
use url::{Host, Url};

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "本機 HLS 預覽代理已建立";

/// 回應快取的上限：128 MB。
const CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;

// ── 回應快取（LRU） ───────────────────────────────────────────

/// 快取鍵：同一個 URL 的不同 Range 是不同的項目。
#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    url: String,
    range: Option<(u64, Option<u64>)>,
}

struct CacheEntry {
    /// 在 [`ResponseCache::order`] 裡的使用序號。
    seq: u64,
    bytes: Bytes,
    is_partial: bool,
}

/// 以總位元組數為上限的 LRU 快取。
///
/// `order` 是「使用序號 → 鍵」的排序表：每次命中或寫入都配一個更大的序號，
/// 淘汰時從最小的序號開始，也就是最久未用的項目。
struct ResponseCache {
    max_bytes: usize,
    total_bytes: usize,
    clock: u64,
    entries: HashMap<CacheKey, CacheEntry>,
    order: BTreeMap<u64, CacheKey>,
}

impl ResponseCache {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            total_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    /// 命中時回傳內容，並把該鍵移到最近使用。
    fn get(&mut self, key: &CacheKey) -> Option<(Bytes, bool)> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        let previous = std::mem::replace(&mut entry.seq, clock);
        let result = (entry.bytes.clone(), entry.is_partial);
        self.order.remove(&previous);
        self.order.insert(clock, key.clone());
        Some(result)
    }

    /// 寫入（或更新）項目；超過上限時淘汰最久未用的項目。
    fn put(&mut self, key: CacheKey, bytes: Bytes, is_partial: bool) {
        let size = bytes.len();
        if size > self.max_bytes {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.bytes.len());
            self.order.remove(&previous.seq);
        }
        while self.total_bytes + size > self.max_bytes {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes.len());
            }
        }
        self.clock += 1;
        self.order.insert(self.clock, key.clone());
        self.entries.insert(
            key,
            CacheEntry {
                seq: self.clock,
                bytes,
                is_partial,
            },
        );
        self.total_bytes += size;
    }

    #[cfg(test)]
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

// ── 伺服器 ────────────────────────────────────────────────────

struct Inner {
    port: u16,
    client: HttpClient,
    sessions: Mutex<HashMap<String, Vec<(String, String)>>>,
    cache: Mutex<ResponseCache>,
}

/// 可 clone 的預覽伺服器；所有副本共用 session 表與回應快取。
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
            cache: Mutex::new(ResponseCache::new(CACHE_MAX_BYTES)),
        });
        let router = Router::new()
            .route("/hls/{token}", get(proxy).head(proxy))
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
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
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
    method: Method,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let target = Url::parse(&query.url).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !is_public_target(&target) {
        return Err(StatusCode::FORBIDDEN);
    }
    serve(
        &state.inner,
        &token,
        target,
        &headers,
        method == Method::HEAD,
    )
    .await
}

/// 真正處理一次代理請求：token 檢查、快取、上游抓取與回應組裝。
///
/// 不含 SSRF 檢查；由 [`proxy`] 在呼叫前把關。測試會直接用 loopback
/// 假伺服器呼叫這裡，所以正式路徑的位址檢查完全不受影響。
async fn serve(
    inner: &Inner,
    token: &str,
    target: Url,
    headers: &HeaderMap,
    head_only: bool,
) -> Result<Response, StatusCode> {
    let session = {
        inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(token)
            .cloned()
    }
    .ok_or(StatusCode::FORBIDDEN)?;

    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_range);

    let key = CacheKey {
        url: target.as_str().to_owned(),
        range,
    };

    if let Some((bytes, is_partial)) = {
        let mut cache = inner
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.get(&key)
    } {
        return media_response(&target, range, bytes, is_partial, head_only);
    }

    let downloaded = match range {
        Some((start, end)) => inner.client.get_range(&target, start, end, &session).await,
        None => {
            inner
                .client
                .get_bytes_with_headers(&target, None, &session)
                .await
        }
    }
    .map_err(status_from_http_error)?;

    // 播放清單會隨時間變動，而且每次都要依 token 改寫，所以不快取。
    if downloaded.bytes.starts_with(b"#EXTM3U") {
        let text = String::from_utf8_lossy(&downloaded.bytes);
        let rewritten = rewrite_playlist(&text, &downloaded.final_url, token, inner.port);
        return playlist_response(rewritten, head_only);
    }

    let bytes = Bytes::from(downloaded.bytes);
    {
        let mut cache = inner
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.put(key, bytes.clone(), downloaded.is_partial);
    }
    media_response(&target, range, bytes, downloaded.is_partial, head_only)
}

fn status_from_http_error(error: HttpError) -> StatusCode {
    match error {
        HttpError::Status(status) => {
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
        }
        _ => StatusCode::BAD_GATEWAY,
    }
}

/// 組出媒體回應。HEAD 只省略 body，標頭（含 Content-Length）與 GET 完全相同。
fn media_response(
    target: &Url,
    range: Option<(u64, Option<u64>)>,
    bytes: Bytes,
    is_partial: bool,
    head_only: bool,
) -> Result<Response, StatusCode> {
    let length = bytes.len();
    let mut builder = Response::builder()
        .status(if is_partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, content_type(target))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, length.to_string());
    if is_partial
        && length > 0
        && let Some((start, _)) = range
    {
        let end = start + length as u64 - 1;
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/*"));
    }
    let body = if head_only {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    builder
        .body(body)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// 改寫後的播放清單回應；HEAD 同樣只省略 body。
fn playlist_response(rewritten: String, head_only: bool) -> Result<Response, StatusCode> {
    let length = rewritten.len();
    let body = if head_only {
        Body::empty()
    } else {
        Body::from(rewritten)
    };
    Response::builder()
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        )
        .header(header::CONTENT_LENGTH, length.to_string())
        .body(body)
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
    use std::net::SocketAddr;

    use javdl_http::ClientOptions;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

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

    // ── 離線代理測試（本機 TcpListener 假上游） ────────────────

    /// 假上游收到的一次請求。
    #[derive(Clone, Debug)]
    struct RecordedRequest {
        method: String,
        path: String,
        range: Option<String>,
    }

    /// 本機假上游；記錄所有請求，方便斷言「快取命中不重打上游」。
    struct Upstream {
        addr: SocketAddr,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
    }

    impl Upstream {
        fn url(&self, path: &str) -> Url {
            Url::parse(&format!("http://{}{path}", self.addr)).unwrap()
        }

        fn count(&self, path: &str) -> usize {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.path == path)
                .count()
        }
    }

    /// 啟動一個只講 HTTP/1.1 的假上游，回應內容由 `responder` 決定。
    async fn spawn_upstream<F>(responder: F) -> Upstream
    where
        F: Fn(&RecordedRequest) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let responder = Arc::new(responder);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let recorded = Arc::clone(&recorded);
                let responder = Arc::clone(&responder);
                tokio::spawn(async move {
                    handle_connection(stream, recorded, responder).await;
                });
            }
        });
        Upstream { addr, requests }
    }

    async fn handle_connection<F>(
        stream: TcpStream,
        recorded: Arc<Mutex<Vec<RecordedRequest>>>,
        responder: Arc<F>,
    ) where
        F: Fn(&RecordedRequest) -> (u16, Vec<(String, String)>, Vec<u8>),
    {
        let (mut reader, mut writer) = stream.into_split();
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let read = match reader.read(&mut chunk).await {
                Ok(read) => read,
                Err(_) => return,
            };
            if read == 0 {
                return;
            }
            buffer.extend_from_slice(&chunk[..read]);
            let Some(end) = find_header_end(&buffer) else {
                continue;
            };
            let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
            let request = parse_request(&head);
            recorded.lock().unwrap().push(request.clone());
            let (status, headers, body) = responder(&request);
            let reason = match status {
                200 => "OK",
                206 => "Partial Content",
                416 => "Range Not Satisfiable",
                _ => "Status",
            };
            let mut response = format!("HTTP/1.1 {status} {reason}\r\n");
            for (name, value) in headers {
                response.push_str(&format!("{name}: {value}\r\n"));
            }
            response.push_str(&format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            ));
            if writer.write_all(response.as_bytes()).await.is_err() {
                return;
            }
            let _ = writer.write_all(&body).await;
            let _ = writer.flush().await;
            return;
        }
    }

    fn find_header_end(buffer: &[u8]) -> Option<usize> {
        buffer
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|index| index + 4)
    }

    fn parse_request(head: &str) -> RecordedRequest {
        let mut lines = head.lines();
        let mut parts = lines.next().unwrap_or("").split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let path = parts.next().unwrap_or("").to_owned();
        let mut range = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("range")
            {
                range = Some(value.trim().to_owned());
            }
        }
        RecordedRequest {
            method,
            path,
            range,
        }
    }

    /// 以路徑決定內容長度，方便測試快取容量。
    fn body_for(path: &str) -> Vec<u8> {
        let length = match path {
            "/a" => 60,
            "/b" => 40,
            "/c" => 30,
            _ => 16,
        };
        (0..length).map(|index| b'a' + (index % 26) as u8).collect()
    }

    /// 支援 Range 的假上游。
    fn segment_responder(request: &RecordedRequest) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let body = body_for(&request.path);
        let Some((start, end)) = request.range.as_deref().and_then(parse_range) else {
            return (
                200,
                vec![("Content-Type".to_owned(), "video/mp2t".to_owned())],
                body,
            );
        };
        let start = start as usize;
        if start >= body.len() {
            return (
                416,
                vec![(
                    "Content-Range".to_owned(),
                    format!("bytes */{}", body.len()),
                )],
                Vec::new(),
            );
        }
        let end = end
            .map(|end| end as usize)
            .unwrap_or(body.len() - 1)
            .min(body.len() - 1);
        let slice = body[start..=end].to_vec();
        (
            206,
            vec![
                ("Content-Type".to_owned(), "video/mp2t".to_owned()),
                (
                    "Content-Range".to_owned(),
                    format!("bytes {start}-{end}/{}", body.len()),
                ),
            ],
            slice,
        )
    }

    fn test_inner(cache_bytes: usize) -> Inner {
        Inner {
            port: 0,
            client: HttpClient::new(ClientOptions::default()).unwrap(),
            sessions: Mutex::new(HashMap::from([("tok".to_owned(), Vec::new())])),
            cache: Mutex::new(ResponseCache::new(cache_bytes)),
        }
    }

    fn range_headers(value: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_static(value));
        headers
    }

    async fn body_of(response: Response) -> Vec<u8> {
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn cache_hit_does_not_request_upstream_again() {
        let upstream = spawn_upstream(segment_responder).await;
        let inner = test_inner(128 * 1024 * 1024);

        let first = serve(&inner, "tok", upstream.url("/a"), &HeaderMap::new(), false)
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let first_body = body_of(first).await;
        assert_eq!(first_body.len(), 60);

        let second = serve(&inner, "tok", upstream.url("/a"), &HeaderMap::new(), false)
            .await
            .unwrap();
        assert_eq!(body_of(second).await, first_body);
        assert_eq!(upstream.count("/a"), 1);
    }

    #[tokio::test]
    async fn lru_evicts_the_least_recently_used_entry() {
        let upstream = spawn_upstream(segment_responder).await;
        // 上限 100 bytes：A(60) + B(40) 剛好裝滿。
        let inner = test_inner(100);
        let headers = HeaderMap::new();

        for path in ["/a", "/b"] {
            serve(&inner, "tok", upstream.url(path), &headers, false)
                .await
                .unwrap();
        }
        // 再讀一次 A，讓 A 變成最近使用。
        serve(&inner, "tok", upstream.url("/a"), &headers, false)
            .await
            .unwrap();
        assert_eq!(upstream.count("/a"), 1);

        // C(30) 進場時必須淘汰 B，而不是剛用過的 A。
        serve(&inner, "tok", upstream.url("/c"), &headers, false)
            .await
            .unwrap();
        serve(&inner, "tok", upstream.url("/a"), &headers, false)
            .await
            .unwrap();
        assert_eq!(upstream.count("/a"), 1);

        serve(&inner, "tok", upstream.url("/b"), &headers, false)
            .await
            .unwrap();
        assert_eq!(upstream.count("/b"), 2);
        assert!(inner.cache.lock().unwrap().total_bytes() <= 100);
    }

    #[tokio::test]
    async fn head_returns_get_headers_without_body() {
        let upstream = spawn_upstream(segment_responder).await;
        let inner = test_inner(128 * 1024 * 1024);
        let headers = HeaderMap::new();

        let get = serve(&inner, "tok", upstream.url("/a"), &headers, false)
            .await
            .unwrap();
        let get_status = get.status();
        let get_headers = get.headers().clone();
        let get_length = body_of(get).await.len();

        let head = serve(&inner, "tok", upstream.url("/a"), &headers, true)
            .await
            .unwrap();
        assert_eq!(head.status(), get_status);
        for name in [
            header::CONTENT_TYPE,
            header::ACCEPT_RANGES,
            header::CONTENT_LENGTH,
        ] {
            assert_eq!(head.headers().get(&name), get_headers.get(&name));
        }
        assert_eq!(
            head.headers()
                .get(header::CONTENT_LENGTH)
                .unwrap()
                .to_str()
                .unwrap(),
            get_length.to_string()
        );
        assert!(body_of(head).await.is_empty());
        // HEAD 命中快取，沒有再打上游。
        assert_eq!(upstream.count("/a"), 1);
    }

    #[tokio::test]
    async fn range_responses_are_cached_per_range() {
        let upstream = spawn_upstream(segment_responder).await;
        let inner = test_inner(128 * 1024 * 1024);

        let first = serve(
            &inner,
            "tok",
            upstream.url("/a"),
            &range_headers("bytes=0-9"),
            false,
        )
        .await
        .unwrap();
        assert_eq!(first.status(), StatusCode::PARTIAL_CONTENT);
        let first_body = body_of(first).await;
        assert_eq!(first_body.len(), 10);

        let second = serve(
            &inner,
            "tok",
            upstream.url("/a"),
            &range_headers("bytes=0-9"),
            false,
        )
        .await
        .unwrap();
        assert_eq!(body_of(second).await, first_body);
        assert_eq!(upstream.count("/a"), 1);

        // 不同 Range 是不同的鍵，必須重新向上游要。
        let third = serve(
            &inner,
            "tok",
            upstream.url("/a"),
            &range_headers("bytes=10-19"),
            false,
        )
        .await
        .unwrap();
        assert_eq!(body_of(third).await.len(), 10);
        assert_eq!(upstream.count("/a"), 2);

        let recorded = upstream.requests.lock().unwrap();
        assert_eq!(recorded[0].method, "GET");
        assert_eq!(recorded[0].range.as_deref(), Some("bytes=0-9"));
        assert_eq!(recorded[1].range.as_deref(), Some("bytes=10-19"));
    }

    async fn raw_request(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    #[tokio::test]
    async fn head_request_reaches_the_proxy() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let server = PreviewServer::start(client).await.unwrap();
        // 未知 token 應該得到 403；若是 405 代表 HEAD 根本沒進到 handler。
        let response = raw_request(
            server.port(),
            "HEAD /hls/unknown?url=http%3A%2F%2Fexample.com%2Fsegment.ts HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }

    #[tokio::test]
    async fn proxy_still_rejects_loopback_targets() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let server = PreviewServer::start(client).await.unwrap();
        let token = server.register(Vec::new()).unwrap();
        // SSRF 防護必須在 token 有效時仍然擋下 loopback。
        let response = raw_request(
            server.port(),
            &format!(
                "GET /hls/{token}?url=http%3A%2F%2F127.0.0.1%3A9%2F HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }
}
