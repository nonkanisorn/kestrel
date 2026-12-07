use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use md5::Md5;
use sha2::{Digest, Sha256};

use crate::error::CoreError;

/// Supported integrity digest formats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedChecksum {
    Sha256(String),
    Md5(String),
}

impl ExpectedChecksum {
    /// Parses `"sha256:<hex>"`, `"md5:<hex>"`, or raw 64/32-char hex strings.
    pub fn parse(spec: &str) -> Result<Self, CoreError> {
        let trimmed = spec.trim();
        if let Some(hex) = trimmed.strip_prefix("sha256:") {
            return Ok(Self::Sha256(hex.to_ascii_lowercase()));
        }
        if let Some(hex) = trimmed.strip_prefix("md5:") {
            return Ok(Self::Md5(hex.to_ascii_lowercase()));
        }
        match trimmed.len() {
            64 => Ok(Self::Sha256(trimmed.to_ascii_lowercase())),
            32 => Ok(Self::Md5(trimmed.to_ascii_lowercase())),
            _ => Err(CoreError::InvalidUrl(format!(
                "unrecognized checksum format: {spec}"
            ))),
        }
    }
}

/// Computes the SHA-256 hex digest of `path` using bounded streaming reads on a blocking thread.
pub async fn compute_sha256(path: &Path) -> Result<String, CoreError> {
    let path_buf = path.to_path_buf();
    tokio::task::spawn_blocking(move || stream_sha256(&path_buf))
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
}

/// Verifies `path` against `expected` without loading the file into RAM.
pub async fn verify_file_checksum(
    path: &Path,
    expected: &ExpectedChecksum,
) -> Result<String, CoreError> {
    let path_buf = path.to_path_buf();
    let expected = expected.clone();
    tokio::task::spawn_blocking(move || match &expected {
        ExpectedChecksum::Sha256(exp) => {
            let actual = stream_sha256(&path_buf)?;
            if &actual != exp {
                return Err(CoreError::ChecksumMismatch {
                    expected: exp.clone(),
                    actual,
                });
            }
            Ok(actual)
        }
        ExpectedChecksum::Md5(exp) => {
            let actual = stream_md5(&path_buf)?;
            if &actual != exp {
                return Err(CoreError::ChecksumMismatch {
                    expected: exp.clone(),
                    actual,
                });
            }
            Ok(actual)
        }
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))?
}

fn stream_sha256(path: &Path) -> Result<String, CoreError> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn stream_md5(path: &Path) -> Result<String, CoreError> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hasher = Md5::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
