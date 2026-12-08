#![forbid(unsafe_code)]

//! `kestrel-core`: Memory-safe, high-speed multi-connection download engine.

pub mod engine;
pub mod error;
pub mod http;
pub mod ipc;
pub mod media;
pub mod scheduler;
pub mod security;
pub mod storage;

pub use engine::{DownloadRequest, EngineConfig, EngineEvent, KestrelEngine, categorize_filename};
pub use error::CoreError;
pub use ipc::{DEFAULT_IPC_PORT, IpcHandle, start_ipc_server};
pub use media::hls::{HlsDownloadRequest, HlsInspection, HlsVariant};
pub use media::ytdlp::{SelectedStreams, YtdlpFormat, YtdlpMediaInfo, is_social_media_url};
pub use security::av::{ScanConfig, ScanStatus};
pub use security::ssrf::SsrfPolicy;
pub use storage::db::{ChunkRecord, DownloadRecord, DownloadStatus};
