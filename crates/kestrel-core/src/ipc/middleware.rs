use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::engine::KestrelEngine;
use crate::security::token::{load_or_create_token, verify_bearer_token};

/// Shared state for the Local IPC Axum router.
#[derive(Clone)]
pub struct IpcState {
    pub engine: KestrelEngine,
    pub token_path: Arc<PathBuf>,
}

/// Validates that `Host` is strictly `127.0.0.1[:port]` or `localhost[:port]` to block DNS rebinding.
pub async fn validate_host_middleware(req: Request, next: Next) -> Response {
    if !is_valid_local_host(req.headers()) {
        return (StatusCode::FORBIDDEN, "invalid Host header").into_response();
    }
    next.run(req).await
}

/// Enforces `Origin` allowlisting (browser extensions or absent) and constant-time Bearer Token auth.
pub async fn auth_and_origin_middleware(
    State(state): State<IpcState>,
    req: Request,
    next: Next,
) -> Response {
    if !is_allowed_origin(req.headers()) {
        return (StatusCode::FORBIDDEN, "disallowed Origin header").into_response();
    }

    let Some(provided) = extract_bearer_token(req.headers()) else {
        return (StatusCode::UNAUTHORIZED, "missing Bearer token").into_response();
    };

    let Ok(expected) = load_or_create_token(&state.token_path).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "token store unavailable").into_response();
    };

    if !verify_bearer_token(provided, &expected) {
        return (StatusCode::UNAUTHORIZED, "invalid Bearer token").into_response();
    }

    next.run(req).await
}

fn is_valid_local_host(headers: &HeaderMap) -> bool {
    let Some(host_val) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let hostname = host_val.split(':').next().unwrap_or("");
    hostname.eq_ignore_ascii_case("127.0.0.1") || hostname.eq_ignore_ascii_case("localhost")
}

fn is_allowed_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true; // Non-browser clients (CLI / curl) omit Origin
    };
    origin.starts_with("chrome-extension://")
        || origin.starts_with("moz-extension://")
        || origin.starts_with("safari-web-extension://")
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())?;
    auth.strip_prefix("Bearer ").map(str::trim)
}
