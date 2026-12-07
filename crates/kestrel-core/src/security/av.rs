use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::CoreError;

/// Outcome of post-download malware and magic-byte security checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScanStatus {
    NotScanned,
    Clean,
    Quarantined,
    Skipped,
}

impl ScanStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotScanned => "NotScanned",
            Self::Clean => "Clean",
            Self::Quarantined => "Quarantined",
            Self::Skipped => "Skipped",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "Clean" => Self::Clean,
            "Quarantined" => Self::Quarantined,
            "Skipped" => Self::Skipped,
            _ => Self::NotScanned,
        }
    }
}

/// Configuration for post-download security scanning.
#[derive(Debug, Clone)]
pub struct ScanConfig {
    /// Reject executables disguised under non-executable document/media extensions.
    pub check_magic_bytes: bool,
    /// Run `clamdscan` or `clamscan` if found in `PATH`.
    pub use_clamav: bool,
    /// Tag completed files with `com.apple.quarantine` on macOS.
    pub apply_macos_quarantine_xattr: bool,
    /// Isolated directory where flagged files are moved with `0000` permissions.
    pub quarantine_dir: PathBuf,
}

/// Runs magic-byte disguise checks and optional ClamAV scanning on `file_path`.
///
/// If a threat is detected, the file is immediately moved into `config.quarantine_dir`
/// with `0000` Unix permissions and `CoreError::MalwareDetected` is returned.
pub async fn scan_downloaded_file(
    file_path: &Path,
    config: &ScanConfig,
) -> Result<ScanStatus, CoreError> {
    if config.check_magic_bytes {
        let path_clone = file_path.to_path_buf();
        let mismatch =
            tokio::task::spawn_blocking(move || detect_disguised_executable(&path_clone))
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))??;

        if let Some(kind) = mismatch {
            quarantine_file(file_path, &config.quarantine_dir).await?;
            return Err(CoreError::MalwareDetected {
                threat_name: format!("DisguisedExecutable.{kind}"),
                scanner: "kestrel-magic-byte".to_string(),
            });
        }
    }

    let status = if config.use_clamav {
        match run_clamav(file_path).await? {
            Some(threat) => {
                quarantine_file(file_path, &config.quarantine_dir).await?;
                return Err(CoreError::MalwareDetected {
                    threat_name: threat,
                    scanner: "clamav".to_string(),
                });
            }
            None => ScanStatus::Clean,
        }
    } else if config.check_magic_bytes {
        ScanStatus::Clean
    } else {
        ScanStatus::Skipped
    };

    #[cfg(target_os = "macos")]
    if config.apply_macos_quarantine_xattr {
        let path_clone = file_path.to_path_buf();
        tokio::task::spawn_blocking(move || apply_macos_quarantine(&path_clone))
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))??;
    }

    Ok(status)
}

/// Detects native executable headers (ELF, Mach-O, PE/MZ) disguised under passive
/// extensions such as `.pdf`, `.jpg`, `.png`, `.mp3`, `.mp4`, `.txt`, or `.zip`.
pub fn detect_disguised_executable(path: &Path) -> Result<Option<&'static str>, CoreError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let passive_ext = matches!(
        ext.as_str(),
        "pdf"
            | "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "mp3"
            | "mp4"
            | "mkv"
            | "txt"
            | "csv"
            | "json"
    );
    if !passive_ext {
        return Ok(None);
    }

    let mut file = File::open(path)?;
    let mut magic = [0u8; 4];
    let n = file.read(&mut magic)?;
    if n < 2 {
        return Ok(None);
    }

    if n >= 4 && magic == [0x7F, b'E', b'L', b'F'] {
        return Ok(Some("ELF"));
    }
    if n >= 4
        && matches!(
            magic,
            [0xFE, 0xED, 0xFA, 0xCE]
                | [0xFE, 0xED, 0xFA, 0xCF]
                | [0xCE, 0xFA, 0xED, 0xFE]
                | [0xCF, 0xFA, 0xED, 0xFE]
                | [0xCA, 0xFE, 0xBA, 0xBE]
        )
    {
        return Ok(Some("MachO"));
    }
    if magic[0] == b'M' && magic[1] == b'Z' {
        return Ok(Some("PE"));
    }

    Ok(None)
}

/// Invokes `clamdscan` or `clamscan` from `PATH` if available.
/// Returns `Ok(Some(threat_name))` when infected, `Ok(None)` when clean or not installed.
async fn run_clamav(file_path: &Path) -> Result<Option<String>, CoreError> {
    for bin in ["clamdscan", "clamscan"] {
        let output = Command::new(bin)
            .arg("--no-summary")
            .arg("--infected")
            .arg(file_path)
            .output()
            .await;

        match output {
            Ok(out) => {
                // Exit code 0 = clean, 1 = infected, 2 = error
                return match out.status.code() {
                    Some(0) => Ok(None),
                    Some(1) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let threat = stdout
                            .lines()
                            .next()
                            .and_then(|l| l.rsplit_once(": "))
                            .map(|(_, t)| t.trim_end_matches(" FOUND").trim().to_string())
                            .unwrap_or_else(|| "UnknownThreat".to_string());
                        Ok(Some(threat))
                    }
                    code => Err(CoreError::ExternalTool(format!(
                        "{bin} failed with exit code {code:?}: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ))),
                };
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(CoreError::Io(err)),
        }
    }

    Ok(None)
}

/// Moves a flagged file into `quarantine_dir` and strips all permissions (`0000` on Unix).
async fn quarantine_file(file_path: &Path, quarantine_dir: &Path) -> Result<(), CoreError> {
    let src = file_path.to_path_buf();
    let dir = quarantine_dir.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
        std::fs::create_dir_all(&dir)?;
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("quarantined.bin");
        let dest = dir.join(format!("{}.{name}.quarantine", uuid::Uuid::new_v4()));
        if std::fs::rename(&src, &dest).is_err() {
            std::fs::copy(&src, &dest)?;
            std::fs::remove_file(&src)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o000))?;
        }
        Ok(())
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))?
}

#[cfg(target_os = "macos")]
fn apply_macos_quarantine(path: &Path) -> Result<(), CoreError> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let attr_val = format!("0081;{timestamp:08x};Kestrel;");
    xattr::set(path, "com.apple.quarantine", attr_val.as_bytes())?;
    Ok(())
}

/// Lists quarantined file names inside `quarantine_dir`.
pub async fn list_quarantined_files(quarantine_dir: &Path) -> Result<Vec<String>, CoreError> {
    let dir = quarantine_dir.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<Vec<String>, CoreError> {
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut items = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str() {
                items.push(name.to_string());
            }
        }
        items.sort();
        Ok(items)
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))?
}

/// Permanently deletes a single quarantined file after validating it remains inside `quarantine_dir`.
pub async fn delete_quarantined_file(
    quarantine_dir: &Path,
    filename: &str,
) -> Result<(), CoreError> {
    let safe = crate::security::sanitizer::resolve_contained_path(quarantine_dir, filename)?;
    tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
        if safe.exists() {
            std::fs::remove_file(&safe)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))?
}
