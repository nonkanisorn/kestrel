use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use kestrel_core::security::av::{delete_quarantined_file, list_quarantined_files};
use kestrel_core::security::token::{load_or_create_token, regenerate_token};
use kestrel_core::{
    DEFAULT_IPC_PORT, DownloadRecord, DownloadRequest, EngineConfig, KestrelEngine, SsrfPolicy,
    is_social_media_url, start_ipc_server,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, State};
use tokio::sync::Mutex;

/// Shared Tauri application state wrapping `KestrelEngine` and security settings.
pub struct AppState {
    pub engine: KestrelEngine,
    pub token_path: PathBuf,
    pub quarantine_dir: PathBuf,
    pub settings: Arc<Mutex<UiSettings>>,
}

/// User-configurable security & download preferences exposed to the GUI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSettings {
    pub speed_limit_bps: u64,
    pub default_connections: usize,
    pub use_clamav: bool,
    pub opt_in_hash_lookup: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            speed_limit_bps: 0,
            default_connections: 16,
            use_clamav: false,
            opt_in_hash_lookup: false,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct EnqueueArgs {
    pub url: String,
    pub filename: Option<String>,
    pub checksum: Option<String>,
    pub connections: Option<usize>,
    pub headers: Option<HashMap<String, String>>,
    pub is_hls: Option<bool>,
}

#[tauri::command]
async fn list_downloads(state: State<'_, AppState>) -> Result<Vec<DownloadRecord>, String> {
    state
        .engine
        .list_downloads()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn enqueue_download(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    args: EnqueueArgs,
) -> Result<String, String> {
    let engine = state.engine.clone();
    let headers = args.headers.unwrap_or_default();
    let is_hls = args.is_hls.unwrap_or(false) || args.url.contains(".m3u8");
    let is_social = is_social_media_url(&args.url);

    tauri::async_runtime::spawn(async move {
        let res = if is_hls {
            engine
                .download_hls(
                    args.url,
                    args.filename,
                    headers,
                    args.connections,
                    None,
                    SsrfPolicy::AllowLocalNetwork,
                )
                .await
                .map(|_| ())
        } else if is_social {
            engine
                .download_media(&args.url, args.filename, headers, false)
                .await
                .map(|_| ())
        } else {
            engine
                .download(DownloadRequest {
                    url: args.url,
                    filename_override: args.filename,
                    headers,
                    expected_checksum: args.checksum,
                    connections: args.connections,
                    ssrf_policy: SsrfPolicy::AllowLocalNetwork,
                })
                .await
                .map(|_| ())
        };
        if let Err(err) = res {
            tracing::warn!("background download failed: {err}");
            let _ = app.emit("kestrel://error", err.to_string());
        }
        let _ = app.emit("kestrel://refresh", ());
    });

    Ok("queued".to_string())
}

#[tauri::command]
async fn pause_download(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: String,
) -> Result<(), String> {
    let _ = state.engine.pause(&id).await;
    let _ = app.emit("kestrel://refresh", ());
    Ok(())
}

#[tauri::command]
async fn resume_download(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: String,
) -> Result<(), String> {
    let engine = state.engine.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(err) = engine.resume(&id).await {
            tracing::warn!("resume download failed: {err}");
            let _ = app.emit("kestrel://error", err.to_string());
        }
        let _ = app.emit("kestrel://refresh", ());
    });
    Ok(())
}

#[tauri::command]
async fn delete_download(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: String,
) -> Result<(), String> {
    state
        .engine
        .delete_download(&id)
        .await
        .map_err(|e| e.to_string())?;
    let _ = app.emit("kestrel://refresh", ());
    Ok(())
}

#[tauri::command]
async fn refresh_download_url(
    state: State<'_, AppState>,
    id: String,
    new_url: String,
) -> Result<DownloadRecord, String> {
    state
        .engine
        .refresh_url(&id, new_url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_speed_limit(state: State<'_, AppState>, bytes_per_sec: u64) -> Result<(), String> {
    state.engine.set_speed_limit(bytes_per_sec).await;
    let mut settings = state.settings.lock().await;
    settings.speed_limit_bps = bytes_per_sec;
    Ok(())
}

#[tauri::command]
async fn get_ipc_token(state: State<'_, AppState>) -> Result<String, String> {
    load_or_create_token(&state.token_path)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn regenerate_ipc_token(state: State<'_, AppState>) -> Result<String, String> {
    regenerate_token(&state.token_path)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_quarantine_files(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    list_quarantined_files(&state.quarantine_dir)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_quarantine_file(
    state: State<'_, AppState>,
    filename: String,
) -> Result<(), String> {
    delete_quarantined_file(&state.quarantine_dir, &filename)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_settings(state: State<'_, AppState>) -> Result<UiSettings, String> {
    Ok(state.settings.lock().await.clone())
}

#[tauri::command]
async fn update_settings(
    state: State<'_, AppState>,
    next: UiSettings,
) -> Result<UiSettings, String> {
    state.engine.set_speed_limit(next.speed_limit_bps).await;
    let mut guard = state.settings.lock().await;
    *guard = next.clone();
    Ok(next)
}

/// Initializes and runs the Tauri v2 desktop application.
pub fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    tauri::Builder::default()
        .setup(|app| {
            let download_dir = app
                .path()
                .download_dir()
                .context("failed to resolve OS downloads directory")?;
            let data_dir = app
                .path()
                .app_data_dir()
                .context("failed to resolve app data directory")?;

            let cfg = EngineConfig::with_dirs(download_dir, data_dir.clone());
            let quarantine_dir = cfg.scan.quarantine_dir.clone();
            let token_path = data_dir.join("ipc.token");

            let engine = tauri::async_runtime::block_on(KestrelEngine::new(cfg))
                .context("failed to initialize KestrelEngine")?;
            let _ = tauri::async_runtime::block_on(load_or_create_token(&token_path));

            let ipc_engine = engine.clone();
            let ipc_token_path = token_path.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(err) =
                    start_ipc_server(ipc_engine, ipc_token_path, DEFAULT_IPC_PORT).await
                {
                    tracing::warn!(
                        "Local IPC bridge failed to bind on 127.0.0.1:{DEFAULT_IPC_PORT}: {err}"
                    );
                }
            });

            let mut rx = engine.subscribe_events();
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                while let Ok(ev) = rx.recv().await {
                    let _ = app_handle.emit("kestrel://event", &ev);
                }
            });

            app.manage(AppState {
                engine,
                token_path,
                quarantine_dir,
                settings: Arc::new(Mutex::new(UiSettings::default())),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_downloads,
            enqueue_download,
            pause_download,
            resume_download,
            delete_download,
            refresh_download_url,
            set_speed_limit,
            get_ipc_token,
            regenerate_ipc_token,
            list_quarantine_files,
            delete_quarantine_file,
            get_settings,
            update_settings,
        ])
        .run(tauri::generate_context!())
        .context("error running Kestrel desktop application")
}
