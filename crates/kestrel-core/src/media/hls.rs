use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit};
use m3u8_rs::{KeyMethod, MasterPlaylist, MediaPlaylist, Playlist};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;

use crate::error::CoreError;
use crate::http::preflight::build_header_map;
use crate::media::muxer::concat_segments_with_ffmpeg;
use crate::security::sanitizer::{resolve_contained_path, sanitize_filename};
use crate::security::ssrf::{SsrfPolicy, validate_url};

type Aes128CbcDec = cbc::Decryptor<Aes128>;

/// Variant stream parsed from an HLS Master Playlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlsVariant {
    pub uri: String,
    pub bandwidth: u64,
    pub resolution: Option<String>,
    pub codecs: Option<String>,
}

/// Result of inspecting an `.m3u8` URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HlsInspection {
    Master { variants: Vec<HlsVariant> },
    Media { segment_count: usize },
}

/// Request to download and mux an HLS (`.m3u8`) stream concurrently.
#[derive(Debug, Clone)]
pub struct HlsDownloadRequest {
    pub url: String,
    pub output_filename: Option<String>,
    pub download_dir: PathBuf,
    pub headers: HashMap<String, String>,
    pub concurrency: usize,
    pub variant_index: Option<usize>,
    pub ssrf_policy: SsrfPolicy,
}

#[derive(Debug, Clone)]
struct SegmentTask {
    index: usize,
    url: Url,
    key: Option<SegmentKey>,
}

#[derive(Debug, Clone)]
struct SegmentKey {
    key_bytes: [u8; 16],
    iv: [u8; 16],
}

/// Fetches and parses an `.m3u8` playlist to expose variants or segment count.
pub async fn inspect_hls(
    client: &Client,
    raw_url: &str,
    headers: &HashMap<String, String>,
    ssrf_policy: SsrfPolicy,
) -> Result<HlsInspection, CoreError> {
    let url = validate_url(raw_url, ssrf_policy)?;
    let header_map = build_header_map(headers)?;
    let body = fetch_bytes(client, &url, &header_map).await?;

    match parse_playlist(&body)? {
        Playlist::MasterPlaylist(master) => Ok(HlsInspection::Master {
            variants: extract_variants(&master, &url),
        }),
        Playlist::MediaPlaylist(media) => Ok(HlsInspection::Media {
            segment_count: media.segments.len(),
        }),
    }
}

/// Downloads all `.ts`/`.m4s` segments of an HLS playlist concurrently (with optional
/// safe-Rust `AES-128` decryption) and muxes them cleanly via `ffmpeg -c copy`.
pub async fn download_hls_stream(
    client: &Client,
    req: HlsDownloadRequest,
) -> Result<PathBuf, CoreError> {
    let base_url = validate_url(&req.url, req.ssrf_policy)?;
    let header_map = build_header_map(&req.headers)?;
    let body = fetch_bytes(client, &base_url, &header_map).await?;

    let (media_url, media_playlist) = match parse_playlist(&body)? {
        Playlist::MasterPlaylist(master) => {
            let variants = extract_variants(&master, &base_url);
            let chosen = req
                .variant_index
                .and_then(|idx| variants.get(idx))
                .or_else(|| variants.iter().max_by_key(|v| v.bandwidth))
                .ok_or_else(|| {
                    CoreError::InvalidUrl("master playlist contains no variants".to_string())
                })?;

            let media_url = validate_url(&chosen.uri, req.ssrf_policy)?;
            let media_bytes = fetch_bytes(client, &media_url, &header_map).await?;
            match parse_playlist(&media_bytes)? {
                Playlist::MediaPlaylist(pl) => (media_url, pl),
                Playlist::MasterPlaylist(_) => {
                    return Err(CoreError::InvalidUrl(
                        "nested master playlists are not supported".to_string(),
                    ));
                }
            }
        }
        Playlist::MediaPlaylist(pl) => (base_url.clone(), pl),
    };

    let tasks = build_segment_tasks(
        client,
        &media_url,
        &media_playlist,
        &header_map,
        req.ssrf_policy,
    )
    .await?;

    if tasks.is_empty() {
        return Err(CoreError::InvalidUrl(
            "media playlist contains no segments".to_string(),
        ));
    }

    let raw_name = req.output_filename.as_deref().unwrap_or("stream.mp4");
    let safe_name = sanitize_filename(raw_name)?;
    let final_path = resolve_contained_path(&req.download_dir, &safe_name)?;

    let temp_dir = tempfile::tempdir()?;
    let sem = Arc::new(Semaphore::new(req.concurrency.clamp(1, 32)));
    let mut set = JoinSet::new();

    for task in tasks {
        let client = client.clone();
        let header_map = header_map.clone();
        let sem = sem.clone();
        let seg_path = temp_dir.path().join(format!("seg_{:06}.ts", task.index));

        set.spawn(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let mut bytes = fetch_bytes(&client, &task.url, &header_map).await?;
            if let Some(key) = task.key {
                bytes = decrypt_aes128_cbc(&bytes, &key.key_bytes, &key.iv)?;
            }
            tokio::task::spawn_blocking(move || std::fs::write(&seg_path, &bytes))
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))??;
            Ok::<usize, CoreError>(task.index)
        });
    }

    let mut seg_indices = Vec::new();
    while let Some(res) = set.join_next().await {
        let idx = res.map_err(|e| CoreError::Internal(e.to_string()))??;
        seg_indices.push(idx);
    }
    seg_indices.sort_unstable();

    let ordered_paths: Vec<PathBuf> = seg_indices
        .into_iter()
        .map(|idx| temp_dir.path().join(format!("seg_{idx:06}.ts")))
        .collect();

    concat_segments_with_ffmpeg(temp_dir.path(), &ordered_paths, &final_path).await?;
    Ok(final_path)
}

/// Concatenates decrypted segments directly into `dest` when `ffmpeg` is not required
/// (useful for raw transport stream assembly or testing).
pub fn concat_segments_raw(segments: &[PathBuf], dest: &Path) -> Result<(), CoreError> {
    use std::io::Write;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = std::fs::File::create(dest)?;
    for seg in segments {
        let data = std::fs::read(seg)?;
        out.write_all(&data)?;
    }
    out.sync_data()?;
    Ok(())
}

fn parse_playlist(bytes: &[u8]) -> Result<Playlist, CoreError> {
    m3u8_rs::parse_playlist_res(bytes)
        .map_err(|e| CoreError::InvalidUrl(format!("failed to parse .m3u8 playlist: {e:?}")))
}

fn extract_variants(master: &MasterPlaylist, base_url: &Url) -> Vec<HlsVariant> {
    master
        .variants
        .iter()
        .filter_map(|v| {
            let resolved = base_url.join(&v.uri).ok()?;
            Some(HlsVariant {
                uri: resolved.into(),
                bandwidth: v.bandwidth,
                resolution: v.resolution.map(|r| format!("{}x{}", r.width, r.height)),
                codecs: v.codecs.clone(),
            })
        })
        .collect()
}

async fn build_segment_tasks(
    client: &Client,
    media_url: &Url,
    playlist: &MediaPlaylist,
    header_map: &reqwest::header::HeaderMap,
    ssrf_policy: SsrfPolicy,
) -> Result<Vec<SegmentTask>, CoreError> {
    let mut key_cache: HashMap<String, [u8; 16]> = HashMap::new();
    let mut active_key: Option<(Option<String>, Option<String>)> = None;
    let mut tasks = Vec::with_capacity(playlist.segments.len());

    for (idx, seg) in playlist.segments.iter().enumerate() {
        if let Some(key) = &seg.key {
            match &key.method {
                KeyMethod::None => {
                    active_key = None;
                }
                KeyMethod::AES128 => {
                    let uri = key.uri.clone().ok_or_else(|| {
                        CoreError::InvalidUrl("AES-128 #EXT-X-KEY missing URI".to_string())
                    })?;
                    active_key = Some((Some(uri), key.iv.clone()));
                }
                KeyMethod::SampleAES => {
                    return Err(CoreError::UnsupportedDrm(
                        "SAMPLE-AES DRM-encrypted HLS streams are not supported".to_string(),
                    ));
                }
                KeyMethod::Other(method) => {
                    return Err(CoreError::UnsupportedDrm(format!(
                        "unsupported HLS encryption method '{method}'"
                    )));
                }
            }
        }

        let resolved_key = if let Some((Some(key_uri), iv_hex)) = &active_key {
            let full_key_url = media_url
                .join(key_uri)
                .map_err(|e| CoreError::InvalidUrl(e.to_string()))?;
            let validated = validate_url(full_key_url.as_str(), ssrf_policy)?;
            let key_bytes = if let Some(cached) = key_cache.get(validated.as_str()) {
                *cached
            } else {
                let raw = fetch_bytes(client, &validated, header_map).await?;
                let arr: [u8; 16] = raw.as_slice().try_into().map_err(|_| {
                    CoreError::InvalidUrl(format!(
                        "AES-128 key must be 16 bytes, got {}",
                        raw.len()
                    ))
                })?;
                key_cache.insert(validated.to_string(), arr);
                arr
            };

            let seq = playlist.media_sequence + idx as u64;
            let iv = parse_iv(iv_hex.as_deref(), seq)?;
            Some(SegmentKey { key_bytes, iv })
        } else {
            None
        };

        let seg_url = media_url
            .join(&seg.uri)
            .map_err(|e| CoreError::InvalidUrl(e.to_string()))?;
        let validated_seg = validate_url(seg_url.as_str(), ssrf_policy)?;

        tasks.push(SegmentTask {
            index: idx,
            url: validated_seg,
            key: resolved_key,
        });
    }

    Ok(tasks)
}

fn parse_iv(iv_hex: Option<&str>, media_seq: u64) -> Result<[u8; 16], CoreError> {
    if let Some(raw) = iv_hex {
        let stripped = raw
            .trim()
            .strip_prefix("0x")
            .or_else(|| raw.trim().strip_prefix("0X"))
            .unwrap_or(raw.trim());
        let decoded = hex::decode(stripped)
            .map_err(|e| CoreError::InvalidUrl(format!("invalid HLS IV hex '{raw}': {e}")))?;
        let arr: [u8; 16] = decoded
            .as_slice()
            .try_into()
            .map_err(|_| CoreError::InvalidUrl("HLS IV must be 16 bytes".to_string()))?;
        Ok(arr)
    } else {
        let mut iv = [0u8; 16];
        iv[8..16].copy_from_slice(&media_seq.to_be_bytes());
        Ok(iv)
    }
}

/// Decrypts an AES-128-CBC PKCS#7 padded HLS segment in pure safe Rust.
pub fn decrypt_aes128_cbc(
    ciphertext: &[u8],
    key: &[u8; 16],
    iv: &[u8; 16],
) -> Result<Vec<u8>, CoreError> {
    let mut buf = ciphertext.to_vec();
    let dec = Aes128CbcDec::new(key.into(), iv.into());
    let plain = dec
        .decrypt_padded::<Pkcs7>(&mut buf)
        .map_err(|e| CoreError::InvalidUrl(format!("AES-128 segment decryption failed: {e}")))?;
    Ok(plain.to_vec())
}

async fn fetch_bytes(
    client: &Client,
    url: &Url,
    headers: &reqwest::header::HeaderMap,
) -> Result<Vec<u8>, CoreError> {
    let resp = client
        .get(url.clone())
        .headers(headers.clone())
        .send()
        .await
        .map_err(|e| CoreError::Network {
            retryable: e.is_timeout() || e.is_connect(),
            source: e,
        })?;

    if !resp.status().is_success() {
        return Err(CoreError::HttpStatus {
            status: resp.status().as_u16(),
            retry_after: None,
        });
    }

    let bytes = resp.bytes().await.map_err(|e| CoreError::Network {
        retryable: e.is_timeout() || e.is_body(),
        source: e,
    })?;
    Ok(bytes.to_vec())
}
