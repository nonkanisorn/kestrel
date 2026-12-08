use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::error::CoreError;
use crate::media::ytdlp::resolve_binary;

/// Concatenates ordered `.ts` segments into `final_path` via `ffmpeg -c copy` using a
/// staging file followed by an atomic rename.
pub async fn concat_segments_with_ffmpeg(
    work_dir: &Path,
    segments: &[PathBuf],
    final_path: &Path,
) -> Result<(), CoreError> {
    if segments.is_empty() {
        return Err(CoreError::ExternalTool(
            "no segments provided for muxing".to_string(),
        ));
    }

    let list_path = work_dir.join("concat_list.txt");
    let mut list_content = String::new();
    for seg in segments {
        let escaped = seg.to_string_lossy().replace('\'', "'\\''");
        let _ = writeln!(list_content, "file '{escaped}'");
    }
    tokio::task::spawn_blocking({
        let p = list_path.clone();
        move || std::fs::write(&p, list_content)
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))??;

    let staging_path = staging_path_for(final_path);
    let output = Command::new(resolve_binary("ffmpeg"))
        .arg("-y")
        .arg("-f")
        .arg("concat")
        .arg("-safe")
        .arg("0")
        .arg("-i")
        .arg(&list_path)
        .arg("-c")
        .arg("copy")
        .arg(&staging_path)
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CoreError::ExternalTool(
                    "ffmpeg not found in PATH; install it (e.g. `brew install ffmpeg`)".to_string(),
                )
            } else {
                CoreError::Io(e)
            }
        })?;

    if !output.status.success() {
        let _ = std::fs::remove_file(&staging_path);
        return Err(CoreError::ExternalTool(format!(
            "ffmpeg concat failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    atomic_rename(&staging_path, final_path).await
}

/// Muxes separate video and audio files losslessly (`-c copy`) into `final_path`.
pub async fn mux_video_and_audio(
    video_path: &Path,
    audio_path: &Path,
    final_path: &Path,
) -> Result<(), CoreError> {
    let staging_path = staging_path_for(final_path);
    let output = Command::new(resolve_binary("ffmpeg"))
        .arg("-y")
        .arg("-i")
        .arg(video_path)
        .arg("-i")
        .arg(audio_path)
        .arg("-c")
        .arg("copy")
        .arg(&staging_path)
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CoreError::ExternalTool(
                    "ffmpeg not found in PATH; install it (e.g. `brew install ffmpeg`)".to_string(),
                )
            } else {
                CoreError::Io(e)
            }
        })?;

    if !output.status.success() {
        let _ = std::fs::remove_file(&staging_path);
        return Err(CoreError::ExternalTool(format!(
            "ffmpeg mux failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    atomic_rename(&staging_path, final_path).await
}

fn staging_path_for(final_path: &Path) -> PathBuf {
    let parent = final_path.parent().unwrap_or_else(|| Path::new("."));
    let name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.mp4");
    parent.join(format!(".part.{}.{name}", uuid::Uuid::new_v4()))
}

async fn atomic_rename(from: &Path, to: &Path) -> Result<(), CoreError> {
    let src = from.to_path_buf();
    let dst = to.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&src, &dst)?;
        Ok(())
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))?
}
