use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::engine::KestrelEngine;
use crate::error::CoreError;
use crate::ipc::middleware::{IpcState, auth_and_origin_middleware, validate_host_middleware};
use crate::ipc::routes;

/// Default local IPC port bound strictly to `127.0.0.1`.
pub const DEFAULT_IPC_PORT: u16 = 17890;

/// Running handle to the authenticated Local IPC server.
pub struct IpcHandle {
    pub addr: SocketAddr,
    cancel: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}

impl IpcHandle {
    /// Gracefully shuts down the Local IPC server.
    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.join.await;
    }
}

/// Builds the Axum router with `Host`, `Origin`, and constant-time `Bearer` token guards.
pub fn build_ipc_router(state: IpcState) -> Router {
    let protected = Router::new()
        .route(
            "/v1/downloads",
            get(routes::list_downloads).post(routes::create_download),
        )
        .route("/v1/downloads/{id}/pause", post(routes::pause_download))
        .route("/v1/downloads/{id}/resume", post(routes::resume_download))
        .route(
            "/v1/downloads/{id}/refresh-url",
            post(routes::refresh_download_url),
        )
        .route("/v1/media/inspect", post(routes::inspect_media))
        .route("/v1/events", get(routes::events_ws))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_and_origin_middleware,
        ));

    Router::new()
        .route("/v1/health", get(routes::health))
        .merge(protected)
        .layer(middleware::from_fn(validate_host_middleware))
        .with_state(state)
}

/// Binds and starts the Local IPC server strictly on `127.0.0.1:<port>`.
pub async fn start_ipc_server(
    engine: KestrelEngine,
    token_path: PathBuf,
    port: u16,
) -> Result<IpcHandle, CoreError> {
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;

    let state = IpcState {
        engine,
        token_path: Arc::new(token_path),
    };
    let app = build_ipc_router(state);
    let cancel = CancellationToken::new();
    let shutdown_cancel = cancel.clone();

    let join = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown_cancel.cancelled().await;
            })
            .await;
    });

    Ok(IpcHandle {
        addr: local_addr,
        cancel,
        join,
    })
}
