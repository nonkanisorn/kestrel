use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use aes::Aes128;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeEncrypt, KeyIvInit};
use kestrel_core::media::hls::{decrypt_aes128_cbc, download_hls_stream, inspect_hls};
use kestrel_core::media::ytdlp::{parse_ytdlp_json, select_best_streams};
use kestrel_core::{CoreError, HlsDownloadRequest, HlsInspection, SsrfPolicy};
use reqwest::Client;
use tempfile::TempDir;
use tokio::net::TcpListener;

type Aes128CbcEnc = cbc::Encryptor<Aes128>;

#[derive(Clone)]
struct HlsMockState {
    key: [u8; 16],
    iv: [u8; 16],
    encrypted_seg: Arc<Vec<u8>>,
    expected_referer: String,
    expected_cookie: String,
}

async fn spawn_hls_server(state: HlsMockState) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route("/master.m3u8", get(serve_master))
        .route("/media.m3u8", get(serve_media))
        .route("/drm.m3u8", get(serve_drm))
        .route("/key.bin", get(serve_key))
        .route("/seg0.ts", get(serve_seg))
        .route("/seg1.ts", get(serve_seg))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, handle)
}

fn check_forwarded_headers(state: &HlsMockState, headers: &HeaderMap) -> bool {
    let ref_ok = headers
        .get("referer")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == state.expected_referer);
    let cookie_ok = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == state.expected_cookie);
    ref_ok && cookie_ok
}

async fn serve_master(State(state): State<HlsMockState>, headers: HeaderMap) -> Response {
    if !check_forwarded_headers(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let body = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
/low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080
/media.m3u8
";
    (StatusCode::OK, body).into_response()
}

async fn serve_media(State(state): State<HlsMockState>, headers: HeaderMap) -> Response {
    if !check_forwarded_headers(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let iv_hex = hex::encode(state.iv);
    let body = format!(
        "\
#EXTM3U
#EXT-X-VERSION:3
#EXT-X-TARGETDURATION:2
#EXT-X-MEDIA-SEQUENCE:0
#EXT-X-KEY:METHOD=AES-128,URI=\"/key.bin\",IV=0x{iv_hex}
#EXTINF:1.0,
/seg0.ts
#EXTINF:1.0,
/seg1.ts
#EXT-X-ENDLIST
"
    );
    (StatusCode::OK, body).into_response()
}

async fn serve_drm() -> Response {
    let body = "\
#EXTM3U
#EXT-X-TARGETDURATION:2
#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://fairplay-key\"
#EXTINF:1.0,
/seg0.ts
#EXT-X-ENDLIST
";
    (StatusCode::OK, body).into_response()
}

async fn serve_key(State(state): State<HlsMockState>, headers: HeaderMap) -> Response {
    if !check_forwarded_headers(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    (StatusCode::OK, state.key.to_vec()).into_response()
}

async fn serve_seg(State(state): State<HlsMockState>, headers: HeaderMap) -> Response {
    if !check_forwarded_headers(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    (StatusCode::OK, state.encrypted_seg.as_ref().clone()).into_response()
}

fn encrypt_aes128_cbc(plaintext: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    let enc = Aes128CbcEnc::new(key.into(), iv.into());
    enc.encrypt_padded::<Pkcs7>(&mut buf, plaintext.len())
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn hls_master_inspection_and_drm_rejection() {
    let key = [0x11u8; 16];
    let iv = [0x22u8; 16];
    let encrypted = encrypt_aes128_cbc(b"hello-hls-segment", &key, &iv);

    let (addr, server) = spawn_hls_server(HlsMockState {
        key,
        iv,
        encrypted_seg: Arc::new(encrypted),
        expected_referer: "https://example.com/watch".to_string(),
        expected_cookie: "session=abc123".to_string(),
    })
    .await;

    let mut headers = HashMap::new();
    headers.insert(
        "Referer".to_string(),
        "https://example.com/watch".to_string(),
    );
    headers.insert("Cookie".to_string(), "session=abc123".to_string());

    let client = Client::new();
    let inspection = inspect_hls(
        &client,
        &format!("http://{addr}/master.m3u8"),
        &headers,
        SsrfPolicy::AllowLocalNetwork,
    )
    .await
    .unwrap();

    match inspection {
        HlsInspection::Master { variants } => {
            assert_eq!(variants.len(), 2);
            assert_eq!(variants[1].resolution.as_deref(), Some("1920x1080"));
        }
        _ => panic!("expected Master playlist"),
    }

    // Verify SAMPLE-AES DRM playlist is explicitly rejected.
    let tmp = TempDir::new().unwrap();
    let err = download_hls_stream(
        &client,
        HlsDownloadRequest {
            url: format!("http://{addr}/drm.m3u8"),
            output_filename: Some("drm.mp4".to_string()),
            download_dir: tmp.path().to_path_buf(),
            headers,
            concurrency: 4,
            variant_index: None,
            ssrf_policy: SsrfPolicy::AllowLocalNetwork,
        },
    )
    .await
    .unwrap_err();

    assert!(matches!(err, CoreError::UnsupportedDrm(_)));
    server.abort();
}

#[tokio::test]
async fn hls_aes128_end_to_end_with_ffmpeg_mux() {
    // Only run full ffmpeg mux test if ffmpeg is installed on the host.
    let ts_tmp = TempDir::new().unwrap();
    let sample_ts = ts_tmp.path().join("sample.ts");
    let gen_ts = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:d=0.5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "mpegts",
        ])
        .arg(&sample_ts)
        .output();

    let Ok(out) = gen_ts else {
        return; // ffmpeg not installed in PATH
    };
    if !out.status.success() {
        return;
    }

    let plain_ts = std::fs::read(&sample_ts).unwrap();
    let key = [0x42u8; 16];
    let iv = [0x99u8; 16];
    let encrypted = encrypt_aes128_cbc(&plain_ts, &key, &iv);
    assert_eq!(decrypt_aes128_cbc(&encrypted, &key, &iv).unwrap(), plain_ts);

    let (addr, server) = spawn_hls_server(HlsMockState {
        key,
        iv,
        encrypted_seg: Arc::new(encrypted),
        expected_referer: "https://player.example/".to_string(),
        expected_cookie: "token=xyz".to_string(),
    })
    .await;

    let mut headers = HashMap::new();
    headers.insert("Referer".to_string(), "https://player.example/".to_string());
    headers.insert("Cookie".to_string(), "token=xyz".to_string());

    let dl_dir = TempDir::new().unwrap();
    let client = Client::new();
    let final_mp4 = download_hls_stream(
        &client,
        HlsDownloadRequest {
            url: format!("http://{addr}/master.m3u8"),
            output_filename: Some("video_1080p.mp4".to_string()),
            download_dir: dl_dir.path().to_path_buf(),
            headers,
            concurrency: 8,
            variant_index: None,
            ssrf_policy: SsrfPolicy::AllowLocalNetwork,
        },
    )
    .await
    .unwrap();

    assert!(final_mp4.exists());
    assert!(std::fs::metadata(&final_mp4).unwrap().len() > 0);
    server.abort();
}

#[test]
fn ytdlp_json_parser_selects_4k_and_audio_only() {
    let json = br#"{
        "title": "Kestrel 4K Demo",
        "formats": [
            {"format_id": "137", "ext": "mp4", "url": "https://cdn.example/1080.mp4", "resolution": "1920x1080", "height": 1080, "vcodec": "avc1", "acodec": "none", "tbr": 4000.0},
            {"format_id": "313", "ext": "webm", "url": "https://cdn.example/4k.webm", "resolution": "3840x2160", "height": 2160, "vcodec": "vp9", "acodec": "none", "tbr": 18000.0},
            {"format_id": "251", "ext": "webm", "url": "https://cdn.example/audio.webm", "resolution": "audio only", "height": null, "vcodec": "none", "acodec": "opus", "tbr": 160.0}
        ]
    }"#;

    let info = parse_ytdlp_json(json).unwrap();
    let best = select_best_streams(&info, false).unwrap();
    assert_eq!(
        best.video_url.as_deref(),
        Some("https://cdn.example/4k.webm")
    );
    assert_eq!(
        best.audio_url.as_deref(),
        Some("https://cdn.example/audio.webm")
    );

    let audio = select_best_streams(&info, true).unwrap();
    assert!(audio.video_url.is_none());
    assert_eq!(
        audio.audio_url.as_deref(),
        Some("https://cdn.example/audio.webm")
    );
}
