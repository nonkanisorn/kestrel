use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use rand::Rng;
use subtle::ConstantTimeEq;

use crate::error::CoreError;

const TOKEN_LEN_BYTES: usize = 32; // 256-bit

/// Generates a fresh 256-bit cryptographically random hex Bearer Token.
pub fn generate_bearer_token() -> String {
    let mut bytes = [0u8; TOKEN_LEN_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Loads the persisted Bearer Token from `token_path`, or generates and persists a
/// new one with `0600` Unix permissions if it does not yet exist.
pub async fn load_or_create_token(token_path: &Path) -> Result<String, CoreError> {
    let path = token_path.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<String, CoreError> {
        if path.exists() {
            let content = std::fs::read_to_string(&path)?;
            let trimmed = content.trim().to_string();
            if trimmed.len() == TOKEN_LEN_BYTES * 2 {
                return Ok(trimmed);
            }
        }
        write_token_file(&path, &generate_bearer_token())
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))?
}

/// Regenerates the Bearer Token at `token_path` with `0600` Unix permissions.
pub async fn regenerate_token(token_path: &Path) -> Result<String, CoreError> {
    let path = token_path.to_path_buf();
    tokio::task::spawn_blocking(move || write_token_file(&path, &generate_bearer_token()))
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
}

/// Constant-time comparison of an incoming `Authorization` token against the stored secret.
pub fn verify_bearer_token(provided: &str, expected: &str) -> bool {
    let a = provided.as_bytes();
    let b = expected.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

fn write_token_file(path: &Path, token: &str) -> Result<String, CoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file: File = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(token.as_bytes())?;
        file.sync_data()?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }

    #[cfg(not(unix))]
    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        file.write_all(token.as_bytes())?;
    }

    Ok(token.to_string())
}
