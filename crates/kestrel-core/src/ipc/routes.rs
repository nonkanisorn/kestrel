use std::collections::HashMap;

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use crate::engine::DownloadRequest;
use crate::error::CoreError;
use crate::ipc::middleware::IpcState;
use crate::media::ytdlp::is_social_media_url;
use crate::security::ssrf::{SsrfPolicy, validate_url};

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct CreateDownloadPayload {
    pub url: String,
    pub filename: Option<String>,
    pub checksum: Option<String>,
    pub connections: Option<usize>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub is_hls: bool,
}

#[derive(Debug, Deserialize)]
pub struct RefreshUrlPayload {
    pub url: String,
}

#[derive(Debug, Deserialize)]
pub struct InspectMediaPayload {
    pub url: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

#[derive(Serialize)]
pub struct EnqueueResponse {
    pub accepted: bool,
    pub message: String,
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
}

pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

pub async fn list_downloads(State(state): State<IpcState>) -> Response {
    match state.engine.list_downloads().await {
        Ok(list) => (StatusCode::OK, Json(list)).into_response(),
        Err(err) => core_error_response(err),
    }
}

pub async fn create_download(
    State(state): State<IpcState>,
    Json(payload): Json<CreateDownloadPayload>,
) -> Response {
    // Enforce strict SSRF validation on all extension-submitted URLs before spawning.
    if let Err(err) = validate_url(&payload.url, SsrfPolicy::StrictPublicOnly) {
        return core_error_response(err);
    }

    let engine = state.engine.clone();
    tokio::spawn(async move {
        if payload.is_hls || payload.url.contains(".m3u8") {
            let _ = engine
                .download_hls(
                    payload.url,
                    payload.filename,
                    payload.headers,
                    payload.connections,
                    None,
                    SsrfPolicy::StrictPublicOnly,
                )
                .await;
        } else if is_social_media_url(&payload.url) {
            let _ = engine
                .download_media(&payload.url, payload.filename, payload.headers, false)
                .await;
        } else {
            let _ = engine
                .download(DownloadRequest {
                    url: payload.url,
                    filename_override: payload.filename,
                    headers: payload.headers,
                    expected_checksum: payload.checksum,
                    connections: payload.connections,
                    ssrf_policy: SsrfPolicy::StrictPublicOnly,
                })
                .await;
        }
    });

    (
        StatusCode::ACCEPTED,
        Json(EnqueueResponse {
            accepted: true,
            message: "download queued".to_string(),
        }),
    )
        .into_response()
}

pub async fn pause_download(State(state): State<IpcState>, Path(id): Path<String>) -> Response {
    match state.engine.pause(&id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => core_error_response(err),
    }
}

pub async fn resume_download(State(state): State<IpcState>, Path(id): Path<String>) -> Response {
    match state.engine.resume(&id).await {
        Ok(rec) => (StatusCode::OK, Json(rec)).into_response(),
        Err(err) => core_error_response(err),
    }
}

pub async fn refresh_download_url(
    State(state): State<IpcState>,
    Path(id): Path<String>,
    Json(payload): Json<RefreshUrlPayload>,
) -> Response {
    if let Err(err) = validate_url(&payload.url, SsrfPolicy::StrictPublicOnly) {
        return core_error_response(err);
    }
    match state.engine.refresh_url(&id, payload.url).await {
        Ok(rec) => (StatusCode::OK, Json(rec)).into_response(),
        Err(err) => core_error_response(err),
    }
}

pub async fn inspect_media(
    State(state): State<IpcState>,
    Json(payload): Json<InspectMediaPayload>,
) -> Response {
    if let Err(err) = validate_url(&payload.url, SsrfPolicy::StrictPublicOnly) {
        return core_error_response(err);
    }
    match state
        .engine
        .inspect_hls(&payload.url, &payload.headers, SsrfPolicy::StrictPublicOnly)
        .await
    {
        Ok(info) => (StatusCode::OK, Json(info)).into_response(),
        Err(err) => core_error_response(err),
    }
}

pub async fn events_ws(State(state): State<IpcState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| handle_ws(state, socket))
}

async fn handle_ws(state: IpcState, mut socket: WebSocket) {
    let mut rx = state.engine.subscribe_events();
    while let Ok(ev) = rx.recv().await {
        let Ok(json) = serde_json::to_string(&ev) else {
            continue;
        };
        if socket.send(Message::Text(json.into())).await.is_err() {
            break;
        }
    }
}

fn core_error_response(err: CoreError) -> Response {
    let status = match &err {
        CoreError::SsrfBlocked(_) => StatusCode::FORBIDDEN,
        CoreError::InvalidUrl(_) | CoreError::PathSanitization(_) => StatusCode::BAD_REQUEST,
        CoreError::NotFound(_) => StatusCode::NOT_FOUND,
        CoreError::Auth => StatusCode::UNAUTHORIZED,
        CoreError::UnsupportedDrm(_) => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(ErrorBody {
            error: err.to_string(),
        }),
    )
        .into_response()
}
