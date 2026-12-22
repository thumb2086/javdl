//! MCP 介面層。
//!
//! 只放 MCP 的介面：工具參數、回應 DTO、`ServerHandler` 實作與 stdio runner。
//! 商業邏輯一律在 `javdl-service`（ADR-010）。
//!
//! 規格與 API 來源：`rust/research/mcp.md`。

use javdl_hls::ResolutionPreference;
use javdl_service::download::DownloadRequest;
use javdl_service::jobs::JobManager;
use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use url::Url;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::Response,
};

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "MCP 工具與 stdio server 已建立";

// ── 工具參數 ────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct EnqueueArgs {
    /// 影片頁或 m3u8 網址。
    pub url: String,
    /// 畫質偏好：highest、lowest、1080、720、480、360。
    pub quality: Option<String>,
    /// 同時下載的分段數（1–16，預設 4）。
    pub workers: Option<usize>,
    /// 輸出檔名（不含副檔名）。
    pub name: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct JobIdArgs {
    /// 工作 id，例如 job-1。
    pub job_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct EmptyArgs {}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SubtitleArgs {
    /// 番號或標題。
    pub query: String,
    /// 語言過濾，例如 zh、en、ja。
    pub language: Option<String>,
    /// 輸出檔名（不含語言與副檔名）。
    pub base_name: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct UrlArgs {
    /// 影片頁或列表頁網址。
    pub url: String,
}

// ── Server ─────────────────────────────────────────────────────

#[derive(Clone)]
pub struct JavdlMcp {
    jobs: JobManager,
    /// 有值時，工作與歷史工具改走這個服務，與 GUI 共用狀態。
    remote: Option<RemoteService>,
}

/// 連線到 `javdl serve`／桌面 App 提供的本機服務 API。
#[derive(Clone)]
pub struct RemoteService {
    base: Url,
    token: String,
    http: javdl_http::HttpClient,
}

impl RemoteService {
    pub fn new(base: Url, token: impl Into<String>, http: javdl_http::HttpClient) -> Self {
        Self {
            base,
            token: token.into(),
            http,
        }
    }

    fn auth_headers(&self) -> Vec<(String, String)> {
        vec![("Authorization".to_owned(), format!("Bearer {}", self.token))]
    }

    async fn get(&self, path: &str) -> Result<String, String> {
        let url = self.base.join(path).map_err(|error| error.to_string())?;
        self.http
            .get_bytes_with_headers(&url, None, &self.auth_headers())
            .await
            .map(|downloaded| String::from_utf8_lossy(&downloaded.bytes).into_owned())
            .map_err(|error| error.to_string())
    }

    async fn post(&self, path: &str, body: Option<String>) -> Result<String, String> {
        let url = self.base.join(path).map_err(|error| error.to_string())?;
        let mut headers = self.auth_headers();
        if body.is_some() {
            headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
        }
        self.http
            .request("POST", &url, &headers, body.as_deref().map(str::as_bytes))
            .await
            .map(|downloaded| String::from_utf8_lossy(&downloaded.bytes).into_owned())
            .map_err(|error| error.to_string())
    }

    async fn enqueue(&self, request: &DownloadRequest) -> Result<String, String> {
        let body = serde_json::json!({
            "url": request.url.to_string(),
            "name": request.name,
            "workers": request.workers,
            "quality": request.quality.as_str(),
        })
        .to_string();
        let response = self.post("/jobs", Some(body)).await?;
        let value: serde_json::Value =
            serde_json::from_str(&response).map_err(|error| error.to_string())?;
        value
            .get("job_id")
            .and_then(|id| id.as_str())
            .map(str::to_owned)
            .ok_or_else(|| "服務沒有回傳 job_id".to_owned())
    }
}

#[tool_router]
impl JavdlMcp {
    pub fn new(jobs: JobManager) -> Self {
        Self { jobs, remote: None }
    }

    /// 工作與歷史工具改走遠端服務（GUI 或 `javdl serve`）。
    pub fn with_remote(mut self, remote: RemoteService) -> Self {
        self.remote = Some(remote);
        self
    }

    #[tool(description = "把影片頁或 m3u8 網址加入下載佇列，立刻回傳 job id")]
    async fn enqueue_download(
        &self,
        Parameters(args): Parameters<EnqueueArgs>,
    ) -> Result<CallToolResult, McpError> {
        let Ok(url) = Url::parse(&args.url) else {
            return Ok(error_text(format!("網址無效: {}", args.url)));
        };
        let request = DownloadRequest {
            url,
            output: std::path::PathBuf::new(),
            name: args.name,
            workers: args.workers.unwrap_or(4).clamp(1, 16),
            quality: ResolutionPreference::parse(args.quality.as_deref().unwrap_or("highest")),
        };
        let outcome = match &self.remote {
            Some(remote) => remote.enqueue(&request).await,
            None => Ok(self.jobs.enqueue(request)),
        };
        match outcome {
            Ok(id) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::json!({ "job_id": id }).to_string(),
            )])),
            Err(error) => Ok(error_text(error)),
        }
    }

    #[tool(description = "查詢單一工作狀態")]
    async fn job_status(
        &self,
        Parameters(args): Parameters<JobIdArgs>,
    ) -> Result<CallToolResult, McpError> {
        match &self.remote {
            Some(remote) => match remote.get(&format!("/jobs/{}", args.job_id)).await {
                Ok(body) => Ok(CallToolResult::success(vec![ContentBlock::text(body)])),
                Err(error) => Ok(error_text(error)),
            },
            None => match self.jobs.status(&args.job_id) {
                Some(job) => Ok(CallToolResult::success(vec![ContentBlock::text(to_json(
                    &job,
                ))])),
                None => Ok(error_text(format!("找不到工作: {}", args.job_id))),
            },
        }
    }

    #[tool(description = "列出所有下載工作")]
    async fn list_jobs(
        &self,
        Parameters(_args): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        match &self.remote {
            Some(remote) => match remote.get("/jobs").await {
                Ok(body) => Ok(CallToolResult::success(vec![ContentBlock::text(body)])),
                Err(error) => Ok(error_text(error)),
            },
            None => Ok(CallToolResult::success(vec![ContentBlock::text(to_json(
                &self.jobs.list(),
            ))])),
        }
    }

    #[tool(description = "取消工作；會在目前分段結束後停止")]
    async fn cancel_job(
        &self,
        Parameters(args): Parameters<JobIdArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cancelled = match &self.remote {
            Some(remote) => {
                match remote
                    .post(&format!("/jobs/{}/cancel", args.job_id), None)
                    .await
                {
                    Ok(body) => body.contains("true"),
                    Err(error) => return Ok(error_text(error)),
                }
            }
            None => self.jobs.cancel(&args.job_id),
        };
        if cancelled {
            Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "已請求取消 {}",
                args.job_id
            ))]))
        } else {
            Ok(error_text(format!("找不到執行中的工作: {}", args.job_id)))
        }
    }

    #[tool(description = "搜尋並下載線上字幕（SRT），回傳檔案路徑")]
    async fn fetch_subtitle(
        &self,
        Parameters(args): Parameters<SubtitleArgs>,
    ) -> Result<CallToolResult, McpError> {
        use javdl_subtitle::engine::{OnlineRequest, fetch_online};

        let sanitized = javdl_core::filename::sanitize_filename(&args.query);
        let base_name = args.base_name.unwrap_or_else(|| {
            if sanitized.is_empty() {
                "subtitle".to_owned()
            } else {
                sanitized
            }
        });
        let request = OnlineRequest {
            query: args.query,
            language: args.language,
            output_dir: self.jobs.output_root().to_path_buf(),
            base_name,
        };
        match fetch_online(self.jobs.client(), &request).await {
            Ok(outcome) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::json!({
                    "path": outcome.path.to_string_lossy(),
                    "provider": outcome.provider,
                    "language": outcome.language,
                    "cue_count": outcome.cue_count,
                })
                .to_string(),
            )])),
            Err(error) => Ok(error_text(error.to_string())),
        }
    }

    #[tool(description = "列出站點列表頁的影片（標題與網址）")]
    async fn browse_listing(
        &self,
        Parameters(args): Parameters<UrlArgs>,
    ) -> Result<CallToolResult, McpError> {
        let Ok(url) = Url::parse(&args.url) else {
            return Ok(error_text(format!("網址無效: {}", args.url)));
        };
        match javdl_service::browse::browse(self.jobs.client(), &url).await {
            Ok(result) => {
                let lines: Vec<String> = result
                    .items
                    .iter()
                    .map(|item| format!("{}\t{}", item.title, item.url))
                    .collect();
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    lines.join("\n"),
                )]))
            }
            Err(error) => Ok(error_text(format!("{error:#}"))),
        }
    }

    #[tool(description = "取得影片頁的 metadata（番號、標題、女優、片商、標籤等）")]
    async fn video_metadata(
        &self,
        Parameters(args): Parameters<UrlArgs>,
    ) -> Result<CallToolResult, McpError> {
        let Ok(url) = Url::parse(&args.url) else {
            return Ok(error_text(format!("網址無效: {}", args.url)));
        };
        let page = match self.jobs.client().get_bytes(&url, None).await {
            Ok(page) => page,
            Err(error) => return Ok(error_text(error.to_string())),
        };
        let html = String::from_utf8_lossy(&page.bytes);
        match javdl_metadata::fetcher::parse_detail(page.final_url.as_str(), &html) {
            Ok(metadata) => {
                fn push_opt(lines: &mut Vec<String>, label: &str, value: Option<&str>) {
                    if let Some(value) = value.filter(|value| !value.is_empty()) {
                        lines.push(format!("{label}: {value}"));
                    }
                }
                let mut lines = Vec::new();
                push_opt(&mut lines, "番號", metadata.code.as_deref());
                push_opt(&mut lines, "標題", metadata.title.as_deref());
                push_opt(&mut lines, "封面", metadata.cover.as_deref());
                if !metadata.actresses.is_empty() {
                    lines.push(format!("女優: {}", metadata.actresses.join("、")));
                }
                push_opt(&mut lines, "片商", metadata.studio.as_deref());
                push_opt(&mut lines, "導演", metadata.director.as_deref());
                push_opt(&mut lines, "發行", metadata.release_date.as_deref());
                push_opt(&mut lines, "系列", metadata.series.as_deref());
                if !metadata.tags.is_empty() {
                    lines.push(format!("標籤: {}", metadata.tags.join("、")));
                }
                push_opt(&mut lines, "片長", metadata.duration.as_deref());
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    lines.join("\n"),
                )]))
            }
            Err(error) => Ok(error_text(error.to_string())),
        }
    }

    #[tool(description = "列出下載歷史")]
    async fn list_history(
        &self,
        Parameters(_args): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        let text = match &self.remote {
            Some(remote) => match remote.get("/history").await {
                Ok(body) => body,
                Err(error) => return Ok(error_text(error)),
            },
            None => self
                .jobs
                .history()
                .iter()
                .map(|entry| {
                    format!(
                        "{} {} {} {}",
                        entry.id,
                        entry.state,
                        entry.output.as_deref().unwrap_or("-"),
                        entry.url
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
    }
}

#[tool_handler]
impl ServerHandler for JavdlMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::from_build_env())
            .with_instructions("JAV 下載器：把影片頁或 m3u8 加入佇列、查詢狀態、取消工作。")
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn error_text(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

/// 以 stdio 執行 MCP server（stdout 是 JSON-RPC 通道，不可印其他東西）。
pub async fn run_stdio(server: JavdlMcp) -> anyhow::Result<()> {
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}

// ── 本機 HTTP ─────────────────────────────────────────────────

/// 以 Streamable HTTP 執行 MCP server。
///
/// 安全邊界（ADR-010）：只綁 `127.0.0.1`、需要隨機 bearer token、
/// 開啟 Origin 驗證、不開 CORS。
pub async fn run_http(jobs: JobManager, port: u16) -> anyhow::Result<()> {
    use axum::{
        Router,
        middleware::{self},
    };
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    use tokio_util::sync::CancellationToken;

    let token = random_token()?;
    eprintln!("MCP HTTP 端點：http://127.0.0.1:{port}/mcp");
    eprintln!("Bearer token：{token}");

    let cancellation = CancellationToken::new();
    let service = StreamableHttpService::new(
        move || Ok(JavdlMcp::new(jobs.clone())),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .with_cancellation_token(cancellation.child_token())
            .enforce_origin_validation(),
    );
    let router = Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(token, require_bearer));

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            tokio::signal::ctrl_c().await.ok();
            cancellation.cancel();
        })
        .await?;
    Ok(())
}

async fn require_bearer(
    State(token): State<String>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|provided| constant_time_eq(provided.as_bytes(), token.as_bytes()));
    if authorized {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn random_token() -> anyhow::Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("產生 token 失敗: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
