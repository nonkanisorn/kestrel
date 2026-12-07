use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use kestrel_core::security::av::detect_disguised_executable;
use kestrel_core::security::checksum::compute_sha256;
use kestrel_core::security::sanitizer::{resolve_contained_path, sanitize_filename};
use kestrel_core::security::ssrf::{SsrfPolicy, validate_url};
use kestrel_core::{
    CoreError, DownloadRequest, DownloadStatus, EngineConfig, KestrelEngine, ScanStatus,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[derive(Clone)]
struct MockServerState {
    payload: Arc<Vec<u8>>,
    etag: String,
    allow_ranges: bool,
    fail_429_once: Arc<AtomicUsize>,
    expired_403: bool,
}

async fn spawn_mock_server(state: MockServerState) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route("/file.bin", get(handle_get).head(handle_head))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, handle)
}

async fn handle_head(State(state): State<MockServerState>) -> Response {
    if state.expired_403 {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&state.payload.len().to_string()).unwrap(),
    );
    headers.insert(header::ETAG, HeaderValue::from_str(&state.etag).unwrap());
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"../../evil/../archive.bin\""),
    );
    if state.allow_ranges {
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }
    (StatusCode::OK, headers).into_response()
}

async fn handle_get(State(state): State<MockServerState>, req_headers: HeaderMap) -> Response {
    if state.expired_403 {
        return StatusCode::FORBIDDEN.into_response();
    }

    if state.fail_429_once.load(Ordering::SeqCst) > 0
        && state
            .fail_429_once
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                if v > 0 { Some(v - 1) } else { None }
            })
            .is_ok()
    {
        let mut h = HeaderMap::new();
        h.insert(header::RETRY_AFTER, HeaderValue::from_static("0"));
        return (StatusCode::TOO_MANY_REQUESTS, h).into_response();
    }

    if state.allow_ranges
        && let Some(range_val) = req_headers.get(header::RANGE).and_then(|v| v.to_str().ok())
        && let Some(spec) = range_val.strip_prefix("bytes=")
        && let Some((start_s, end_s)) = spec.split_once('-')
    {
        let start: usize = start_s.parse().unwrap_or(0);
        let end: usize = end_s
            .parse()
            .unwrap_or(state.payload.len().saturating_sub(1))
            .min(state.payload.len().saturating_sub(1));

        if start <= end && start < state.payload.len() {
            let slice = state.payload[start..=end].to_vec();
            let mut h = HeaderMap::new();
            h.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{}", state.payload.len()))
                    .unwrap(),
            );
            h.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&slice.len().to_string()).unwrap(),
            );
            h.insert(header::ETAG, HeaderValue::from_str(&state.etag).unwrap());
            return (StatusCode::PARTIAL_CONTENT, h, Body::from(slice)).into_response();
        }
    }

    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&state.payload.len().to_string()).unwrap(),
    );
    (
        StatusCode::OK,
        h,
        Body::from(state.payload.as_ref().clone()),
    )
        .into_response()
}

fn deterministic_payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

#[tokio::test]
async fn multi_chunk_work_stealing_and_checksum_verify() {
    let payload = deterministic_payload(4 * 1024 * 1024); // 4 MiB
    let expected_sha = hex::encode(Sha256::digest(&payload));

    let (addr, server) = spawn_mock_server(MockServerState {
        payload: Arc::new(payload.clone()),
        etag: "\"v1\"".to_string(),
        allow_ranges: true,
        fail_429_once: Arc::new(AtomicUsize::new(1)),
        expired_403: false,
    })
    .await;

    let tmp = TempDir::new().unwrap();
    let mut cfg = EngineConfig::with_dirs(tmp.path().join("dl"), tmp.path().join("data"));
    cfg.min_steal_bytes = 256 * 1024;
    let engine = KestrelEngine::new(cfg).await.unwrap();

    let rec = engine
        .download(DownloadRequest {
            url: format!("http://{addr}/file.bin"),
            filename_override: None,
            headers: HashMap::new(),
            expected_checksum: Some(format!("sha256:{expected_sha}")),
            connections: Some(8),
            ssrf_policy: SsrfPolicy::AllowLocalNetwork,
        })
        .await
        .unwrap();

    assert_eq!(rec.status, DownloadStatus::Completed);
    assert_eq!(rec.scan_status, ScanStatus::Clean);
    // Path traversal stripped from Content-Disposition "../../evil/../archive.bin"
    assert_eq!(rec.filename, "archive.bin");
    assert_eq!(rec.downloaded_bytes, payload.len() as u64);

    let on_disk = std::fs::read(&rec.final_path).unwrap();
    assert_eq!(on_disk, payload);
    assert_eq!(
        compute_sha256(std::path::Path::new(&rec.final_path))
            .await
            .unwrap(),
        expected_sha
    );

    server.abort();
}

#[tokio::test]
async fn single_stream_fallback_when_ranges_unsupported() {
    let payload = deterministic_payload(512 * 1024);
    let (addr, server) = spawn_mock_server(MockServerState {
        payload: Arc::new(payload.clone()),
        etag: "\"v1\"".to_string(),
        allow_ranges: false,
        fail_429_once: Arc::new(AtomicUsize::new(0)),
        expired_403: false,
    })
    .await;

    let tmp = TempDir::new().unwrap();
    let cfg = EngineConfig::with_dirs(tmp.path().join("dl"), tmp.path().join("data"));
    let engine = KestrelEngine::new(cfg).await.unwrap();

    let rec = engine
        .download(DownloadRequest {
            url: format!("http://{addr}/file.bin"),
            filename_override: Some("fallback.bin".to_string()),
            headers: HashMap::new(),
            expected_checksum: None,
            connections: Some(16),
            ssrf_policy: SsrfPolicy::AllowLocalNetwork,
        })
        .await
        .unwrap();

    assert_eq!(rec.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&rec.final_path).unwrap(), payload);
    server.abort();
}

#[tokio::test]
async fn expired_url_transitions_to_needs_url_refresh_and_recovers() {
    let payload = deterministic_payload(128 * 1024);
    let (addr_expired, s1) = spawn_mock_server(MockServerState {
        payload: Arc::new(payload.clone()),
        etag: "\"v1\"".to_string(),
        allow_ranges: true,
        fail_429_once: Arc::new(AtomicUsize::new(0)),
        expired_403: true,
    })
    .await;

    let (addr_fresh, s2) = spawn_mock_server(MockServerState {
        payload: Arc::new(payload.clone()),
        etag: "\"v1\"".to_string(),
        allow_ranges: true,
        fail_429_once: Arc::new(AtomicUsize::new(0)),
        expired_403: false,
    })
    .await;

    let tmp = TempDir::new().unwrap();
    let cfg = EngineConfig::with_dirs(tmp.path().join("dl"), tmp.path().join("data"));
    let engine = KestrelEngine::new(cfg).await.unwrap();

    let rec = engine
        .download(DownloadRequest {
            url: format!("http://{addr_expired}/file.bin"),
            filename_override: Some("video.mp4".to_string()),
            headers: HashMap::new(),
            expected_checksum: None,
            connections: Some(4),
            ssrf_policy: SsrfPolicy::AllowLocalNetwork,
        })
        .await
        .unwrap();

    assert_eq!(rec.status, DownloadStatus::NeedsUrlRefresh);

    let recovered = engine
        .refresh_url(&rec.id, format!("http://{addr_fresh}/file.bin"))
        .await
        .unwrap();

    assert_eq!(recovered.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&recovered.final_path).unwrap(), payload);

    s1.abort();
    s2.abort();
}

#[tokio::test]
async fn disguised_executable_is_quarantined() {
    let mut fake_pdf = vec![0x7F, b'E', b'L', b'F']; // ELF magic bytes inside a .pdf
    fake_pdf.extend_from_slice(&[0u8; 4096]);

    let (addr, server) = spawn_mock_server(MockServerState {
        payload: Arc::new(fake_pdf),
        etag: "\"elf\"".to_string(),
        allow_ranges: true,
        fail_429_once: Arc::new(AtomicUsize::new(0)),
        expired_403: false,
    })
    .await;

    let tmp = TempDir::new().unwrap();
    let cfg = EngineConfig::with_dirs(tmp.path().join("dl"), tmp.path().join("data"));
    let engine = KestrelEngine::new(cfg).await.unwrap();

    let err = engine
        .download(DownloadRequest {
            url: format!("http://{addr}/file.bin"),
            filename_override: Some("invoice.pdf".to_string()),
            headers: HashMap::new(),
            expected_checksum: None,
            connections: Some(2),
            ssrf_policy: SsrfPolicy::AllowLocalNetwork,
        })
        .await
        .unwrap_err();

    assert!(matches!(err, CoreError::MalwareDetected { .. }));
    assert!(!tmp.path().join("dl/invoice.pdf").exists());
    server.abort();
}

#[test]
fn security_unit_checks_sanitizer_ssrf_and_magic_bytes() {
    assert_eq!(sanitize_filename("../../etc/passwd").unwrap(), "passwd");
    assert_eq!(sanitize_filename("CON.txt").unwrap(), "_CON.txt");
    assert!(sanitize_filename("...").is_err());

    let tmp = TempDir::new().unwrap();
    let contained = resolve_contained_path(tmp.path(), "../escape.bin").unwrap();
    assert!(contained.starts_with(tmp.path().canonicalize().unwrap()));

    // SSRF policy checks
    assert!(matches!(
        validate_url("http://127.0.0.1:8080/a", SsrfPolicy::StrictPublicOnly),
        Err(CoreError::SsrfBlocked(_))
    ));
    assert!(matches!(
        validate_url("http://192.168.1.50/nas.zip", SsrfPolicy::StrictPublicOnly),
        Err(CoreError::SsrfBlocked(_))
    ));
    assert!(validate_url("http://192.168.1.50/nas.zip", SsrfPolicy::AllowLocalNetwork).is_ok());

    // Direct magic-byte check
    let elf_pdf = tmp.path().join("trick.pdf");
    std::fs::write(&elf_pdf, b"\x7fELF\x02\x01").unwrap();
    assert_eq!(detect_disguised_executable(&elf_pdf).unwrap(), Some("ELF"));
}
