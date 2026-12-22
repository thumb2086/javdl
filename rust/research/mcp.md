# MCP server 研究：Rust SDK、Tauri 2 整合、授權安全與測試

> 調查日期：2026-12-21
> 專案：`rust-jav-downloader`（Tauri 2 + Rust workspace，Windows 11 優先）
> 範圍：`javdl mcp`（stdio）、桌面 App 可選的本機 Streamable HTTP endpoint（bearer token）、MCP 工具面（站點搜尋、影片資訊、加入下載佇列、查詢狀態、取消工作、讀取下載歷史）
> 方法：只引一手來源（modelcontextprotocol.io 規格、官方 `modelcontextprotocol/rust-sdk`、docs.rs、crates.io、Tauri 官方文件與 docs.rs、Microsoft Learn）。版本數字皆為 2026-12-21 當天所見。
> 標示「**需驗證**」者是尚未實測的推論或設計建議，不是已證實的事實。

---

## 0. 摘要（給實作決策用）

| 問題 | 結論 | 主要來源 |
|---|---|---|
| 官方 Rust MCP SDK | **`rmcp` 3.16.0**（2026-12-17 發佈），repo 在 `modelcontextprotocol/rust-sdk` | [crates.io/rmcp](https://crates.io/crates/rmcp)、[rust-sdk](https://github.com/modelcontextprotocol/rust-sdk) |
| 授權 | **Apache-2.0**（3.16.0 的 crates.io metadata 與 workspace `Cargo.toml`） | [crates.io/rmcp](https://crates.io/crates/rmcp)、[rust-sdk Cargo.toml](https://github.com/modelcontextprotocol/rust-sdk/blob/main/Cargo.toml) |
| stdio server | `rmcp::transport::stdio()` → `.serve(transport).await?` → `.waiting().await?` | [rmcp README](https://github.com/modelcontextprotocol/rust-sdk#transports) |
| Streamable HTTP server | `StreamableHttpService`（Tower service）掛到 axum router | [rmcp README](https://github.com/modelcontextprotocol/rust-sdk#stateless-streamable-http) |
| 工具 schema | `schemars::JsonSchema`（rmcp 重新匯出 `schemars`），用 `#[tool]` 巨集 | [rmcp README](https://github.com/modelcontextprotocol/rust-sdk#tools) |
| 資源／提示 | `ServerHandler` 的 `list_resources` / `read_resource`；`#[prompt_router]` / `#[prompt]` | [rmcp README](https://github.com/modelcontextprotocol/rust-sdk#resources) |
| Tauri 內跑 server | `tauri::async_runtime::spawn`（Tauri 本身就是 tokio 單例 runtime） | [docs.rs tauri async_runtime](https://docs.rs/tauri/latest/tauri/async_runtime/) |
| 關閉清理 | `RunEvent::ExitRequested`（`ExitRequestApi::prevent_exit`）＋ `RunEvent::Exit` | [docs.rs RunEvent](https://docs.rs/tauri/latest/tauri/enum.RunEvent.html)、[ExitRequestApi](https://docs.rs/tauri/latest/tauri/struct.ExitRequestApi.html) |
| 本機 HTTP 安全 | 只綁 `127.0.0.1`、驗 `Host` 與 `Origin`、每次啟動隨機 bearer token | [Streamable HTTP 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http) |
| 測試 | MCP Inspector CLI smoke ＋ rmcp in-process client ＋ JSON-RPC fixtures | [Inspector](https://github.com/modelcontextprotocol/inspector)、[smoke 指南](https://github.com/modelcontextprotocol/inspector/blob/main/docs/cli-smoke-testing.md) |
| 長下載 | 工具立即回 `job_id`，用狀態工具輪詢；Tasks extension 是可選加強 | [Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)、[Tasks](https://modelcontextprotocol.io/extensions/tasks/overview) |
| 架構 | 新增 `javdl-mcp` adapter crate，stdio／HTTP／Tauri command 共用 `javdl-core` 服務 | [ADR-010](../DECISIONS.md) |

**四個最容易被忽略的風險**

1. `rmcp` 的 Streamable HTTP **預設不啟用 `Origin` 驗證**（`allowed_origins` 空清單等於停用，為了向下相容）。必須明確呼叫 `enforce_origin_validation()` 或設定允許清單。[docs.rs 設定欄位](https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/tower/struct.StreamableHttpServerConfig.html)
2. 2026-07-28 規格**移除了 `initialize` 握手與 session**，但現實中的 agent 可能還是 legacy 版本。不要自己寫死版本判斷，交給 `rmcp` 的雙世代協商。[版本相容性](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning)
3. stdio 模式的 **stdout 是 JSON-RPC 通道**，任何 `println!`、Tauri log 或進度條都會破壞協定；日誌只能寫 stderr。[stdio 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)
4. **「工具呼叫被取消」不等於「下載工作被取消」**。MCP 的取消只針對那一次請求；已排入佇列的下載必須另外用 `cancel_download` 工具取消。[取消規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation)

---

## 1. Rust MCP SDK：`rmcp`

### 1.1 基本資料

| 項目 | 值 | 來源 |
|---|---|---|
| crate | `rmcp` | [crates.io](https://crates.io/crates/rmcp) |
| 最新版本 | **3.16.0**（2026-12-17 發佈） | [crates.io/rmcp](https://crates.io/crates/rmcp) |
| 官方 repo | `github.com/modelcontextprotocol/rust-sdk` | [GitHub](https://github.com/modelcontextprotocol/rust-sdk) |
| 文件 | `docs.rs/rmcp` | [docs.rs](https://docs.rs/rmcp/latest/rmcp/) |
| 授權 | **Apache-2.0**（3.16.0）；早期 0.x 曾標 MIT/Apache-2.0 | [crates.io/rmcp](https://crates.io/crates/rmcp)、[Cargo.toml](https://github.com/modelcontextprotocol/rust-sdk/blob/main/Cargo.toml) |
| MSRV | **Rust 1.88** | [crates.io/rmcp](https://crates.io/crates/rmcp) |
| edition | 2024 | [crates.io/rmcp](https://crates.io/crates/rmcp) |
| 配套 crate | `rmcp-macros`（`#[tool]`、`#[prompt]` 等巨集） | [rmcp-macros README](https://github.com/modelcontextprotocol/rust-sdk/blob/main/crates/rmcp-macros/README.md) |
| 下載量 | 約 6,850 萬次（全期）、4,040 萬次（近期） | [crates.io API](https://crates.io/api/v1/crates/rmcp) |

本專案的 workspace 已是 `edition 2024`，本機 rustc 1.97.1，高於 MSRV 1.88，沒有相容性問題。

### 1.2 維護狀態

- 這是 **modelcontextprotocol 組織下的官方 SDK**，不是個人 fork；repo 描述為 "The official Rust SDK for the Model Context Protocol"。[GitHub](https://github.com/modelcontextprotocol/rust-sdk)
- 發佈非常頻繁：3.16.0（2026-12-17）、3.15.0（2026-12-15）、3.14.0（2026-12-14）、3.13.0（2026-12-09）……版本節奏是「小步快跑」。[crates.io/rmcp](https://crates.io/crates/rmcp)
- Repo 在 2026-12-20 仍有 push；約 4,260 stars、789 forks、107 open issues。[GitHub API](https://api.github.com/repos/modelcontextprotocol/rust-sdk)
- 維護者採每週輪值（weekly rotation），PR 最終由輪值維護者決定。[rust-sdk README](https://github.com/modelcontextprotocol/rust-sdk)
- SDK 宣告實作 **MCP `2026-07-28`** 穩定版規格，同時相容 **`2025-11-25`** 與更早版本。[rust-sdk README](https://github.com/modelcontextprotocol/rust-sdk)

**版本策略建議**：`Cargo.toml` 用 `rmcp = "3.16"`，並把 `Cargo.lock` 入版控。3.x 內部仍常新增欄位（例如近期新增的 `skill-digest` feature），開發期鎖住 minor 版本、升級時看 [3.x migration guide](https://github.com/modelcontextprotocol/rust-sdk/discussions/969)。

### 1.3 為什麼不用其他做法

- 規格本身是 transport-agnostic 的 JSON-RPC，自刻一層並非不可能；但版本協商、Streamable HTTP、取消、進度、Tasks 這些細節很多，官方 SDK 已提供，重寫只會製造分歧。[基本協定](https://modelcontextprotocol.io/specification/2026-07-28/basic)
- `rmcp` 是官方 SDK；其他第三方 Rust MCP crate 在本次調查中沒有官方背書，不建議。

---

## 2. 用 `rmcp` 定義 tools、resources、prompts 與 transports

### 2.1 Cargo 依賴與 features

`rmcp` 的 feature 設計是「伺服器核心」＋「各 transport 分開」：[docs.rs feature flags](https://docs.rs/rmcp/latest/rmcp/)

```toml
[dependencies]
rmcp = { version = "3.16", features = [
    "transport-io",                    # stdio server
    "transport-streamable-http-server", # Streamable HTTP server
] }
tokio = { version = "1", features = ["macros", "rt-multi-thread", "io-std", "io-util", "net", "signal", "sync"] }
tokio-util = { version = "0.7", features = ["rt"] }   # CancellationToken
axum = "0.8"                                          # rust-sdk 範例使用 0.8
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "fmt"] }
```

- `transport-io` 啟用 server 端 stdio；`transport-streamable-http-server` 啟用 HTTP server transport，且會帶入 `server`。[docs.rs transport](https://docs.rs/rmcp/latest/rmcp/transport/index.html)
- `server` 與 `macros` 在預設 features 內；`schemars` 由 `server` 帶入，`rmcp` 也重新匯出 `schemars`，derive 時用 `rmcp::schemars::JsonSchema` 可避免版本不一致。[docs.rs rmcp](https://docs.rs/rmcp/latest/rmcp/)、[README](https://github.com/modelcontextprotocol/rust-sdk#json-schema-2020-12)
- axum 版本對齊 rust-sdk 範例的 `0.8`。[examples/servers/Cargo.toml](https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/Cargo.toml)

### 2.2 Tools

`rmcp` 用三個巨集把一般 Rust 函式變成 MCP tool：[README § Tools](https://github.com/modelcontextprotocol/rust-sdk#tools)

- `#[tool]`：標記單一函式。
- `#[tool_router]`：掃描 impl block，產生工具路由。
- `#[tool_handler]`：產生 `call_tool` / `list_tools`。
- 只有工具、沒有其他 capability 時可用 `#[tool_router(server_handler)]`，省掉另一個 `impl ServerHandler`。

```rust
use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_router,
    ErrorData as McpError,
};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchArgs {
    /// 搜尋關鍵字。
    pub query: String,
    /// 站點代號；省略表示全部已啟用站點。
    pub site: Option<String>,
    /// 最多回傳幾筆（1..=50，預設 20）。
    pub limit: Option<u32>,
}

#[tool_router]
impl JavdlMcp {
    #[tool(description = "在已啟用的站點搜尋影片")]
    async fn search_videos(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, McpError> {
        let limit = args.limit.unwrap_or(20).clamp(1, 50);
        match self.services.sites.search(&args.query, args.site.as_deref(), limit).await {
            Ok(hits) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&hits).unwrap_or_default(),
            )])),
            Err(err) => Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "站點搜尋失敗：{err}"
            ))])),
        }
    }
}
```

重點：

- **參數型別**：`Parameters<T>`，`T: Deserialize + JsonSchema`。`inputSchema` / `outputSchema` 由 `T` 的欄位推導；型別名稱與型別上的 doc comment 不會進 schema，只有欄位名稱、型別與欄位 doc comment 會。[README § Tools](https://github.com/modelcontextprotocol/rust-sdk#tools)
- **schema 方言**：`schemars` 產生 JSON Schema 2020-12，正是 MCP 規格要求的方言。[README § JSON Schema 2020-12](https://github.com/modelcontextprotocol/rust-sdk#json-schema-2020-12)、[MCP JSON Schema usage](https://modelcontextprotocol.io/specification/2026-07-28/basic#json-schema-usage)
- **回傳型別**：可以是 `String`、`CallToolResult`、`Result<CallToolResult, McpError>` 等。[README § Tools](https://github.com/modelcontextprotocol/rust-sdk#tools)
- **內容型別**：`ContentBlock::text`、`::image`（base64 + MIME）、`::audio`、`::resource`（embedded resource）；`CallToolResult::success` / `::error`。[README § Tool result content types](https://github.com/modelcontextprotocol/rust-sdk#tool-result-content-types)
- **無參數工具**：`inputSchema` 仍必須是合法 JSON Schema object；規格建議 `{ "type": "object", "additionalProperties": false }`。[Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)
- **工具名稱**：1–128 字元，建議只使用 ASCII 大小寫字母、數字、`_`、`-`、`.`，且同一 server 內唯一。[Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)

#### 錯誤分類（極重要）

| 情況 | 回傳方式 | 範例 | 來源 |
|---|---|---|---|
| 工具執行失敗，但模型可以自行修正 | `Ok(CallToolResult::error(vec![...]))` → `isError: true` | 站點暫時 500、找不到符合的影片、參數值超出業務規則 | [Tools 規格 § Error Handling](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling) |
| 請求本身無法處理 | `Err(McpError)`（JSON-RPC error） | 未知工具 `-32602`、參數結構不符 schema `-32602`、伺服器內部錯誤 `-32603` | [Tools 規格 § Error Handling](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling)、[JSON-RPC 2.0](https://www.jsonrpc.org/specification) |
| 資源不存在 | JSON-RPC `-32602`（舊版是 `-32002`） | `resources/read` 不存在的 URI | [Resources 規格 § Error Handling](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#error-handling) |

`rmcp` README 的原則：「**whose problem is it?**」工具層問題用 `CallToolResult::error`，協定層問題用 `Err(McpError)`。客戶端會把 `isError` 的內容交給模型，但協定錯誤通常只會顯示成不透明錯誤。[rmcp README § Error handling](https://github.com/modelcontextprotocol/rust-sdk#error-handling)

若需要覆寫 `ServerHandler::call_tool`（例如 Tasks／MRTR），回傳型別是 `CallToolResponse`，不是 `CallToolResult`：

```rust
async fn call_tool(
    &self,
    request: CallToolRequestParams,
    context: RequestContext<RoleServer>,
) -> Result<CallToolResponse, McpError> { /* ... */ }
```

[task demo 範例](https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/common/task_demo.rs)

### 2.3 Resources

Resources 是給應用程式／模型讀取的資料，以 URI 識別；由 `ServerHandler` 的方法實作，不是巨集。[README § Resources](https://github.com/modelcontextprotocol/rust-sdk#resources)

```rust
use rmcp::{
    model::*,
    service::RequestContext,
    ErrorData as McpError, RoleServer, ServerHandler,
};

impl ServerHandler for JavdlMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::from_build_env())
        .with_instructions("JAV 下載器：站點搜尋、影片資訊、下載佇列與歷史。")
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult {
            resources: vec![
                Resource::new("javdl://queue", "下載佇列"),
                Resource::new("javdl://history", "下載歷史"),
            ],
            next_cursor: None,
            meta: None,
        })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, McpError> {
        match request.uri.as_str() {
            "javdl://queue" => Ok(ReadResourceResult::new(vec![
                ResourceContents::text(self.queue_json().await?, &request.uri),
            ])),
            "javdl://history" => Ok(ReadResourceResult::new(vec![
                ResourceContents::text(self.history_json().await?, &request.uri),
            ])),
            _ => Err(McpError::resource_not_found(
                "resource_not_found",
                Some(serde_json::json!({ "uri": request.uri })),
            )),
        }
    }
}
```

- **Capability**：`resources` 必須宣告；`listChanged` / `subscribe` 是可選子能力，只有真的會通知時才宣告。[Resources 規格 § Capabilities](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#capabilities)
- **URI 設計**：本專案可用 `javdl://` 自訂 scheme（RFC 3986）。不要暴露任意 `file://`；若真的要用 `file://`，規格要求消毒路徑、防目錄穿越。[Resources 規格 § Security](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#security-considerations)
- **binary**：`ResourceContents::blob(base64, uri)`；文字用 `::text`。[README](https://github.com/modelcontextprotocol/rust-sdk#resources)
- **模板**：若要參數化 URI（例如 `javdl://history/{job_id}`），實作 `list_resource_templates` 並回 `ResourceTemplate::new(...)`。[README](https://github.com/modelcontextprotocol/rust-sdk#resources)

### 2.4 Prompts

Prompts 是使用者主動選用的樣板訊息（例如 slash command），由 `#[prompt_router]` / `#[prompt]` / `#[prompt_handler]` 定義。[README § Prompts](https://github.com/modelcontextprotocol/rust-sdk#prompts)

```rust
use rmcp::{
    handler::server::{router::prompt::PromptRouter, wrapper::Parameters},
    model::*,
    prompt, prompt_handler, prompt_router, schemars::JsonSchema,
    ErrorData as McpError, ServerHandler,
};

#[derive(Debug, serde::Deserialize, JsonSchema)]
pub struct PlanArgs {
    /// 想下載的條件，例如「JableTV 上某某系列的 HD」。
    pub criteria: String,
}

#[derive(Clone)]
pub struct JavdlMcp {
    prompt_router: PromptRouter<Self>,
    // ... services
}

#[prompt_router]
impl JavdlMcp {
    fn new_(services: AppServices) -> Self {
        Self { prompt_router: Self::prompt_router(), /* ... */ }
    }

    #[prompt(name = "plan_download", description = "依條件規劃下載步驟")]
    async fn plan_download(
        &self,
        Parameters(args): Parameters<PlanArgs>,
    ) -> Result<GetPromptResult, McpError> {
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            Role::User,
            format!(
                "請先搜尋符合『{}』的影片，列出站點、標題與大小，\
                 等我確認後再加入下載佇列。不要自行開始下載。",
                args.criteria
            ),
        )]))
    }
}

#[prompt_handler]
impl ServerHandler for JavdlMcp { /* get_info 等 */ }
```

- Prompt 函式可回 `Vec<PromptMessage>`、`GetPromptResult` 或 `Result<T, McpError>`。[README](https://github.com/modelcontextprotocol/rust-sdk#prompts)
- 錯誤：無效 prompt 名稱／缺少必要參數用 `-32602`，內部錯誤用 `-32603`。[Prompts 規格 § Error Handling](https://modelcontextprotocol.io/specification/2026-07-28/server/prompts#error-handling)
- Prompts 是 **user-controlled**，不是模型自動呼叫；不要把需要模型自動執行的動作放進 prompt。[Prompts 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/prompts)
- 對本專案，prompt 是加分項。最小可用版本可以只提供 tools + resources；ADR-010 也沒有強制 prompts。[ADR-010](../DECISIONS.md)

### 2.5 Transports

`rmcp` 的 transport 是可插拔的；任何 `Transport` 實作都能丟給 `.serve(...)`。[README § Transports](https://github.com/modelcontextprotocol/rust-sdk#transports)

| Transport | Server API | Feature | 說明 | 來源 |
|---|---|---|---|---|
| **stdio** | `transport::stdio()` | `transport-io` | 最常見的本機 MCP；client 以子程序啟動 server | [README](https://github.com/modelcontextprotocol/rust-sdk#stdio) |
| **Streamable HTTP** | `StreamableHttpService`（Tower service） | `transport-streamable-http-server` | 單一 HTTP endpoint；JSON 或 request-scoped SSE | [README](https://github.com/modelcontextprotocol/rust-sdk#streamable-http) |
| **Worker / in-process** | `WorkerTransport` | `transport-worker` | 測試或嵌入用，不需真實 I/O | [docs.rs transport](https://docs.rs/rmcp/latest/rmcp/transport/index.html) |
| **Legacy HTTP+SSE（2024-11-05）** | 無 | — | SDK 明確不提供；規格已棄用 | [README](https://github.com/modelcontextprotocol/rust-sdk#legacy-httpsse-transport-2024-11-05--intentionally-not-provided) |

**stdio server 最小骨架**（注意日誌寫 stderr）：

```rust
use rmcp::{ServiceExt, transport::stdio};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // stdout 是 JSON-RPC 通道，日誌一律走 stderr。
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let service = JavdlMcp::new(AppServices::open()?).serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
```

這個寫法對照官方 `task_stdio` 範例（`tracing_subscriber` 明確 `.with_writer(std::io::stderr)`）。[task_stdio.rs](https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/task_stdio.rs)

**Streamable HTTP server 最小骨架**（取自官方 `counter_streamhttp` 範例）：

```rust
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

let ct = tokio_util::sync::CancellationToken::new();

let service = StreamableHttpService::new(
    || Ok(JavdlMcp::new(AppServices::open()?)),
    LocalSessionManager::default().into(),
    StreamableHttpServerConfig::default()
        .with_cancellation_token(ct.child_token()),
);

let router = axum::Router::new().route_service("/mcp", service);
let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;

axum::serve(listener, router)
    .with_graceful_shutdown(async move {
        tokio::signal::ctrl_c().await.ok();
        ct.cancel();
    })
    .await?;
```

[docs.rs 模組](https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/index.html)、[counter_streamhttp.rs](https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/counter_streamhttp.rs)

### 2.6 服務生命週期 API

| API | 行為 | 來源 |
|---|---|---|
| `serve(transport)` | 等待對端建立協定生命週期（legacy 是 `initialize`），回傳 service handle | [README § Build a server](https://github.com/modelcontextprotocol/rust-sdk#build-a-server) |
| `waiting()` | 等待服務關閉，回傳原因 | [README](https://github.com/modelcontextprotocol/rust-sdk#build-a-server) |
| `cancel()` | 主動取消服務 | [README](https://github.com/modelcontextprotocol/rust-sdk#build-a-server) |
| `serve_with_ct(token)` | 啟動階段可取消（`serve()` 本身沒有 timeout） | [README](https://github.com/modelcontextprotocol/rust-sdk#build-a-server) |

**坑**：`serve()` 沒有啟動逾時。若對端只送 `ping` 之類不建立生命週期的請求，它會一直等。對不可信來源要用 `tokio::time::timeout` 或 `serve_with_ct()`。[README](https://github.com/modelcontextprotocol/rust-sdk#build-a-server)

**Windows stdio 坑**：Tokio 的 stdin 是阻塞讀取，無法取消。程式關閉 runtime 時可能仍等 stdin 的 EOF。server 端要尊重 EOF：stdin 關閉就退出。[README](https://github.com/modelcontextprotocol/rust-sdk#build-a-server)、[stdio 規格 § Shutdown](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio#shutdown)

---

## 3. 在 Tauri 2 App 裡同時跑 MCP server

### 3.1 Tauri 的 async runtime 事實

（本調查時 docs.rs 上的 `tauri` 版本是 **2.13.1**。）

- `tauri::async_runtime` 是 **Tauri 自己的 tokio 單例 runtime**，也開放給使用者。`Builder::setup`、plugin `initialize` 都在這個 runtime 上執行。[docs.rs async_runtime](https://docs.rs/tauri/latest/tauri/async_runtime/)
- 提供 `spawn`、`spawn_blocking`、`block_on`、`handle`，並重新匯出常用的 tokio 型別（`Mutex`、`RwLock`、`Sender`/`Receiver`、`JoinHandle` 等）。[docs.rs async_runtime](https://docs.rs/tauri/latest/tauri/async_runtime/)
- `async` Tauri command 會被丟到 `async_runtime::spawn`；非 async command 在主執行緒跑，除非標 `#[tauri::command(async)]`。[Tauri: Calling Rust](https://v2.tauri.app/develop/calling-rust/#async-commands)
- **不要在 App 內再建第二個 tokio runtime**。GUI 模式用 `tauri::async_runtime`；只有 `javdl mcp` 這種獨立 CLI 子命令才用 `#[tokio::main]`。

### 3.2 建議的生命週期設計

需求：桌面 App 可選擇開啟只綁 `127.0.0.1` 的 Streamable HTTP endpoint，且關閉 App 時要乾淨停止。

設計原則：

1. **一個 supervisor 物件**放在 Tauri managed state：持有 `CancellationToken`、`JoinHandle`、目前 endpoint（`host:port`、token、啟動時間）。
2. 在 `setup` 裡 `tauri::async_runtime::spawn` 啟動；不要讓 `setup` 阻塞。
3. 停止時：`cancel.cancel()` → `await` server task（加 timeout）→ 清掉 endpoint。
4. `RunEvent::ExitRequested` 可以 `api.prevent_exit()` 攔一次，等非同步清理完再 `app.exit(0)`；`RunEvent::Exit` 是最後清理點。[RunEvent](https://docs.rs/tauri/latest/tauri/enum.RunEvent.html)、[ExitRequestApi](https://docs.rs/tauri/latest/tauri/struct.ExitRequestApi.html)
5. 若是 tray app，關窗不等於退出；只在真正退出時停 server。

```rust
use std::{ sync::{Arc, Mutex}, time::Duration };
use tauri::{Manager, RunEvent};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct McpSupervisor {
    cancel: Mutex<Option<CancellationToken>>,
    task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    endpoint: Mutex<Option<McpEndpoint>>, // port、token（只留在記憶體）
}

impl McpSupervisor {
    async fn shutdown(&self, timeout: Duration) {
        if let Some(cancel) = self.cancel.lock().unwrap().take() {
            cancel.cancel();
        }
        if let Some(task) = self.task.lock().unwrap().take() {
            let _ = tokio::time::timeout(timeout, task).await; // 以 tauri::async_runtime::JoinHandle 的 await 為準
        }
        *self.endpoint.lock().unwrap() = None;
    }
}

fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let supervisor = Arc::new(McpSupervisor::default());
            app.manage(supervisor.clone());
            let config = Arc::new(AppConfig::load()?);
            let enabled = config.mcp_http_enabled;
            app.manage(config);
            if enabled {
                tauri::async_runtime::spawn(start_mcp_http(app.handle().clone()));
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("建立 Tauri App 失敗");

    let mut shutting_down = false;
    app.run(move |app_handle, event| match event {
        RunEvent::ExitRequested { api, .. } if !shutting_down => {
            shutting_down = true;
            api.prevent_exit();
            let app = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                app.state::<Arc<McpSupervisor>>()
                    .shutdown(Duration::from_secs(3))
                    .await;
                app.exit(0);
            });
        }
        _ => {}
    });
}
```

> 這是**設計示意**，不是官方範例。`prevent_exit` 後再 `exit(0)` 會再觸發一次 `ExitRequested`，所以需要 `shutting_down` 旗標避免迴圈；此模式**需驗證**。
> `JoinHandle` 是否能被 `timeout` 直接 await，以 docs.rs 的 `tauri::async_runtime::JoinHandle` 為準。[docs.rs](https://docs.rs/tauri/latest/tauri/async_runtime/enum.JoinHandle.html)

**更簡單的替代方案**：不攔 `ExitRequested`，只在 `RunEvent::Exit` 呼叫 `cancel.cancel()`。程序結束時 OS 會釋放 port，task 也隨 runtime 結束。代價是沒有「等下載狀態寫回」的保證。若 MCP 只是外部查詢介面，這已經足夠；若 MCP 工具會改動持久化狀態，建議用上面的兩段式關閉。

### 3.3 HTTP server 啟動與 bearer token

以下把 rmcp 的 Streamable HTTP service 與 axum middleware 組合（API 依官方範例）：

```rust
use std::time::Duration;
use axum::{
    extract::{Request, State},
    http::HeaderMap,
    middleware::Next,
    response::Response,
    routing::post,
    Router,
};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use tokio_util::sync::CancellationToken;

async fn start_mcp_http(
    handler: JavdlMcp,
    bearer: BearerToken,          // Clone + Send + Sync + 'static
    cancel: CancellationToken,
    app: tauri::AppHandle,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    app.state::<Arc<McpSupervisor>>()
        .endpoint
        .lock()
        .unwrap()
        .replace(McpEndpoint { addr, token_preview: bearer.preview() });

    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(cancel.child_token())
        // 本機 agent 不會送 Origin；任何帶 Origin 的請求一律拒絕。
        .enforce_origin_validation()
        .with_json_response(true)
        .with_sse_keep_alive(Some(Duration::from_secs(15)))
        .with_max_request_body_bytes(1024 * 1024);

    let service = StreamableHttpService::new(
        move || Ok(handler.clone()),
        LocalSessionManager::default().into(),
        config,
    );

    let router = Router::new()
        .route_service("/mcp", service)
        .layer(axum::middleware::from_fn_with_state(bearer, require_bearer));

    axum::serve(listener, router)
        .with_graceful_shutdown(async move { cancel.cancelled().await })
        .await
}

async fn require_bearer(
    State(expected): State<BearerToken>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Result<Response, axum::http::StatusCode> {
    let presented = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));

    match presented {
        Some(token) if expected.verify(token) => Ok(next.run(request).await),
        _ => Err(axum::http::StatusCode::UNAUTHORIZED),
    }
}
```

- `StreamableHttpService::new(service_factory, session_manager, config)` 的簽名與用法見官方範例。[counter_streamhttp.rs](https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/counter_streamhttp.rs)
- Bearer middleware 的模式取自官方 `simple_auth_streamhttp` 範例（用 `Authorization: Bearer` 前綴，失敗回 401）。[simple_auth_streamhttp.rs](https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/simple_auth_streamhttp.rs)
- `rmcp` 的 `auth` feature 是 **OAuth client** 端（`AuthClient`、`AuthorizationManager`、`CredentialStore` 等），不是 server 端 token 驗證器；server 端授權要自己做 middleware 或接 OAuth resource server。[docs.rs auth](https://docs.rs/rmcp/latest/rmcp/transport/auth/index.html)

### 3.4 共享狀態

- 用 `app.manage(Arc<AppServices>)`；Tauri 的 `State` 內部已處理共享，文件明確說「不需要再包 `Arc`」。[Tauri State Management](https://v2.tauri.app/develop/state-management/)
- `AppHandle` 是刻意設計成便宜的 clone，適合搬進 tokio task。[Tauri State Management § Do you need Arc?](https://v2.tauri.app/develop/state-management/)
- MCP handler 與 Tauri command 都持有同一個 `Arc<AppServices>`，才是真正的「共用核心 API」。
- UI 事件：`app.emit(...)`；MCP 進度：`ctx.peer.notify_progress(...)`。兩者都可由同一條 job event 流轉發。

### 3.5 Windows 注意事項

1. **stdio 的 stdout 純淨**：`javdl mcp` 模式只能把 JSON-RPC 寫 stdout；`tracing`／`eprintln!` 一律 stderr。Tauri 的日誌與 panic hook 也要確認不會寫 stdout。
2. **stdin EOF 要退出**：規格要求 server 在 stdin 關閉或讀到 EOF 時儘快退出；Windows client 必要時會用 `TerminateProcess` 或 Job Objects 強制結束。[stdio 規格 § Shutdown](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio#shutdown)
3. **GUI subsystem 與 console subsystem**：Tauri 的 Windows 執行檔慣例上是 `WINDOWS` subsystem（不需要 console，自己開視窗）；Microsoft 的定義是「應用程式不需要 console，因為它自己建立視窗」。[Microsoft /SUBSYSTEM](https://learn.microsoft.com/en-us/cpp/build/reference/subsystem-specify-subsystem) 若同一個 exe 要同時提供 `javdl mcp` 給 agent 以 pipe 啟動，stdio handle 通常仍可繼承，但**無 console 時 stdout/stderr 的行為需實測**。保守做法是：
   - GUI：`javdl-app.exe`（`WINDOWS` subsystem）；
   - CLI／MCP：`javdl.exe`（`CONSOLE` subsystem），`javdl mcp` 走後者；
   - 或單一 exe 但用 `AttachConsole(ATTACH_PARENT_PROCESS)` 接回父 console（**需驗證**）。
4. **位址用 `127.0.0.1`，不要用 `localhost`**：`localhost` 可能先解析到 `::1`，而 server 只綁 IPv4；client 設定要寫 `http://127.0.0.1:<port>/mcp`。規格也以 `127.0.0.1` 舉例。[Streamable HTTP 規格 § Security](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#security--endpoint)
5. **資料夾權限**：沿用 ADR-009 的 `%APPDATA%\javdl` 與 `%LOCALAPPDATA%\javdl`。MCP 工具不得接受任意路徑參數。[ADR-009](../DECISIONS.md)
6. **程序被強制終止**：Windows 沒有 SIGTERM 語意；Task Manager 結束程序不會跑 Drop。持久化狀態要在每個工具呼叫結束前寫入，不要依賴關閉時才 flush。

---

## 4. MCP 的授權與安全模型

### 4.1 stdio 的信任邊界

- stdio server 由 client 以子程序啟動，繼承啟動者的使用者權限與環境變數；沒有網路介面。
- 授權規格明確說：使用 **STDIO transport 的實作 SHOULD NOT 套用 OAuth 授權框架**，而是從環境取得憑證。[Authorization 規格 § Protocol Requirements](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)
- 安全最佳實務建議本機 server 使用 stdio 以「限制存取權只給 MCP client」；若用 HTTP，則必須限制存取（授權 token、Unix domain socket 或其他受限 IPC）。[Security Best Practices § Local MCP Server Compromise](https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/security_best_practices)
- **本專案的立場**：stdio 模式與使用者自己開的 shell／agent 同信任等級。不要因此給它更多權限；工具面仍只允許站點搜尋、影片資訊、佇列、狀態、取消、歷史。不得提供任意檔案讀寫、shell 或任意 URL 抓取。[ADR-010](../DECISIONS.md)

### 4.2 HTTP 的規格要求

| 要求 | 規格文字 | 來源 |
|---|---|---|
| Origin 驗證 | 「Servers **MUST** validate the `Origin` header on all incoming connections to prevent DNS rebinding attacks.」無效 Origin 回 **403 Forbidden** | [Streamable HTTP 規格 § Security](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#security--endpoint) |
| 只綁本機 | 「When running locally, servers **SHOULD** bind only to localhost (127.0.0.1) rather than all network interfaces (0.0.0.0).」 | [同上](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#security--endpoint) |
| 驗證 | 「Servers **SHOULD** implement proper authentication for all connections.」 | [同上](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#security--endpoint) |
| 授權框架 | HTTP transport **SHOULD** 遵循 OAuth 2.1-based 授權規格；授權本身是 OPTIONAL | [Authorization 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) |
| Bearer token | 用 `Authorization: Bearer <token>`；**MUST NOT** 放在 URI query string | [Authorization § Access Token Usage](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization#access-token-usage) |

### 4.3 `rmcp` 的預設值（必看）

`StreamableHttpServerConfig` 的欄位：[docs.rs](https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/tower/struct.StreamableHttpServerConfig.html)

| 欄位 | 預設行為 | 對本專案的意義 |
|---|---|---|
| `allowed_hosts` | **只接受 loopback host**：`localhost`、`127.0.0.1`、`::1`，防 DNS rebinding | 保持預設；**不要**呼叫 `disable_allowed_hosts()` |
| `allowed_origins` | **空清單 = 停用 Origin 驗證**（為了向下相容） | **必須**改：`enforce_origin_validation()` 或設定精確允許清單 |
| `allowed_hosts` 的方法 | `with_allowed_hosts` / `disable_allowed_hosts` | 後者文件明說「NOT recommended for public deployments」 |
| `allowed_origins` 的方法 | `with_allowed_origins` / `enforce_origin_validation` / `disable_allowed_origins` | 本機 agent 不送 Origin，用 `enforce_origin_validation()` 最嚴格 |
| `legacy_session_mode` | 預設 `true`，但只影響 `< 2026-07-28` 的 legacy client；現代版本一律 stateless | 保留預設以相容舊 agent |
| `json_response` | 預設 `false`（SSE） | 簡單工具可設 `true`；若 handler 先送 notification 仍會退回 SSE |
| `cancellation_token` | 預設新的 token | 由 supervisor 傳入 child token，關閉時 `cancel()` |
| `sse_keep_alive` | 預設 `Some(15 秒)`；`sse_retry` 預設 `Some(3 秒)` | 長工具呼叫可調整；`None` 時靜默斷線不會被發現 |
| `max_request_body_bytes` | 預設 **4 MiB** | 本機可調小（例如 1 MiB），降低濫用 |
| `stateless_protocol_metadata_required` | 預設 `false` | 只有在確定只服務 2026-07-28+ client 時才開，否則會拒絕 legacy client |

> **關鍵陷阱**：多數人會以為「官方 SDK 的 HTTP server 預設就是安全的」。Host 驗證確實預設開啟，但 **Origin 驗證預設關閉**。對本機 server 來說，這正是 DNS rebinding 的關鍵防線。

### 4.4 Bearer token 設計

規格要求與建議：

- Token 放 `Authorization` header，不放 URL query。[Authorization 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization#access-token-usage)
- 每次 App 啟動重新產生，至少 128 bits 隨機（建議 256 bits），Base64URL 編碼；只存在記憶體，不寫 log、不進設定檔、不進 URL。
- 只在 UI 顯示一次（可複製），並可「重新產生」；舊 token 立即失效。
- 比較時用常數時間比較，避免 timing side channel（**本專案建議**，非規格要求）。
- 失敗回 `401 Unauthorized`，並帶 `WWW-Authenticate: Bearer`（RFC 6750 §3）。[RFC 6750](https://datatracker.ietf.org/doc/html/rfc6750)
- 若同機有多個使用者，token 只保護「知道 token 的程式」；檔案權限仍要靠 Windows ACL。

> 這裡刻意**不做完整 OAuth**：MCP 授權框架是為受保護的遠端 HTTP server 設計的，完整流程包含 Resource Metadata（RFC 9728）、授權伺服器發現、PKCE 等。本機桌面 App 每次啟動一把隨機 token，已足以防止其他本機程序與瀏覽器誤用；代價是只支援能自訂 `Authorization` header 的 client（Inspector 可以 `--header`）。[Authorization 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)、[Inspector smoke 指南](https://github.com/modelcontextprotocol/inspector/blob/main/docs/cli-smoke-testing.md)
> 若之後要支援只會走 OAuth 的 client，再補 Protected Resource Metadata 與授權伺服器；這是功能擴充，不是 v1 必要條件。

### 4.5 DNS rebinding 防護（多層）

攻擊模型：使用者瀏覽惡意網站 → 網站的 domain 重新解析到 `127.0.0.1` → 瀏覽器對本機 MCP server 送請求。防線：

1. **只綁 `127.0.0.1`**（不監聽 `0.0.0.0`）。[Streamable HTTP 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#security--endpoint)
2. **Host header 驗證**：只接受 loopback authority（`rmcp` 預設）。
3. **Origin 驗證**：拒絕任何非預期 Origin（`rmcp` 預設關閉，必須開）。
4. **Bearer token**：即使前兩層被繞過，沒有 token 也不行。
5. **不加寬鬆 CORS**：不要回 `Access-Control-Allow-Origin: *`；本機 endpoint 不需要給瀏覽器用。

`Origin` 的比較是 `(scheme, host, port)`，`rmcp` 依 RFC 6454 實作。[docs.rs 設定欄位](https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/tower/struct.StreamableHttpServerConfig.html)、[RFC 6454](https://datatracker.ietf.org/doc/html/rfc6454)

### 4.6 權限最小化

- 工具面就只有六件事：站點搜尋、影片資訊、加入佇列、查狀態、取消、歷史。[ADR-010](../DECISIONS.md)
- 不提供任意檔案讀寫、shell、任意 URL 抓取。若 `get_video_info` 接受 URL，**必須**限制在已啟用的站點網域，否則就是 SSRF 跳板（本機 MCP 有權限打內網與雲端 metadata）。[Security Best Practices § SSRF](https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/security_best_practices)
- 若工具接受輸出路徑或子目錄，要 canonicalize 後確認仍在設定的媒體根目錄內，防目錄穿越。[Resources 規格 § Security](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#security-considerations)
- Job handle 要用不透明隨機 ID，且**不能把「持有 handle」當成授權**；每次呼叫都要驗證權限（即使目前只有單一 token）。[Security Best Practices § State Handle Hijacking](https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/security_best_practices)
- 工具輸入全部驗證（站點 enum、ID 格式、limit 上限）；輸出要消毒、截斷，不要把上游 HTML 原封不動塞給模型。[Tools 規格 § Security](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#security-considerations)

---

## 5. 測試 MCP server

### 5.1 MCP Inspector（官方工具）

`@modelcontextprotocol/inspector` 提供 web、CLI、TUI 三種介面，另有實驗性的 `mcpdo`；三者共用同一個 core，協定世代協商（legacy vs modern）也一致。[Inspector 官方文件](https://modelcontextprotocol.io/docs/2026-07-28/tools/inspector)、[Inspector repo](https://github.com/modelcontextprotocol/inspector)

基本用法：

```powershell
npx @modelcontextprotocol/inspector                    # web UI
npx @modelcontextprotocol/inspector --cli ...          # CLI（CI 用）
npx @modelcontextprotocol/inspector --tui ...          # TUI
```

對本專案的 stdio server：

```powershell
npx @modelcontextprotocol/inspector --cli javdl mcp --method tools/list --format json
```

對本機 HTTP endpoint（靜態 bearer）：

```powershell
npx @modelcontextprotocol/inspector --cli `
  --transport http --server-url http://127.0.0.1:8765/mcp `
  --header "Authorization: Bearer $env:JAVDL_MCP_TOKEN" `
  --method tools/call --tool-name get_download_status --format json
```

- `--format json` 輸出單一 JSON envelope，適合 `jq` 斷言。[smoke 指南](https://github.com/modelcontextprotocol/inspector/blob/main/docs/cli-smoke-testing.md)
- CLI 的退出碼是穩定分類：`0` 成功、`3` 需要授權、`4` 連不上、`5` server 回錯誤或工具 `isError`、`6` schema portability 錯誤、`14` stdio server 起不來等。[smoke 指南 § 5](https://github.com/modelcontextprotocol/inspector/blob/main/docs/cli-smoke-testing.md)
- CI 要**釘死 Inspector 版本**（`npx --yes @modelcontextprotocol/inspector@<exact>`），不要用浮動 latest。[smoke 指南](https://github.com/modelcontextprotocol/inspector/blob/main/docs/cli-smoke-testing.md)
- Node 需求：`^22.23.4 || ^24.22.1 || >=26.12.1`。[Inspector repo](https://github.com/modelcontextprotocol/inspector)

範例 smoke script（節錄概念）：

```bash
set -euo pipefail
mcp() { npx --yes @modelcontextprotocol/inspector@2.5.0 --cli javdl mcp --format json "$@"; }

mcp --method initialize | jq -e '.result.protocolVersion' > /dev/null
mcp --method tools/list | jq -e '[.result.tools[].name] | index("search_videos")' > /dev/null
mcp --method tools/call --tool-name get_download_status | jq -e '.result.isError != true' > /dev/null
```

（版本號只是示意，實作時換成當下釘死的版本。）

### 5.2 Rust 單元／整合測試

**(A) In-process MCP client／server**

`rmcp` 的 `transport-worker` 或 `transport-async-rw` 可以在同一測試程序內跑 client 與 server，不需真的開子程序：

```rust
#[tokio::test]
async fn lists_expected_tools() -> anyhow::Result<()> {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);

    let server = JavdlMcp::new(AppServices::test());
    let server_task = tokio::spawn(async move {
        server.serve(server_io).await?.waiting().await
    });

    let client = ().serve(client_io).await?;
    let tools = client.list_all_tools().await?;
    assert!(tools.iter().any(|tool| tool.name == "search_videos"));

    drop(client);
    server_task.await??;
    Ok(())
}
```

依據：[`IntoTransport` 支援 `(AsyncRead, AsyncWrite)`](https://docs.rs/rmcp/latest/rmcp/transport/index.html)、[`client` feature 的文件範例](https://github.com/modelcontextprotocol/rust-sdk#client-side)。`tokio::io::duplex` 兩端都實作 `AsyncRead + AsyncWrite`。[tokio docs](https://docs.rs/tokio/latest/tokio/io/fn.duplex.html)

**(B) HTTP router 測試**

`StreamableHttpService` 是 Tower service，可以直接對 axum `Router` 送 request，不需要真的綁 port：

- 帶正確 bearer + 無 Origin → 期望 200；
- 無 bearer → 401；
- 帶 `Origin: http://evil.example` → 403；
- 帶 `Host: evil.example` → 403；
- body 超過上限 → 413。

[`StreamableHttpService` 是 Tower service](https://github.com/modelcontextprotocol/rust-sdk#streamable-http)、[axum 測試方式](https://docs.rs/axum/latest/axum/test/index.html)

**(C) 核心邏輯**

`javdl-core` 的佇列、歷史、站點 adapter 用假資料與暫存目錄單元測試；MCP adapter 只測「JSON ↔ core DTO」的映射。

### 5.3 JSON-RPC fixtures 與官方 conformance

可以準備一組原始 JSON-RPC 訊息（每行一個）作為 fixture，逐一斷言：

| Fixture | 輸入 | 期望 | 依據 |
|---|---|---|---|
| `tools_list` | `tools/list` | 六個工具名稱、schema 是 object | [Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) |
| `unknown_tool` | `tools/call` name 不存在 | JSON-RPC error `-32602` | [Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling) |
| `bad_args` | `tools/call` 缺必要參數 | `isError: true` 或 `-32602`（依錯誤分類） | [Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling) |
| `resource_missing` | `resources/read` 不存在的 URI | `-32602` | [Resources 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#error-handling) |
| `modern_missing_meta` | 2026-07-28 請求缺 `_meta` 必要欄位 | `-32602` | [基本協定 `_meta`](https://modelcontextprotocol.io/specification/2026-07-28/basic#_meta) |
| `cancelled_tool` | 請求後送 `notifications/cancelled` | 不再收到該請求的回應 | [取消規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation) |
| `progress` | 帶 `progressToken` 的請求 | `notifications/progress` 遞增 | [進度規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/progress) |
| `http_no_token` | POST /mcp 無 Authorization | 401 | [授權規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) |
| `http_bad_origin` | `Origin: http://evil.example` | 403 | [Streamable HTTP 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#security--endpoint) |
| `http_bad_host` | `Host: evil.example` | 403 | [docs.rs 設定欄位](https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/tower/struct.StreamableHttpServerConfig.html) |
| `http_oversize` | body 超過 `max_request_body_bytes` | 413 | [docs.rs 設定欄位](https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/tower/struct.StreamableHttpServerConfig.html) |

另外官方 rust-sdk repo 有 `conformance/` 專案（含 `expected-failures-extensions.yaml`、結果目錄），可以參考它的測試方式或直接跑。[conformance](https://github.com/modelcontextprotocol/rust-sdk/tree/main/conformance)

規格的 TypeScript schema 與自動產生的 JSON Schema 是訊息格式的真相來源，可用來驗證 fixture：[schema.ts](https://github.com/modelcontextprotocol/specification/blob/main/schema/2026-07-28/schema.ts)、[schema.json](https://github.com/modelcontextprotocol/specification/blob/main/schema/2026-07-28/schema.json)

### 5.4 手動驗收清單

- [ ] `javdl mcp` 用 Inspector 連上，`tools/list` 正常。
- [ ] stdout 沒有任何非 JSON 的行（把 stdout 重導到檔案，逐行 `ConvertFrom-Json`）。
- [ ] 關閉 stdin（Inspector 結束）後 `javdl mcp` 會退出，不會卡住。
- [ ] App 的 HTTP endpoint 只監聽 `127.0.0.1`（`netstat -ano | findstr <port>`）。
- [ ] 無 token、錯 token、錯 Origin、錯 Host 都被拒。
- [ ] Token 不出現在 log、URL、設定檔。
- [ ] 關閉 App 後 port 已釋放。
- [ ] 下載中加入佇列 → 查狀態 → 取消 → 歷史，狀態一致。

---

## 6. 語意陷阱

| # | 陷阱 | 錯誤做法 | 正確做法 | 來源 |
|---|---|---|---|---|
| 1 | **版本世代錯置** | 只實作 2026-07-28 的 per-request metadata，或只實作 legacy `initialize` | 交給 `rmcp` 雙世代協商；HTTP 的 `MCP-Protocol-Version` header 必須與 body `_meta` 一致 | [Versioning](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning)、[Streamable HTTP](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#protocol-version-header) |
| 2 | **`resultType` 漏掉** | 自訂 JSON 結果沒有 `resultType` | 2026-07-28 每個 result 都要有；client 對舊 server 缺欄位時視為 `"complete"` | [基本協定 ResultType](https://modelcontextprotocol.io/specification/2026-07-28/basic#resulttype) |
| 3 | **capabilities 宣告過多或過少** | 宣告 `listChanged` 卻從不通知；或依賴 client 沒宣告的能力 | 只宣告實作的；server 不得假設 client 有未宣告能力，否則應回 `-32021` | [工具能力](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#capabilities)、[`_meta`](https://modelcontextprotocol.io/specification/2026-07-28/basic#_meta) |
| 4 | **工具錯誤用錯通道** | 上游 500 用 `Err(McpError)`；未知工具用 `isError` | 執行失敗 → `isError: true`；未知工具／壞請求 → JSON-RPC error | [Tools § Error Handling](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling) |
| 5 | **取消 ≠ 取消下載** | tool call 被取消就以為佇列工作也停了 | MCP 取消只中止該請求；工作取消要另設 `cancel_download` 工具 | [取消規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation) |
| 6 | **取消後還送回應** | 收到 `notifications/cancelled` 仍回結果 | server 應停止、釋放資源、**不得**再送該請求的訊息；競態下可能已完成的除外 | [取消規格 § Behavior](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation#behavior-requirements) |
| 7 | **忽略取消訊號** | tool handler 不看 `ctx.ct` | `RequestContext.ct` 會在收到取消通知時取消，長工作中 `select!` 它 | [docs.rs RequestContext](https://docs.rs/rmcp/latest/rmcp/service/struct.RequestContext.html) |
| 8 | **沒有 progress token 也送進度** | 無條件 `notify_progress` | 只有 client 在 `_meta.progressToken` 提供時才送；值必須遞增；完成後停止 | [進度規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/progress) |
| 9 | **長下載阻塞 tool call** | tool 一直等到下載完成 | 立即回 `job_id`；用 `get_download_status` 查；或 Tasks extension（client 需宣告） | [Stateful Tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#stateful-tools)、[Tasks](https://modelcontextprotocol.io/extensions/tasks/overview) |
| 10 | **stdio stdout 混日誌** | `println!`、進度條、Tauri log 寫 stdout | stdout 只能有 MCP message；日誌一律 stderr | [stdio 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio) |
| 11 | **stdin EOF 不退出** | 永遠等待更多輸入 | stdin 關閉／EOF 時退出 | [stdio 規格 § Shutdown](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio#shutdown) |
| 12 | **resource not found 用舊碼** | 回 `-32002` | 2026-07-28 是 `-32602`；client 仍應接受舊 server 的 `-32002` | [Resources § Error Handling](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#error-handling) |
| 13 | **無參數工具 schema 不合法** | `inputSchema: null` 或省略 | 必須是 object；建議 `{ "type": "object", "additionalProperties": false }` | [Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) |
| 14 | **工具名稱不合規** | 空白、逗號、超長名稱 | 1–128 字元；ASCII 字母數字 `_` `-` `.`；同 server 唯一 | [Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) |
| 15 | **依賴 `Mcp-Session-Id`** | 把 HTTP session 當狀態 | 2026-07-28 已無 session；GET/DELETE 對 modern-only server 應回 405；`Last-Event-ID` 不支援 | [Streamable HTTP § Backward Compatibility](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#earlier-streamable-http-revisions) |
| 16 | **Origin 驗證沒開** | 用 `StreamableHttpServerConfig::default()` 就上線 | 明確實施 `enforce_origin_validation()` 或設定精確允許清單；Host 驗證保持預設 | [docs.rs 設定](https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/tower/struct.StreamableHttpServerConfig.html) |
| 17 | **Token 放 URL** | `?token=...` | 只用 `Authorization: Bearer`；規格明文禁止 query string | [Authorization 規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization#access-token-usage) |
| 18 | **Server 主動送 JSON-RPC request** | 從 server 發 `sampling/createMessage` 等 | 2026-07-28 改用 MRTR：回 `InputRequiredResult`，client 重送原請求 | [MRTR](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr)、[changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog) |
| 19 | **重試沿用同一 request id** | 斷線後用同 id 重送 | id 在同一 sender 的 in-flight 請求中必須唯一；重試用新 id（沒有 SSE 重送） | [基本協定 Requests](https://modelcontextprotocol.io/specification/2026-07-28/basic#requests)、[changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog) |
| 20 | **亂用 `-32000` 區間** | 自訂錯誤碼塞在 `-32000`～`-32019` | 該區間是 legacy；MCP 保留 `-32020`～`-32099`；自訂碼放在 `-32768`～`-32000` 之外 | [基本協定 Error Codes](https://modelcontextprotocol.io/specification/2026-07-28/basic#error-codes) |
| 21 | **把 annotations 當安全依據** | 因為 `readOnlyHint` 就跳過確認 | annotations 不可信，除非 server 本身可信；client 仍要人工確認敏感操作 | [Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) |
| 22 | **分頁 cursor 無限迴圈** | 永遠回同一個 `next_cursor` | 最後一頁回 `None`；rmcp client 有 64 頁上限並會報錯 | [rmcp 分頁](https://github.com/modelcontextprotocol/rust-sdk#pagination) |
| 23 | **工具輸出未消毒** | 直接把上游 HTML 或巨大 JSON 塞給模型 | 只回必要欄位、截斷長度、標明資料來源；避免 prompt injection | [Tools § Security](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#security-considerations) |

### 6.1 較詳細的三個陷阱

**（A）`isError` vs JSON-RPC error**

規格的分界是「模型能不能自行修正」：

- `isError: true`：工具執行了，但失敗（API 失敗、輸入值超出範圍、商業規則）。client **SHOULD** 把內容交給模型，讓它換參數重試。[Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling)
- JSON-RPC error：請求本身不對（未知工具、schema 不符、server 內部錯誤）。client **MAY** 轉給模型，但通常無法恢復。[Tools 規格](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling)

`rmcp` 對應：`Ok(CallToolResult::error(...))` vs `Err(McpError::invalid_params(...))`。[rmcp README](https://github.com/modelcontextprotocol/rust-sdk#error-handling)

**（B）取消與長工作**

- stdio：client 送 `notifications/cancelled`，帶 request id 與 optional reason。[取消規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation)
- Streamable HTTP：client 關閉該請求的 SSE response stream，即取消；不送 notification。[Streamable HTTP § Cancellation](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#cancellation)
- server 收到後：`RequestContext.ct` 被取消；handler 應 `select!` 它、停止工作、**不要回 response**。[docs.rs RequestContext](https://docs.rs/rmcp/latest/rmcp/service/struct.RequestContext.html)
- 已 `enqueue` 的下載工作是另一個生命週期，有自己的 `CancellationToken`；MCP 的取消不應自動殺掉它（否則使用者一關 chat，下載就消失）。只有 `cancel_download` 工具或 UI 才取消工作。

**（C）長下載的回報**

三層設計：

1. **立即回 handle**：`enqueue_download` → `{ "job_id": "dl_...", "status": "queued" }`。規格的 Stateful Tools 明確建議用顯式 handle，而非依賴連線狀態。[Tools § Stateful Tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#stateful-tools)
2. **輪詢**：`get_download_status { job_id? }` → 狀態、百分比、速度、ETA、錯誤。若 client 有 `progressToken`，可在一個可選的 `wait_for_download` 工具中送 `notifications/progress`。[進度規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/progress)
3. **Tasks extension（可選）**：client 宣告 `io.modelcontextprotocol/tasks` 時，server 可把長工作回成 `CreateTaskResult`，client 用 `tasks/get` 輪詢、`tasks/cancel` 取消。`rmcp` 有 `TaskManager` 支援。[Tasks](https://modelcontextprotocol.io/extensions/tasks/overview)、[task demo](https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/common/task_demo.rs)

不要為了 tasks 而 tasks：下載本身已經是非同步佇列，handle 模式最簡單、client 相容性最好。Tasks 適合「`wait_for_download` 這種真的會掛住的工作」。

---

## 7. 架構建議：桌面 App 與 MCP 共用核心 API

### 7.1 Crate 佈局

延續現有 workspace（`rust/crates/*` + `rust/app`）：

```text
rust/
├─ crates/
│  ├─ javdl-core/     # 領域模型與服務：站點、影片資訊、下載佇列、歷史（既有）
│  ├─ javdl-http/     # HTTP client（既有）
│  ├─ javdl-hls/      # HLS（既有）
│  └─ javdl-mcp/      # 新增：MCP adapter（依賴 javdl-core + rmcp）
└─ app/               # Tauri 2 桌面 App 與 `javdl` binary
```

- `javdl-mcp` 只放「MCP 介面層」：`ServerHandler` 實作、工具參數/回應 DTO、stdio runner、HTTP service 組裝。不要在這裡放商業邏輯。
- `javdl-core` 不知道 MCP 的存在。這樣 CLI、GUI、MCP 三種入口共用同一套行為（呼應 [ADR-010](../DECISIONS.md) 與 [ADR-004 行為一致](../DECISIONS.md)）。
- `javdl-app` 的 Tauri command 也只呼叫 `javdl-core`。

### 7.2 核心 API 形狀

```rust
pub struct AppServices {
    pub sites: SiteCatalog,
    pub downloads: DownloadQueue,
    pub history: HistoryStore,
}

impl DownloadQueue {
    pub async fn enqueue(&self, request: EnqueueRequest) -> Result<JobSnapshot, QueueError>;
    pub async fn snapshot(&self, job: Option<JobId>) -> Result<Vec<JobSnapshot>, QueueError>;
    pub async fn cancel(&self, job: JobId) -> Result<CancelOutcome, QueueError>;
    pub fn events(&self) -> tokio::sync::broadcast::Receiver<JobEvent>;
}
```

- `JobSnapshot` / `JobEvent` 用 `serde::Serialize`，Tauri command 與 MCP 都能序列化。
- MCP 的 `Args` 型別放 `javdl-mcp`，由 `JsonSchema` derive；不要讓 `schemars` 進到 `javdl-core`。
- 錯誤分兩層：`javdl-core` 的 `QueueError`（業務錯誤）→ MCP adapter 決定 `isError` 或 `McpError`；Tauri command 則轉成可序列化的 `{ code, message }`。

### 7.3 工具對應表

| MCP 工具 | Core 呼叫 | 參數 | 回傳 | 錯誤分類 |
|---|---|---|---|---|
| `search_videos` | `sites.search` | `query`, `site?`, `limit?` | `VideoSummary[]` | 上游失敗 → `isError`；參數範圍 → `-32602` |
| `get_video_info` | `sites.video_info` | `video_ref`（站點 + ID，或受限網域 URL） | `VideoDetail` | 找不到 → `isError`；未知站點 → `-32602` |
| `enqueue_download` | `downloads.enqueue` | `video_ref`, `quality?` | `{ job_id, status }` | 重複／不支援 → `isError` |
| `get_download_status` | `downloads.snapshot` | `job_id?` | `JobSnapshot[]` | 未知 job → `isError` |
| `cancel_download` | `downloads.cancel` | `job_id` | `{ cancelled: bool }` | 已結束 → `isError` |
| `list_download_history` | `history.list` | `cursor?`, `limit?`, `status?`, `site?` | `{ items, next_cursor? }` | 參數錯誤 → `-32602` |

資源（可選）：`javdl://queue`、`javdl://history`、`javdl://history/{job_id}`。
Prompt（可選）：`plan_download`（先規劃，不自動下載）。

### 7.4 單一寫入者與兩個程序

**這是本架構最容易被低估的問題**：`javdl mcp`（stdio 子程序）與桌面 App 是兩個 OS 程序。「共用核心 API」是程式碼層面的共用，不代表記憶體裡的佇列是同一個。

三個選項：

| 選項 | 做法 | 優點 | 缺點 |
|---|---|---|---|
| A. 各自擁有（v1 建議） | 兩個程序各自開 `AppServices`；用檔案鎖或 SQLite 單一寫入者避免衝突 | 簡單、`javdl mcp` 不需 App 在跑 | 兩邊佇列不共享；必須確保同一時間只有一個 writer |
| B. Attach（後續） | `javdl mcp` 透過本機 IPC（Windows named pipe／AF_UNIX）把命令轉給 App 的 `AppServices` | 單一佇列、單一真相；UI 看得到 MCP 的工作 | 需要 IPC 層與 App 必須在跑 |
| C. 只做 App 內 HTTP | stdio 模式也連到 App 的 HTTP endpoint | 重用 bearer 與現有服務 | 雞生蛋：stdio 變成 proxy；agent 需先知道 port/token |

**建議**：v1 用 A，並在 `%APPDATA%\javdl` 放一個 process lock（例如 lock file 或 SQLite 的單一連線），第二個程序啟動時若拿不到鎖，明確提示「桌面 App 正在執行，請改用 App 內的 MCP endpoint」或「以唯讀模式啟動」。等 IPC 有需求再升級到 B。

**需驗證**：Windows named pipe 在 tokio 的支援（`tokio::net::windows::named_pipe`）與權限模型；AF_UNIX 在 Windows 10 1803+ 也可用，但桌面 App 與 CLI 的相容性要以實測為準。

### 7.5 共用事件流

```text
DownloadQueue ──broadcast<JobEvent>──┬──> Tauri: app.emit("download-progress", ...)
                                     ├──> MCP: notifications/progress（有 token 時）
                                     └──> CLI: indicatif / tracing
```

- 佇列是唯一真相；UI、MCP、CLI 都是訂閱者。
- MCP 的進度只在該次 `tools/call` 有 `progressToken` 且仍在執行時送；工作完成後停止。[進度規格](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/progress)
- UI 事件與 MCP 進度互不阻塞：用 `broadcast` 加 lag 處理，不要讓慢的 MCP client 卡住下載。

### 7.6 安全性架構小結

- stdio：繼承使用者權限，工具面最小化；無需 token。
- HTTP：`127.0.0.1` + Host/Origin 驗證 + 每次啟動 bearer token；不開 CORS。
- 兩個入口都只呼叫 `javdl-core` 的六個操作，不得繞過。
- Token、路徑、下載佇列狀態都要當作敏感資料：不進 log、不進 URL、不外洩到工具輸出。

---

## 8. 待驗證清單（實作前後要回頭確認）

| 項目 | 為何需要驗證 | 怎麼驗 |
|---|---|---|
| `rmcp` 3.16 的精確 API 名稱 | 3.x 變動快；本報告的欄位與方法是 2026-12-21 docs.rs 所見 | 以 `cargo doc` / docs.rs 對照，編譯測試 |
| `tauri::async_runtime::JoinHandle` 能否 timeout await | 關閉清理設計依賴它 | 寫一個 spike |
| `prevent_exit` + `app.exit(0)` 的迴圈行為 | 本報告的 supervisor 是設計示意 | 在 Windows 實機測試 |
| Tauri binary 以 stdio MCP 被 agent 啟動時的行為 | GUI subsystem 下的 stdout/stderr | 用 Inspector 從 cmd/PowerShell 啟動實測 |
| `axum` 版本與 `rmcp` 範例一致 | 避免 trait 不相容 | 對齊 rust-sdk `examples/servers/Cargo.toml`（0.8） |
| OS CSPRNG crate API | 不同版本 API 不同 | 查該 crate docs.rs 後再寫 |
| Claude Code／Codex／OpenCode 目前支援的協定世代 | 決定是否要測 legacy 路徑 | 用 Inspector 與各 client 實測 |
| `localhost` vs `127.0.0.1` | IPv6 解析可能造成連不上 | 測試連線字串 |
| Inspector 對 401 的退出碼分類 | CI 斷言要精確 | 故意不帶 token 跑一次 |
| 單一 writer 的檔案鎖機制 | 兩程序佇列衝突 | 同時開 App 與 `javdl mcp` 測試 |

---

## 9. 建議的實作順序

1. `javdl-mcp` crate：定義 `JavdlMcp` handler + 六個工具（先回傳假資料），用 in-process client 測試。
2. `javdl mcp` stdio 子命令：Inspector smoke 通過；確認 stdout 純淨與 EOF 退出。
3. `javdl-core` 的佇列／歷史 API：取代假資料；補單元測試。
4. App 內 HTTP endpoint：bearer middleware、Origin/Host 驗證、生命週期與關閉清理。
5. 整合 Inspector 的 CI smoke（stdio + HTTP）。
6. 之後再評估 Tasks extension、prompts、resources、IPC attach。

---

## 參考資料（一手）

**MCP 規格與官方文件**

- MCP 規格首頁（2026-07-28）：<https://modelcontextprotocol.io/specification/2026-07-28>
- 基本協定（JSON-RPC、`_meta`、錯誤碼）：<https://modelcontextprotocol.io/specification/2026-07-28/basic>
- 版本相容性：<https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning>
- Transports 總覽：<https://modelcontextprotocol.io/specification/2026-07-28/basic/transports>
- stdio transport：<https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio>
- Streamable HTTP transport：<https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http>
- 授權：<https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization>
- Tools：<https://modelcontextprotocol.io/specification/2026-07-28/server/tools>
- Resources：<https://modelcontextprotocol.io/specification/2026-07-28/server/resources>
- Prompts：<https://modelcontextprotocol.io/specification/2026-07-28/server/prompts>
- 取消：<https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation>
- 進度：<https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/progress>
- 變更記錄：<https://modelcontextprotocol.io/specification/2026-07-28/changelog>
- 安全最佳實務：<https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/security_best_practices>
- Tasks extension：<https://modelcontextprotocol.io/extensions/tasks/overview>
- MCP Inspector 文件：<https://modelcontextprotocol.io/docs/2026-07-28/tools/inspector>
- TypeScript schema（真相來源）：<https://github.com/modelcontextprotocol/specification/blob/main/schema/2026-07-28/schema.ts>
- JSON Schema：<https://github.com/modelcontextprotocol/specification/blob/main/schema/2026-07-28/schema.json>

**Rust SDK**

- crates.io `rmcp`：<https://crates.io/crates/rmcp>
- docs.rs `rmcp`：<https://docs.rs/rmcp/latest/rmcp/>
- GitHub `modelcontextprotocol/rust-sdk`：<https://github.com/modelcontextprotocol/rust-sdk>
- 3.x migration guide：<https://github.com/modelcontextprotocol/rust-sdk/discussions/969>
- Streamable HTTP server 設定：<https://docs.rs/rmcp/latest/rmcp/transport/streamable_http_server/tower/struct.StreamableHttpServerConfig.html>
- `RequestContext`（取消）：<https://docs.rs/rmcp/latest/rmcp/service/struct.RequestContext.html>
- `Peer`（`notify_progress` 等）：<https://docs.rs/rmcp/latest/rmcp/service/struct.Peer.html>
- conformance 測試：<https://github.com/modelcontextprotocol/rust-sdk/tree/main/conformance>
- 範例 `counter_streamhttp.rs`：<https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/counter_streamhttp.rs>
- 範例 `simple_auth_streamhttp.rs`：<https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/simple_auth_streamhttp.rs>
- 範例 `progress_demo.rs`：<https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/common/progress_demo.rs>
- 範例 `task_demo.rs`：<https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/common/task_demo.rs>
- 範例 `task_stdio.rs`：<https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/task_stdio.rs>

**Tauri**

- State Management：<https://v2.tauri.app/develop/state-management/>
- Calling Rust from the Frontend：<https://v2.tauri.app/develop/calling-rust/>
- `tauri::async_runtime`：<https://docs.rs/tauri/latest/tauri/async_runtime/>
- `RunEvent`：<https://docs.rs/tauri/latest/tauri/enum.RunEvent.html>
- `ExitRequestApi`：<https://docs.rs/tauri/latest/tauri/struct.ExitRequestApi.html>
- Tauri Security（信任邊界）：<https://v2.tauri.app/security/>

**其他**

- MCP Inspector repo：<https://github.com/modelcontextprotocol/inspector>
- Inspector CLI smoke 指南：<https://github.com/modelcontextprotocol/inspector/blob/main/docs/cli-smoke-testing.md>
- JSON-RPC 2.0：<https://www.jsonrpc.org/specification>
- RFC 6750（Bearer Token）：<https://datatracker.ietf.org/doc/html/rfc6750>
- RFC 6454（Origin）：<https://datatracker.ietf.org/doc/html/rfc6454>
- Microsoft `/SUBSYSTEM`：<https://learn.microsoft.com/en-us/cpp/build/reference/subsystem-specify-subsystem>
- tokio `TcpListener`：<https://docs.rs/tokio/latest/tokio/net/struct.TcpListener.html>
- tokio `duplex`：<https://docs.rs/tokio/latest/tokio/io/fn.duplex.html>
- tokio-util `CancellationToken`：<https://docs.rs/tokio-util/latest/tokio_util/sync/struct.CancellationToken.html>
