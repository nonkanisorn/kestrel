use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::Semaphore;

use crate::error::CoreError;

/// Bounded blocking I/O pool for sparse pre-allocation and lock-free `pwrite` (`write_all_at`).
#[derive(Debug, Clone)]
pub struct DiskWriterPool {
    permits: Arc<Semaphore>,
}

impl DiskWriterPool {
    /// Creates a writer pool allowing at most `max_in_flight` concurrent blocking disk ops.
    pub fn new(max_in_flight: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_in_flight.max(1))),
        }
    }

    /// Opens or creates `path` and optionally pre-allocates `total_bytes` via `File::set_len`.
    pub async fn open_preallocated(
        &self,
        path: &Path,
        total_bytes: Option<u64>,
    ) -> Result<Arc<File>, CoreError> {
        let _permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))?;

        let path_buf = path.to_path_buf();
        tokio::task::spawn_blocking(move || -> Result<Arc<File>, CoreError> {
            if let Some(parent) = path_buf.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&path_buf)?;

            if let Some(len) = total_bytes
                && file.metadata()?.len() != len
            {
                file.set_len(len)?;
            }
            Ok(Arc::new(file))
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Writes `data` at exact `offset` using `FileExt::write_all_at` (`pwrite`) on a blocking thread.
    pub async fn write_all_at(
        &self,
        file: Arc<File>,
        offset: u64,
        data: Bytes,
    ) -> Result<(), CoreError> {
        let _permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))?;

        tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
            file.write_all_at(&data, offset)?;
            Ok(())
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Flushes OS file buffers (`sync_data`) on a blocking thread.
    pub async fn sync_data(&self, file: Arc<File>) -> Result<(), CoreError> {
        let _permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))?;

        tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
            file.sync_data()?;
            Ok(())
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }
}
