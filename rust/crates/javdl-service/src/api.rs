//! 本機服務 API：讓 GUI、CLI 與 MCP 共用同一個下載狀態來源。
//!
//! 設計（對照 OpenCode 的前後端分離）：
//! - 一個常駐服務擁有 `JobManager`、佇列與歷史。
//! - 前端（GUI、MCP、CLI）透過 HTTP 讀寫同一份狀態。
//! - 只綁 `127.0.0.1`，所有請求都要 `Authorization: Bearer <token>`。

use std::path::PathBuf;

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use javdl_hls::ResolutionPreference;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::download::DownloadRequest;
use crate::history::HistoryEntry;
use crate::jobs::{JobManager, JobSnapshot};

#[derive(Clone)]
struct ApiState {
    jobs: JobManager,
    token: String,
}

#[derive(Debug, Deserialize)]
pub struct EnqueueBody {
    pub url: String,
    pub name: Option<String>,
    pub workers: Option<usize>,
    pub quality: Option<String>,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

fn bad_request(message: String) -> (StatusCode, Json<ErrorBody>) {
    (StatusCode::BAD_REQUEST, Json(ErrorBody { error: message }))
}

fn not_found(message: String) -> (StatusCode, Json<ErrorBody>) {
    (StatusCode::NOT_FOUND, Json(ErrorBody { error: message }))
}

/// 建立 API 路由。
pub fn router(jobs: JobManager, token: impl Into<String>) -> Router {
    let state = ApiState {
        jobs,
        token: token.into(),
    };
    Router::new()
        .route("/health", get(health))
        .route("/jobs", get(list_jobs).post(enqueue))
        .route("/jobs/{id}", get(job_status))
        .route("/jobs/{id}/cancel", post(cancel_job))
        .route("/history", get(history))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer,
        ))
        .with_state(state)
}

/// 在 `127.0.0.1:port` 上執行 API（阻塞到下線）。
pub async fn serve(jobs: JobManager, token: String, port: u16) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, router(jobs, token)).await
}

// ── Handlers ───────────────────────────────────────────────────

async fn health() -> &'static str {
    "ok"
}

async fn list_jobs(State(state): State<ApiState>) -> Json<Vec<JobSnapshot>> {
    Json(state.jobs.list())
}

async fn job_status(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<JobSnapshot>, (StatusCode, Json<ErrorBody>)> {
    state
        .jobs
        .status(&id)
        .map(Json)
        .ok_or_else(|| not_found(format!("找不到工作: {id}")))
}

async fn enqueue(
    State(state): State<ApiState>,
    Json(body): Json<EnqueueBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ErrorBody>)> {
    let url = Url::parse(&body.url).map_err(|error| bad_request(format!("網址無效: {error}")))?;
    let request = DownloadRequest {
        url,
        output: PathBuf::new(),
        name: body.name,
        workers: body.workers.unwrap_or(4).clamp(1, 16),
        quality: ResolutionPreference::parse(body.quality.as_deref().unwrap_or("highest")),
    };
    let id = state.jobs.enqueue(request);
    Ok(Json(serde_json::json!({ "job_id": id })))
}

async fn cancel_job(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Json<serde_json::Value> {
    let cancelled = state.jobs.cancel(&id);
    Json(serde_json::json!({ "cancelled": cancelled }))
}

async fn history(State(state): State<ApiState>) -> Json<Vec<HistoryEntry>> {
    Json(state.jobs.history())
}

// ── 授權 ───────────────────────────────────────────────────────

async fn require_bearer(
    State(state): State<ApiState>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|provided| constant_time_eq(provided.as_bytes(), state.token.as_bytes()));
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

/// 32 bytes 的隨機十六進位 token。
pub fn random_token() -> Result<String, &'static str> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "無法產生隨機 token")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_hex_and_unique() {
        let first = random_token().unwrap();
        let second = random_token().unwrap();
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn constant_time_comparison() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
