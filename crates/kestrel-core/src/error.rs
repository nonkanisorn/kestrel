use std::time::Duration;
use thiserror::Error;

/// Structured error type for `kestrel-core`.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Transient or permanent HTTP transport error.
    #[error("network error: {source}")]
    Network {
        #[source]
        source: reqwest::Error,
        retryable: bool,
    },

    /// Stream stalled with no bytes received within the read timeout window.
    #[error("stream stalled after read timeout")]
    StreamStalled,

    /// Unexpected HTTP status code returned by the origin server.
    #[error("unexpected HTTP status {status}")]
    HttpStatus {
        status: u16,
        retry_after: Option<Duration>,
    },

    /// Filesystem or disk I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// SQLite state persistence error.
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    /// Invalid or unsupported URL.
    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    /// Filename or destination path failed sanitization or escaped base directory.
    #[error("path sanitization failed: {0}")]
    PathSanitization(String),

    /// Target URL resolved to a blocked loopback, private, or link-local address.
    #[error("SSRF protection blocked target: {0}")]
    SsrfBlocked(String),

    /// Post-download cryptographic checksum did not match the expected digest.
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },

    /// Malware or disguised executable detected during post-download scan.
    #[error("malware detected by {scanner}: {threat_name}")]
    MalwareDetected {
        threat_name: String,
        scanner: String,
    },

    /// DRM-protected stream explicitly rejected per legal & policy guardrails.
    #[error("unsupported DRM-protected stream: {0}")]
    UnsupportedDrm(String),

    /// External tool (`yt-dlp`, `ffmpeg`, `clamscan`) error.
    #[error("external tool error: {0}")]
    ExternalTool(String),

    /// Local IPC authentication or origin validation failure.
    #[error("unauthorized local IPC request")]
    Auth,

    /// Requested download task was not found.
    #[error("download task not found: {0}")]
    NotFound(String),

    /// Invalid state transition for a download task.
    #[error("invalid state transition: {0}")]
    InvalidState(String),

    /// Operation was cancelled via `CancellationToken`.
    #[error("operation cancelled")]
    Cancelled,

    /// Internal synchronization or blocking task join error.
    #[error("internal task join error: {0}")]
    Internal(String),
}

impl CoreError {
    /// Returns `true` if the error is transient and safe to retry with backoff.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Network { retryable, .. } => *retryable,
            Self::StreamStalled => true,
            Self::HttpStatus { status, .. } => {
                *status == 408 || *status == 429 || (500..=599).contains(status)
            }
            _ => false,
        }
    }

    /// Returns `true` if the HTTP status indicates an expired or forbidden URL that
    /// can be recovered via `NeedsUrlRefresh`.
    pub fn is_expired_url(&self) -> bool {
        matches!(self, Self::HttpStatus { status, .. } if *status == 403 || *status == 410)
    }
}
