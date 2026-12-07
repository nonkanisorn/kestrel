use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::CoreError;

/// Metadata extracted via `yt-dlp --dump-single-json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct YtdlpMediaInfo {
    pub title: String,
    #[serde(default)]
    pub formats: Vec<YtdlpFormat>,
}

/// Individual media stream format reported by `yt-dlp`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct YtdlpFormat {
    pub format_id: String,
    pub ext: String,
    pub url: Option<String>,
    pub resolution: Option<String>,
    pub height: Option<u32>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub filesize: Option<u64>,
    pub tbr: Option<f64>,
}

/// Selected stream pair (or single muxed/audio stream) ready for download + `ffmpeg` muxing.
#[derive(Debug, Clone)]
pub struct SelectedStreams {
    pub title: String,
    pub video_url: Option<String>,
    pub audio_url: Option<String>,
    pub preferred_ext: String,
}

/// Invokes user-installed `yt-dlp` from `PATH` to extract available formats without downloading.
pub async fn inspect_with_ytdlp(
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<YtdlpMediaInfo, CoreError> {
    let mut cmd = Command::new("yt-dlp");
    cmd.arg("--dump-single-json")
        .arg("--no-playlist")
        .arg("--no-warnings");

    for (k, v) in headers {
        cmd.arg("--add-header").arg(format!("{k}:{v}"));
    }
    cmd.arg(url);

    let output = cmd.output().await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            CoreError::ExternalTool(
                "yt-dlp not found in PATH; install it (e.g. `brew install yt-dlp`)".to_string(),
            )
        } else {
            CoreError::Io(e)
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.to_ascii_lowercase().contains("drm") {
            return Err(CoreError::UnsupportedDrm(stderr.trim().to_string()));
        }
        return Err(CoreError::ExternalTool(format!(
            "yt-dlp failed: {}",
            stderr.trim()
        )));
    }

    parse_ytdlp_json(&output.stdout)
}

/// Parses `yt-dlp --dump-single-json` output.
pub fn parse_ytdlp_json(json_bytes: &[u8]) -> Result<YtdlpMediaInfo, CoreError> {
    serde_json::from_slice::<YtdlpMediaInfo>(json_bytes)
        .map_err(|e| CoreError::ExternalTool(format!("failed to parse yt-dlp JSON: {e}")))
}

/// Selects the highest-quality video+audio pair (up to 4K `2160p`) or best audio-only stream.
pub fn select_best_streams(
    info: &YtdlpMediaInfo,
    audio_only: bool,
) -> Result<SelectedStreams, CoreError> {
    let best_audio = info
        .formats
        .iter()
        .filter(|f| {
            f.url.is_some()
                && f.acodec.as_deref().is_some_and(|a| a != "none")
                && f.vcodec.as_deref().is_none_or(|v| v == "none")
        })
        .max_by(|a, b| {
            a.tbr
                .unwrap_or(0.0)
                .partial_cmp(&b.tbr.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

    if audio_only {
        let audio = best_audio.ok_or_else(|| {
            CoreError::ExternalTool("no audio-only stream found in yt-dlp formats".to_string())
        })?;
        return Ok(SelectedStreams {
            title: info.title.clone(),
            video_url: None,
            audio_url: audio.url.clone(),
            preferred_ext: audio.ext.clone(),
        });
    }

    let best_video = info
        .formats
        .iter()
        .filter(|f| {
            f.url.is_some()
                && f.vcodec.as_deref().is_some_and(|v| v != "none")
                && f.height.unwrap_or(0) <= 2160
        })
        .max_by(|a, b| {
            a.height
                .unwrap_or(0)
                .cmp(&b.height.unwrap_or(0))
                .then_with(|| {
                    a.tbr
                        .unwrap_or(0.0)
                        .partial_cmp(&b.tbr.unwrap_or(0.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });

    if let Some(video) = best_video {
        let video_has_audio = video.acodec.as_deref().is_some_and(|a| a != "none");
        let audio_url = if video_has_audio {
            None
        } else {
            best_audio.and_then(|a| a.url.clone())
        };
        return Ok(SelectedStreams {
            title: info.title.clone(),
            video_url: video.url.clone(),
            audio_url,
            preferred_ext: "mp4".to_string(),
        });
    }

    Err(CoreError::ExternalTool(
        "no downloadable video stream found in yt-dlp formats".to_string(),
    ))
}
