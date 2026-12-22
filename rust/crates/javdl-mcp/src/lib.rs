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
use serde::Deserialize;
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

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct BrowseArgs {
    /// 列表頁網址。
    pub url: String,
    /// 頁碼（從 1 開始；分頁網址由站點規則產生）。
    pub page: Option<u32>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct TranslateArgs {
    /// 字幕檔路徑（SRT／VTT／ASS）。
    pub path: String,
    /// 目標語言（預設 zh-TW）。
    pub target: Option<String>,
    /// 來源語言（預設 ja）。
    pub source: Option<String>,
    /// LLM 供應商：openai、anthropic、gemini、deepseek、ollama、openai-compatible。
    pub provider: Option<String>,
    /// 模型名稱。
    pub model: Option<String>,
    /// API key（未給時讀環境變數 JAVDL_LLM_API_KEY）。
    pub api_key: Option<String>,
    /// 自訂端點（Ollama／OpenAI 相容服務）。
    pub endpoint: Option<String>,
    /// 輸出檔路徑（預設為來源同目錄的 {檔名}.{目標語言}.srt）。
    pub output: Option<String>,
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

    #[tool(description = "用 LLM 翻譯本機字幕檔（SRT／VTT／ASS），輸出新的 SRT")]
    async fn translate_subtitle(
        &self,
        Parameters(args): Parameters<TranslateArgs>,
    ) -> Result<CallToolResult, McpError> {
        use javdl_subtitle::llm::{LlmProvider, LlmSettings};

        let provider = match LlmProvider::from_id(args.provider.as_deref().unwrap_or("openai")) {
            Ok(provider) => provider,
            Err(error) => return Ok(error_text(format!("{error}"))),
        };
        let model = match args
            .model
            .or_else(|| provider.default_model().map(str::to_owned))
        {
            Some(model) => model,
            None => return Ok(error_text("openai-compatible 需要 model".to_owned())),
        };
        let mut settings = LlmSettings::active(provider, model);
        if let Some(endpoint) = args.endpoint {
            settings.base_url = endpoint;
        }
        let api_key = args
            .api_key
            .or_else(|| std::env::var("JAVDL_LLM_API_KEY").ok())
            .unwrap_or_default();
        let target = args.target.unwrap_or_else(|| "zh-TW".to_owned());
        let source = args.source.unwrap_or_else(|| "ja".to_owned());
        let output = args.output.map(std::path::PathBuf::from);
        // 翻譯記憶與其他元件的檔案放在同一個目錄。
        let memory = javdl_subtitle::translation_memory::TranslationMemory::open(
            javdl_config::config_path().with_file_name("translation-memory.json"),
        );
        match javdl_subtitle::engine::translate_file(
            self.jobs.client(),
            std::path::Path::new(&args.path),
            output.as_deref(),
            &settings,
            &api_key,
            javdl_subtitle::engine::FileTranslateOptions {
                source: &source,
                target: &target,
                memory: Some(&memory),
            },
        )
        .await
        {
            Ok(written) => Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "已寫出: {}",
                written.display()
            ))])),
            Err(error) => Ok(error_text(error.to_string())),
        }
    }

    #[tool(description = "列出站點列表頁的影片（標題與網址；可用 page 翻頁）")]
    async fn browse_listing(
        &self,
        Parameters(args): Parameters<BrowseArgs>,
    ) -> Result<CallToolResult, McpError> {
        let Ok(url) = Url::parse(&args.url) else {
            return Ok(error_text(format!("網址無效: {}", args.url)));
        };
        match javdl_service::browse::browse_at(self.jobs.client(), &url, args.page.unwrap_or(1))
            .await
        {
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

    // ── 版本更新 ──

    async fn fetch_manifest(&self) -> Result<LatestManifest, String> {
        let endpoint = update_endpoint();
        let url = Url::parse(&endpoint).map_err(|error| format!("更新網址無效: {error}"))?;
        let downloaded = self
            .jobs
            .client()
            .get_bytes(&url, None)
            .await
            .map_err(|error| format!("取得更新資訊失敗: {error}"))?;
        serde_json::from_slice(&downloaded.bytes)
            .map_err(|error| format!("更新資訊格式錯誤: {error}"))
    }

    #[tool(description = "檢查是否有新版本（讀 GitHub Releases 的 latest.json）")]
    async fn check_update(
        &self,
        Parameters(_args): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        let current = env!("CARGO_PKG_VERSION");
        match self.fetch_manifest().await {
            Ok(manifest) => {
                let LatestManifest { version, notes, .. } = manifest;
                if is_newer(&version, current) {
                    Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                        "有新版本 {version}（目前 {current}）\n更新網址: {}\n說明: {}",
                        update_endpoint(),
                        notes.unwrap_or_else(|| "（無）".to_owned())
                    ))]))
                } else {
                    Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                        "已是最新版本（{current}）"
                    ))]))
                }
            }
            Err(error) => Ok(error_text(error)),
        }
    }

    #[tool(description = "下載並安裝最新版本（驗證簽章後靜默執行安裝檔；完成後需重新開啟 App）")]
    async fn install_update(
        &self,
        Parameters(_args): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        let current = env!("CARGO_PKG_VERSION");
        let manifest = match self.fetch_manifest().await {
            Ok(manifest) => manifest,
            Err(error) => return Ok(error_text(error)),
        };
        if !is_newer(&manifest.version, current) {
            return Ok(error_text(format!("已是最新版本（{current}）")));
        }
        let Some(entry) = manifest.windows_entry() else {
            return Ok(error_text("更新資訊沒有 Windows 安裝檔".to_owned()));
        };
        let url = match Url::parse(&entry.url) {
            Ok(url) => url,
            Err(error) => return Ok(error_text(format!("下載網址無效: {error}"))),
        };
        let installer = match self.jobs.client().get_bytes(&url, None).await {
            Ok(installer) => installer,
            Err(error) => {
                return Ok(error_text(format!("下載安裝檔失敗: {error}")));
            }
        };
        if let Err(error) = verify_artifact(&installer.bytes, &entry.signature) {
            return Ok(error_text(format!("安裝檔未通過驗證，已中止: {error}")));
        }
        let path = match updates_dir() {
            Ok(path) => path,
            Err(error) => return Ok(error_text(error)),
        };
        let file = path.join(format!("JAV-Downloader-{}.exe", manifest.version));
        if let Err(error) = std::fs::write(&file, &installer.bytes) {
            return Ok(error_text(format!("寫入安裝檔失敗: {error}")));
        }
        match std::process::Command::new(&file).arg("/S").status() {
            Ok(status) if status.success() => {
                Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                    "已安裝 {}（簽章已驗證）。請重新開啟 App。",
                    manifest.version
                ))]))
            }
            Ok(status) => Ok(error_text(format!(
                "安裝程式結束碼 {:?}；若 App 正在執行，請關閉後重試（安裝檔: {}）",
                status.code(),
                file.display()
            ))),
            Err(error) => Ok(error_text(format!("無法執行安裝程式: {error}"))),
        }
    }
}

/// 安裝檔的暫存位置：`%LOCALAPPDATA%\javdl\updates`。
fn updates_dir() -> Result<std::path::PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let directory = base.join("javdl").join("updates");
    std::fs::create_dir_all(&directory).map_err(|error| format!("建立更新資料夾失敗: {error}"))?;
    Ok(directory)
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

// ── 版本更新 ──────────────────────────────────────────────────

/// 更新簽章公鑰（與 `tauri.conf.json` 的 `plugins.updater.pubkey` 相同）。
pub const UPDATER_PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDYyMEFDQUM3MjUxOThFRDQKUldUVWpoa2x4OG9LWWgyaVdUREVNc2F3RGRXVnkwQUFzQ1RzK1NtVmdpajlNL0dQQ01XY1BtUFUK";

/// 預設的更新檢查位址；可用 `JAVDL_UPDATE_ENDPOINT` 覆寫。
pub const DEFAULT_UPDATE_ENDPOINT: &str =
    "https://github.com/thumb2086/javdl/releases/latest/download/latest.json";

fn update_endpoint() -> String {
    std::env::var("JAVDL_UPDATE_ENDPOINT")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_UPDATE_ENDPOINT.to_owned())
}

/// GitHub Release 的 `latest.json`（只取需要的欄位）。
#[derive(Debug, Deserialize)]
struct LatestManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    platforms: std::collections::HashMap<String, PlatformEntry>,
}

#[derive(Debug, Deserialize)]
struct PlatformEntry {
    signature: String,
    url: String,
}

impl LatestManifest {
    /// Windows NSIS 安裝檔；沒有就退回通用項目。
    fn windows_entry(&self) -> Option<&PlatformEntry> {
        self.platforms
            .get("windows-x86_64-nsis")
            .or_else(|| self.platforms.get("windows-x86_64"))
    }
}

/// 比較版本字串（容忍 `v` 前綴）；無法解析時視為不更新。
fn is_newer(latest: &str, current: &str) -> bool {
    let parse = |value: &str| semver::Version::parse(value.trim().trim_start_matches('v')).ok();
    match (parse(latest), parse(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

/// 驗證安裝檔的 minisign 簽章。
fn verify_artifact(data: &[u8], signature_base64: &str) -> Result<(), String> {
    verify_signature(data, signature_base64, UPDATER_PUBLIC_KEY)
}

/// 通用簽章驗證：公鑰與簽章都是「minisign 文字再 base64」。
fn verify_signature(
    data: &[u8],
    signature_base64: &str,
    public_key_base64: &str,
) -> Result<(), String> {
    use base64::Engine;

    let engine = base64::engine::general_purpose::STANDARD;
    let key_text = engine
        .decode(public_key_base64)
        .map_err(|error| format!("公鑰解碼失敗: {error}"))?;
    let key_text = String::from_utf8(key_text).map_err(|error| format!("公鑰不是文字: {error}"))?;
    let public_key = minisign_verify::PublicKey::decode(&key_text)
        .map_err(|error| format!("公鑰格式錯誤: {error}"))?;
    let signature_text = engine
        .decode(signature_base64.trim())
        .map_err(|error| format!("簽章解碼失敗: {error}"))?;
    let signature_text =
        String::from_utf8(signature_text).map_err(|error| format!("簽章不是文字: {error}"))?;
    let signature = minisign_verify::Signature::decode(&signature_text)
        .map_err(|error| format!("簽章格式錯誤: {error}"))?;
    public_key
        .verify(data, &signature, true)
        .map_err(|error| format!("簽章驗證失敗: {error}"))
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.1.5", "0.1.4"));
        assert!(is_newer("v0.2.0", "0.1.9"));
        assert!(!is_newer("0.1.4", "0.1.4"));
        assert!(!is_newer("0.1.3", "0.1.4"));
        assert!(!is_newer("garbage", "0.1.4"));
    }

    #[test]
    fn picks_windows_nsis_entry_first() {
        let manifest: LatestManifest = serde_json::from_str(
            r#"{"version":"0.1.0","platforms":{
                "windows-x86_64":{"signature":"generic","url":"https://x/generic.exe"},
                "windows-x86_64-nsis":{"signature":"nsis","url":"https://x/setup.exe"}}}"#,
        )
        .unwrap();
        assert_eq!(manifest.windows_entry().unwrap().url, "https://x/setup.exe");

        let manifest: LatestManifest =
            serde_json::from_str(r#"{"version":"0.1.0","platforms":{}}"#).unwrap();
        assert!(manifest.windows_entry().is_none());
    }

    // minisign-verify 的官方測試向量（非預先雜湊簽章）。
    const TEST_PUBLIC_KEY: &str = "untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const TEST_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1556193335\tfile:test\ny/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==";

    fn test_key_base64() -> String {
        base64::engine::general_purpose::STANDARD.encode(TEST_PUBLIC_KEY)
    }

    fn test_signature_base64() -> String {
        base64::engine::general_purpose::STANDARD.encode(TEST_SIGNATURE)
    }

    #[test]
    fn verifies_a_valid_signature() {
        assert!(verify_signature(b"test", &test_signature_base64(), &test_key_base64()).is_ok());
    }

    #[test]
    fn rejects_tampered_payload() {
        assert!(verify_signature(b"Test", &test_signature_base64(), &test_key_base64()).is_err());
    }

    #[test]
    fn rejects_garbage_signature() {
        assert!(verify_signature(b"test", "not-base64!!", &test_key_base64()).is_err());
    }
}
