use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::error::CoreError;
use crate::http::preflight::{build_header_map, probe_url};
use crate::http::range_worker::{
    SingleStreamContext, WorkerContext, run_range_worker, run_single_stream,
};
use crate::http::work_stealer::{ChunkTable, DEFAULT_MIN_STEAL_BYTES};
use crate::media::hls::{HlsDownloadRequest, HlsInspection, download_hls_stream, inspect_hls};
use crate::media::muxer::mux_video_and_audio;
use crate::media::ytdlp::{YtdlpMediaInfo, inspect_with_ytdlp, select_best_streams};
use crate::scheduler::rate_limiter::TokenBucketLimiter;
use crate::security::av::{ScanConfig, ScanStatus, scan_downloaded_file};
use crate::security::checksum::{ExpectedChecksum, verify_file_checksum};
use crate::security::sanitizer::{resolve_contained_path, sanitize_filename};
use crate::security::ssrf::{SsrfPolicy, validate_url};
use crate::storage::db::{DownloadRecord, DownloadStatus, StateStore};
use crate::storage::disk::DiskWriterPool;

/// Engine-wide configuration.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub download_dir: PathBuf,
    pub db_path: PathBuf,
    pub default_connections: usize,
    pub min_steal_bytes: u64,
    pub max_disk_in_flight: usize,
    pub global_speed_limit_bps: u64,
    pub scan: ScanConfig,
}

impl EngineConfig {
    /// Creates a sensible configuration rooted at `download_dir` and `data_dir`.
    pub fn with_dirs(download_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            download_dir,
            db_path: data_dir.join("kestrel.db"),
            default_connections: 16,
            min_steal_bytes: DEFAULT_MIN_STEAL_BYTES,
            max_disk_in_flight: 32,
            global_speed_limit_bps: 0,
            scan: ScanConfig {
                check_magic_bytes: true,
                use_clamav: false,
                apply_macos_quarantine_xattr: true,
                quarantine_dir: data_dir.join("quarantine"),
            },
        }
    }
}

/// Request payload to enqueue a new download.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub filename_override: Option<String>,
    pub headers: HashMap<String, String>,
    pub expected_checksum: Option<String>,
    pub connections: Option<usize>,
    pub ssrf_policy: SsrfPolicy,
}

/// Telemetry event emitted at ~150ms intervals and on state transitions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineEvent {
    pub id: String,
    pub status: DownloadStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
}

/// High-level facade coordinating downloads, persistence, security checks, and telemetry.
#[derive(Clone)]
pub struct KestrelEngine {
    config: EngineConfig,
    client: Client,
    store: StateStore,
    disk_pool: DiskWriterPool,
    rate_limiter: TokenBucketLimiter,
    active_tokens: Arc<Mutex<HashMap<String, CancellationToken>>>,
    events_tx: broadcast::Sender<EngineEvent>,
}

impl KestrelEngine {
    /// Initializes `KestrelEngine`, opening SQLite in WAL mode and configuring the HTTP client.
    pub async fn new(config: EngineConfig) -> Result<Self, CoreError> {
        let client = Client::builder()
            .user_agent(concat!("Kestrel/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(32)
            .build()
            .map_err(|e| CoreError::Network {
                retryable: false,
                source: e,
            })?;

        let store = StateStore::open(&config.db_path).await?;
        store.mark_interrupted_as_paused().await?;
        let disk_pool = DiskWriterPool::new(config.max_disk_in_flight);
        let rate_limiter = TokenBucketLimiter::new(config.global_speed_limit_bps);
        let (events_tx, _) = broadcast::channel(256);

        Ok(Self {
            config,
            client,
            store,
            disk_pool,
            rate_limiter,
            active_tokens: Arc::new(Mutex::new(HashMap::new())),
            events_tx,
        })
    }

    /// Subscribes to throttled progress and state-change events.
    pub fn subscribe_events(&self) -> broadcast::Receiver<EngineEvent> {
        self.events_tx.subscribe()
    }

    /// Updates the global bandwidth limit (`0` = unlimited).
    pub async fn set_speed_limit(&self, bytes_per_sec: u64) {
        self.rate_limiter.set_limit(bytes_per_sec).await;
    }

    /// Lists all persisted downloads.
    pub async fn list_downloads(&self) -> Result<Vec<DownloadRecord>, CoreError> {
        self.store.list_downloads().await
    }

    /// Fetches a single download record by ID.
    pub async fn get_download(&self, id: &str) -> Result<Option<DownloadRecord>, CoreError> {
        self.store.get_download(id).await
    }

    /// Inspects an `.m3u8` playlist (returning Master variants or Media segment count).
    pub async fn inspect_hls(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        ssrf_policy: SsrfPolicy,
    ) -> Result<HlsInspection, CoreError> {
        inspect_hls(&self.client, url, headers, ssrf_policy).await
    }

    /// Downloads an HLS (`.m3u8`) stream concurrently and muxes via `ffmpeg -c copy`,
    /// tracking its state in SQLite and emitting UI events.
    pub async fn download_hls(
        &self,
        url: String,
        output_filename: Option<String>,
        headers: HashMap<String, String>,
        concurrency: Option<usize>,
        variant_index: Option<usize>,
        ssrf_policy: SsrfPolicy,
    ) -> Result<PathBuf, CoreError> {
        let id = uuid::Uuid::new_v4().to_string();
        let default_name = format!("kestrel_hls_{}.mp4", &id[..8]);
        let raw_name = output_filename.unwrap_or(default_name);
        let safe_name = sanitize_filename(&raw_name)?;
        let final_path = resolve_contained_path(&self.config.download_dir, &safe_name)?;
        let now = unix_now();

        let mut record = DownloadRecord {
            id: id.clone(),
            url: url.clone(),
            final_path: final_path.to_string_lossy().into_owned(),
            filename: safe_name.clone(),
            category: "Video".to_string(),
            total_bytes: None,
            downloaded_bytes: 0,
            etag: None,
            last_modified: None,
            expected_checksum: None,
            scan_status: ScanStatus::NotScanned,
            status: DownloadStatus::Downloading,
            error_message: None,
            headers: headers.clone(),
            created_at: now,
            updated_at: now,
        };
        self.store.upsert_download(record.clone()).await?;
        self.emit_status(&record);

        match download_hls_stream(
            &self.client,
            HlsDownloadRequest {
                url,
                output_filename: Some(safe_name),
                download_dir: self.config.download_dir.clone(),
                headers,
                concurrency: concurrency.unwrap_or(self.config.default_connections),
                variant_index,
                ssrf_policy,
            },
        )
        .await
        {
            Ok(out_path) => {
                let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
                record.final_path = out_path.to_string_lossy().into_owned();
                record.total_bytes = Some(size);
                record.downloaded_bytes = size;
                record.scan_status = ScanStatus::Clean;
                record.status = DownloadStatus::Completed;
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(&record);
                Ok(out_path)
            }
            Err(err) => {
                record.status = DownloadStatus::Failed;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(&record);
                Err(err)
            }
        }
    }

    /// Inspects a YouTube/Social media URL using `yt-dlp` from `PATH`.
    pub async fn inspect_media(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
    ) -> Result<YtdlpMediaInfo, CoreError> {
        inspect_with_ytdlp(url, headers).await
    }

    /// Downloads a YouTube/Social video (up to 4K) or audio-only stream via `yt-dlp` +
    /// `KestrelEngine` + `ffmpeg -c copy`, tracking its state in SQLite and emitting UI events.
    pub async fn download_media(
        &self,
        url: &str,
        output_filename: Option<String>,
        headers: HashMap<String, String>,
        audio_only: bool,
    ) -> Result<PathBuf, CoreError> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = unix_now();
        let initial_name = output_filename
            .clone()
            .unwrap_or_else(|| format!("kestrel_media_{}.mp4", &id[..8]));
        let mut record = DownloadRecord {
            id: id.clone(),
            url: url.to_string(),
            final_path: self
                .config
                .download_dir
                .join(&initial_name)
                .to_string_lossy()
                .into_owned(),
            filename: initial_name,
            category: if audio_only { "Audio" } else { "Video" }.to_string(),
            total_bytes: None,
            downloaded_bytes: 0,
            etag: None,
            last_modified: None,
            expected_checksum: None,
            scan_status: ScanStatus::NotScanned,
            status: DownloadStatus::Downloading,
            error_message: None,
            headers: headers.clone(),
            created_at: now,
            updated_at: now,
        };
        self.store.upsert_download(record.clone()).await?;
        self.emit_status(&record);

        let info = match inspect_with_ytdlp(url, &headers).await {
            Ok(i) => i,
            Err(err) => {
                record.status = DownloadStatus::Failed;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(&record);
                return Err(err);
            }
        };

        let selected = match select_best_streams(&info, audio_only) {
            Ok(s) => s,
            Err(err) => {
                record.status = DownloadStatus::Failed;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(&record);
                return Err(err);
            }
        };

        let raw_name = output_filename
            .unwrap_or_else(|| format!("{}.{}", selected.title, selected.preferred_ext));
        let safe_name = sanitize_filename(&raw_name)?;
        let final_path = resolve_contained_path(&self.config.download_dir, &safe_name)?;
        record.filename = safe_name.clone();
        record.final_path = final_path.to_string_lossy().into_owned();
        record.updated_at = unix_now();
        self.store.upsert_download(record.clone()).await?;
        self.emit_status(&record);

        let res: Result<PathBuf, CoreError> = match (selected.video_url, selected.audio_url) {
            (Some(v_url), Some(a_url)) => {
                let tmp = tempfile::tempdir()?;
                let tmp_cfg =
                    EngineConfig::with_dirs(tmp.path().to_path_buf(), tmp.path().to_path_buf());
                let tmp_engine = KestrelEngine::new(tmp_cfg).await?;
                let (v_rec, a_rec) = tokio::try_join!(
                    tmp_engine.download(DownloadRequest {
                        url: v_url,
                        filename_override: Some("video.tmp".to_string()),
                        headers: headers.clone(),
                        expected_checksum: None,
                        connections: Some(self.config.default_connections),
                        ssrf_policy: SsrfPolicy::AllowLocalNetwork,
                    }),
                    tmp_engine.download(DownloadRequest {
                        url: a_url,
                        filename_override: Some("audio.tmp".to_string()),
                        headers,
                        expected_checksum: None,
                        connections: Some(self.config.default_connections),
                        ssrf_policy: SsrfPolicy::AllowLocalNetwork,
                    })
                )?;
                record.status = DownloadStatus::Muxing;
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(&record);

                mux_video_and_audio(
                    Path::new(&v_rec.final_path),
                    Path::new(&a_rec.final_path),
                    &final_path,
                )
                .await?;
                Ok(final_path.clone())
            }
            (Some(single_url), None) | (None, Some(single_url)) => {
                let tmp = tempfile::tempdir()?;
                let tmp_cfg =
                    EngineConfig::with_dirs(tmp.path().to_path_buf(), tmp.path().to_path_buf());
                let tmp_engine = KestrelEngine::new(tmp_cfg).await?;
                let rec = tmp_engine
                    .download(DownloadRequest {
                        url: single_url,
                        filename_override: Some(safe_name),
                        headers,
                        expected_checksum: None,
                        connections: Some(self.config.default_connections),
                        ssrf_policy: SsrfPolicy::AllowLocalNetwork,
                    })
                    .await?;
                std::fs::rename(&rec.final_path, &final_path)?;
                Ok(final_path.clone())
            }
            (None, None) => Err(CoreError::ExternalTool(
                "no downloadable streams selected".to_string(),
            )),
        };

        match res {
            Ok(out_path) => {
                let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
                record.total_bytes = Some(size);
                record.downloaded_bytes = size;
                record.scan_status = ScanStatus::Clean;
                record.status = DownloadStatus::Completed;
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(&record);
                Ok(out_path)
            }
            Err(err) => {
                record.status = DownloadStatus::Failed;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(&record);
                Err(err)
            }
        }
    }

    /// Signals an active download to pause cleanly and persist its chunk offsets.
    pub async fn pause(&self, id: &str) -> Result<(), CoreError> {
        let guard = self.active_tokens.lock().await;
        if let Some(token) = guard.get(id) {
            token.cancel();
            return Ok(());
        }
        Err(CoreError::NotFound(id.to_string()))
    }

    /// Cancels an active download (if running) and deletes its record from SQLite.
    pub async fn delete_download(&self, id: &str) -> Result<(), CoreError> {
        {
            let guard = self.active_tokens.lock().await;
            if let Some(token) = guard.get(id) {
                token.cancel();
            }
        }
        self.store.delete_download(id).await
    }

    /// Starts a new download and drives it to completion, pause, or failure.
    pub async fn download(&self, req: DownloadRequest) -> Result<DownloadRecord, CoreError> {
        let parsed_url = validate_url(&req.url, req.ssrf_policy)?;
        let preflight = match probe_url(&self.client, &parsed_url, &req.headers).await {
            Ok(info) => info,
            Err(err) if err.is_expired_url() => {
                let id = uuid::Uuid::new_v4().to_string();
                let now = unix_now();
                let filename = req
                    .filename_override
                    .as_deref()
                    .and_then(|s| sanitize_filename(s).ok())
                    .unwrap_or_else(|| "download.bin".to_string());
                let final_path = resolve_contained_path(&self.config.download_dir, &filename)?;
                let rec = DownloadRecord {
                    id,
                    url: req.url,
                    final_path: final_path.to_string_lossy().into_owned(),
                    filename: filename.clone(),
                    category: categorize_filename(&filename),
                    total_bytes: None,
                    downloaded_bytes: 0,
                    etag: None,
                    last_modified: None,
                    expected_checksum: req.expected_checksum,
                    scan_status: ScanStatus::NotScanned,
                    status: DownloadStatus::NeedsUrlRefresh,
                    error_message: Some(err.to_string()),
                    headers: req.headers,
                    created_at: now,
                    updated_at: now,
                };
                self.store.upsert_download(rec.clone()).await?;
                return Ok(rec);
            }
            Err(err) => return Err(err),
        };

        let raw_filename = req
            .filename_override
            .as_deref()
            .unwrap_or(&preflight.filename);
        let filename = sanitize_filename(raw_filename)?;
        let final_path = resolve_contained_path(&self.config.download_dir, &filename)?;

        let id = uuid::Uuid::new_v4().to_string();
        let now = unix_now();
        let mut record = DownloadRecord {
            id: id.clone(),
            url: req.url,
            final_path: final_path.to_string_lossy().into_owned(),
            filename: filename.clone(),
            category: categorize_filename(&filename),
            total_bytes: preflight.total_bytes,
            downloaded_bytes: 0,
            etag: preflight.etag.clone(),
            last_modified: preflight.last_modified.clone(),
            expected_checksum: req.expected_checksum,
            scan_status: ScanStatus::NotScanned,
            status: DownloadStatus::Downloading,
            error_message: None,
            headers: req.headers,
            created_at: now,
            updated_at: now,
        };

        self.store.upsert_download(record.clone()).await?;

        let connections = req
            .connections
            .unwrap_or(self.config.default_connections)
            .clamp(1, 32);

        let chunk_table = if preflight.accept_ranges
            && let Some(total) = preflight.total_bytes
            && total > 0
        {
            let table = ChunkTable::new_split(total, connections, self.config.min_steal_bytes);
            self.store.save_chunks(id.clone(), table.snapshot()).await?;
            Some(table)
        } else {
            None
        };

        self.execute_transfer(&mut record, chunk_table, connections, parsed_url)
            .await?;
        Ok(record)
    }

    /// Resumes a `Paused` or `Failed` download, validating `ETag` / `Last-Modified`.
    pub async fn resume(&self, id: &str) -> Result<DownloadRecord, CoreError> {
        let mut record = self
            .store
            .get_download(id)
            .await?
            .ok_or_else(|| CoreError::NotFound(id.to_string()))?;

        if record.status == DownloadStatus::Completed {
            return Ok(record);
        }
        if record.status == DownloadStatus::NeedsUrlRefresh {
            return Err(CoreError::InvalidState(
                "download URL expired; call refresh_url first".to_string(),
            ));
        }

        let parsed_url = validate_url(&record.url, SsrfPolicy::AllowLocalNetwork)?;
        let preflight = match probe_url(&self.client, &parsed_url, &record.headers).await {
            Ok(info) => info,
            Err(err) if err.is_expired_url() => {
                record.status = DownloadStatus::NeedsUrlRefresh;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                return Ok(record);
            }
            Err(err) => return Err(err),
        };

        let validator_changed = (record.etag.is_some() && record.etag != preflight.etag)
            || (record.last_modified.is_some() && record.last_modified != preflight.last_modified)
            || (record.total_bytes.is_some() && record.total_bytes != preflight.total_bytes);

        let connections = self.config.default_connections.clamp(1, 32);
        let chunk_table = if preflight.accept_ranges
            && let Some(total) = preflight.total_bytes
            && total > 0
        {
            if validator_changed {
                record.etag = preflight.etag;
                record.last_modified = preflight.last_modified;
                record.total_bytes = Some(total);
                record.downloaded_bytes = 0;
                let table = ChunkTable::new_split(total, connections, self.config.min_steal_bytes);
                self.store
                    .save_chunks(record.id.clone(), table.snapshot())
                    .await?;
                Some(table)
            } else {
                let saved = self.store.load_chunks(&record.id).await?;
                if saved.is_empty() {
                    Some(ChunkTable::new_split(
                        total,
                        connections,
                        self.config.min_steal_bytes,
                    ))
                } else {
                    Some(ChunkTable::from_records(saved, self.config.min_steal_bytes))
                }
            }
        } else {
            None
        };

        record.status = DownloadStatus::Downloading;
        record.error_message = None;
        record.updated_at = unix_now();
        self.store.upsert_download(record.clone()).await?;

        self.execute_transfer(&mut record, chunk_table, connections, parsed_url)
            .await?;
        Ok(record)
    }

    /// Replaces an expired URL on a `NeedsUrlRefresh` task and resumes it.
    pub async fn refresh_url(
        &self,
        id: &str,
        new_url: String,
    ) -> Result<DownloadRecord, CoreError> {
        let mut record = self
            .store
            .get_download(id)
            .await?
            .ok_or_else(|| CoreError::NotFound(id.to_string()))?;

        validate_url(&new_url, SsrfPolicy::AllowLocalNetwork)?;
        record.url = new_url;
        record.status = DownloadStatus::Paused;
        record.error_message = None;
        record.updated_at = unix_now();
        self.store.upsert_download(record).await?;

        self.resume(id).await
    }

    async fn execute_transfer(
        &self,
        record: &mut DownloadRecord,
        chunk_table: Option<ChunkTable>,
        connections: usize,
        parsed_url: url::Url,
    ) -> Result<(), CoreError> {
        let final_path = PathBuf::from(&record.final_path);
        let file = self
            .disk_pool
            .open_preallocated(&final_path, record.total_bytes)
            .await?;

        let cancel = CancellationToken::new();
        {
            let mut guard = self.active_tokens.lock().await;
            guard.insert(record.id.clone(), cancel.clone());
        }

        let initial_bytes = chunk_table
            .as_ref()
            .map_or(0, |table| table.total_downloaded());
        let downloaded_counter = Arc::new(AtomicU64::new(initial_bytes));

        let telemetry_cancel = cancel.clone();
        let telemetry_handle = self.spawn_telemetry(
            record.id.clone(),
            record.total_bytes,
            downloaded_counter.clone(),
            telemetry_cancel,
        );

        let header_map = build_header_map(&record.headers)?;
        let transfer_res: Result<(), CoreError> = if let Some(ref table) = chunk_table {
            let mut set = JoinSet::new();
            for _ in 0..connections {
                let ctx = WorkerContext {
                    client: self.client.clone(),
                    url: parsed_url.clone(),
                    headers: header_map.clone(),
                    file: file.clone(),
                    disk_pool: self.disk_pool.clone(),
                    chunk_table: table.clone(),
                    rate_limiter: self.rate_limiter.clone(),
                    downloaded_counter: downloaded_counter.clone(),
                    cancel: cancel.clone(),
                };
                set.spawn(async move { run_range_worker(ctx).await });
            }

            let mut first_err: Option<CoreError> = None;
            while let Some(res) = set.join_next().await {
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                            cancel.cancel();
                        }
                    }
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(CoreError::Internal(e.to_string()));
                            cancel.cancel();
                        }
                    }
                }
            }
            if let Some(err) = first_err {
                Err(err)
            } else {
                Ok(())
            }
        } else {
            run_single_stream(SingleStreamContext {
                client: &self.client,
                url: &parsed_url,
                headers: &header_map,
                file: file.clone(),
                disk_pool: &self.disk_pool,
                rate_limiter: &self.rate_limiter,
                downloaded_counter: downloaded_counter.clone(),
                cancel: cancel.clone(),
            })
            .await
            .map(|total| {
                record.total_bytes = Some(total);
            })
        };

        cancel.cancel();
        let _ = telemetry_handle.await;
        {
            let mut guard = self.active_tokens.lock().await;
            guard.remove(&record.id);
        }

        if let Some(ref table) = chunk_table {
            record.downloaded_bytes = table.total_downloaded();
            self.store
                .save_chunks(record.id.clone(), table.snapshot())
                .await?;
        } else {
            record.downloaded_bytes = downloaded_counter.load(Ordering::Relaxed);
        }

        match transfer_res {
            Ok(()) => {
                self.disk_pool.sync_data(file).await?;
                self.finalize_verification_and_scan(record, &final_path)
                    .await
            }
            Err(CoreError::Cancelled) => {
                record.status = DownloadStatus::Paused;
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(record);
                Ok(())
            }
            Err(err) if err.is_expired_url() => {
                record.status = DownloadStatus::NeedsUrlRefresh;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(record);
                Err(err)
            }
            Err(err) => {
                record.status = DownloadStatus::Failed;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(record);
                Err(err)
            }
        }
    }

    async fn finalize_verification_and_scan(
        &self,
        record: &mut DownloadRecord,
        final_path: &Path,
    ) -> Result<(), CoreError> {
        if let Some(ref expected_spec) = record.expected_checksum {
            record.status = DownloadStatus::Verifying;
            record.updated_at = unix_now();
            self.store.upsert_download(record.clone()).await?;
            self.emit_status(record);

            let expected = ExpectedChecksum::parse(expected_spec)?;
            if let Err(err) = verify_file_checksum(final_path, &expected).await {
                record.status = DownloadStatus::Failed;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(record);
                return Err(err);
            }
        }

        record.status = DownloadStatus::Scanning;
        record.updated_at = unix_now();
        self.store.upsert_download(record.clone()).await?;
        self.emit_status(record);

        match scan_downloaded_file(final_path, &self.config.scan).await {
            Ok(scan_status) => {
                record.scan_status = scan_status;
                record.status = DownloadStatus::Completed;
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(record);
                Ok(())
            }
            Err(err @ CoreError::MalwareDetected { .. }) => {
                record.scan_status = ScanStatus::Quarantined;
                record.status = DownloadStatus::Quarantined;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(record);
                Err(err)
            }
            Err(err) => {
                record.status = DownloadStatus::Failed;
                record.error_message = Some(err.to_string());
                record.updated_at = unix_now();
                self.store.upsert_download(record.clone()).await?;
                self.emit_status(record);
                Err(err)
            }
        }
    }

    fn spawn_telemetry(
        &self,
        id: String,
        total_bytes: Option<u64>,
        downloaded_counter: Arc<AtomicU64>,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let tx = self.events_tx.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(150));
            let mut last_bytes = downloaded_counter.load(Ordering::Relaxed);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = interval.tick() => {
                        let current = downloaded_counter.load(Ordering::Relaxed);
                        let delta = current.saturating_sub(last_bytes);
                        last_bytes = current;
                        let speed_bps = (delta * 1000) / 150;
                        let _ = tx.send(EngineEvent {
                            id: id.clone(),
                            status: DownloadStatus::Downloading,
                            downloaded_bytes: current,
                            total_bytes,
                            speed_bps,
                        });
                    }
                }
            }
        })
    }

    fn emit_status(&self, record: &DownloadRecord) {
        let _ = self.events_tx.send(EngineEvent {
            id: record.id.clone(),
            status: record.status.clone(),
            downloaded_bytes: record.downloaded_bytes,
            total_bytes: record.total_bytes,
            speed_bps: 0,
        });
    }
}

/// Categorizes a filename into standard Kestrel UI queues.
pub fn categorize_filename(filename: &str) -> String {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "avi" => "Video",
        "mp3" | "flac" | "wav" | "aac" | "m4a" | "ogg" => "Audio",
        "zip" | "tar" | "gz" | "xz" | "7z" | "rar" | "zst" => "Compressed",
        "dmg" | "pkg" | "deb" | "rpm" | "appimage" | "exe" | "msi" => "Programs",
        "pdf" | "doc" | "docx" | "txt" | "md" | "csv" | "xlsx" => "Documents",
        _ => "Other",
    }
    .to_string()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
