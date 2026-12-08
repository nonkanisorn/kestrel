use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::security::av::ScanStatus;

/// Lifecycle state of a download task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    NeedsUrlRefresh,
    Muxing,
    Verifying,
    Scanning,
    Quarantined,
    Completed,
    Failed,
}

impl DownloadStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Downloading => "Downloading",
            Self::Paused => "Paused",
            Self::NeedsUrlRefresh => "NeedsUrlRefresh",
            Self::Muxing => "Muxing",
            Self::Verifying => "Verifying",
            Self::Scanning => "Scanning",
            Self::Quarantined => "Quarantined",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "Queued" => Self::Queued,
            "Downloading" => Self::Downloading,
            "Paused" => Self::Paused,
            "NeedsUrlRefresh" => Self::NeedsUrlRefresh,
            "Muxing" => Self::Muxing,
            "Verifying" => Self::Verifying,
            "Scanning" => Self::Scanning,
            "Quarantined" => Self::Quarantined,
            "Completed" => Self::Completed,
            _ => Self::Failed,
        }
    }
}

/// Persisted download task record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub id: String,
    pub url: String,
    pub final_path: String,
    pub filename: String,
    pub category: String,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub expected_checksum: Option<String>,
    pub scan_status: ScanStatus,
    pub status: DownloadStatus,
    pub error_message: Option<String>,
    pub headers: HashMap<String, String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Persisted chunk state for crash-safe pause/resume.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkRecord {
    pub chunk_index: usize,
    pub start_offset: u64,
    pub end_offset: u64,
    pub cursor_offset: u64,
    pub completed: bool,
}

/// Thread-safe SQLite WAL state store dispatched via `tokio::task::spawn_blocking`.
#[derive(Clone)]
pub struct StateStore {
    conn: Arc<Mutex<Connection>>,
}

impl StateStore {
    /// Opens (or creates) the SQLite database at `db_path` and runs schema migrations.
    pub async fn open(db_path: &Path) -> Result<Self, CoreError> {
        let path_buf = db_path.to_path_buf();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection, CoreError> {
            if let Some(parent) = path_buf.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let conn = Connection::open(&path_buf)?;
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = NORMAL;
                 PRAGMA foreign_keys = ON;
                 CREATE TABLE IF NOT EXISTS downloads (
                     id                TEXT PRIMARY KEY,
                     url               TEXT NOT NULL,
                     final_path        TEXT NOT NULL,
                     filename          TEXT NOT NULL,
                     category          TEXT NOT NULL,
                     total_bytes       INTEGER,
                     downloaded_bytes  INTEGER NOT NULL DEFAULT 0,
                     etag              TEXT,
                     last_modified     TEXT,
                     expected_checksum TEXT,
                     scan_status       TEXT NOT NULL DEFAULT 'NotScanned',
                     status            TEXT NOT NULL,
                     error_message     TEXT,
                     headers_json      TEXT NOT NULL DEFAULT '{}',
                     created_at        INTEGER NOT NULL,
                     updated_at        INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS chunks (
                     id            INTEGER PRIMARY KEY AUTOINCREMENT,
                     download_id   TEXT NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
                     chunk_index   INTEGER NOT NULL,
                     start_offset  INTEGER NOT NULL,
                     end_offset    INTEGER NOT NULL,
                     cursor_offset INTEGER NOT NULL,
                     status        TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS settings (
                     key        TEXT PRIMARY KEY,
                     value_json TEXT NOT NULL
                 );",
            )?;
            Ok(conn)
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))??;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Inserts or updates a download task record.
    pub async fn upsert_download(&self, record: DownloadRecord) -> Result<(), CoreError> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
            let guard = conn
                .lock()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let headers_json = serde_json::to_string(&record.headers)
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            guard.execute(
                "INSERT INTO downloads (
                    id, url, final_path, filename, category, total_bytes, downloaded_bytes,
                    etag, last_modified, expected_checksum, scan_status, status, error_message,
                    headers_json, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(id) DO UPDATE SET
                    url = excluded.url,
                    final_path = excluded.final_path,
                    filename = excluded.filename,
                    category = excluded.category,
                    total_bytes = excluded.total_bytes,
                    downloaded_bytes = excluded.downloaded_bytes,
                    etag = excluded.etag,
                    last_modified = excluded.last_modified,
                    expected_checksum = excluded.expected_checksum,
                    scan_status = excluded.scan_status,
                    status = excluded.status,
                    error_message = excluded.error_message,
                    headers_json = excluded.headers_json,
                    updated_at = excluded.updated_at",
                params![
                    record.id,
                    record.url,
                    record.final_path,
                    record.filename,
                    record.category,
                    record.total_bytes.map(|v| v as i64),
                    record.downloaded_bytes as i64,
                    record.etag,
                    record.last_modified,
                    record.expected_checksum,
                    record.scan_status.as_str(),
                    record.status.as_str(),
                    record.error_message,
                    headers_json,
                    record.created_at,
                    record.updated_at,
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Replaces the saved chunk table for `download_id` atomically inside a transaction.
    pub async fn save_chunks(
        &self,
        download_id: String,
        chunks: Vec<ChunkRecord>,
    ) -> Result<(), CoreError> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
            let mut guard = conn
                .lock()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let tx = guard.transaction()?;
            tx.execute(
                "DELETE FROM chunks WHERE download_id = ?1",
                params![download_id],
            )?;
            for chunk in chunks {
                let status = if chunk.completed {
                    "Completed"
                } else {
                    "Pending"
                };
                tx.execute(
                    "INSERT INTO chunks (download_id, chunk_index, start_offset, end_offset, cursor_offset, status)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        download_id,
                        chunk.chunk_index as i64,
                        chunk.start_offset as i64,
                        chunk.end_offset as i64,
                        chunk.cursor_offset as i64,
                        status,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Loads a download record by ID.
    pub async fn get_download(&self, id: &str) -> Result<Option<DownloadRecord>, CoreError> {
        let conn = self.conn.clone();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<DownloadRecord>, CoreError> {
            let guard = conn
                .lock()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let mut stmt = guard.prepare(
                "SELECT id, url, final_path, filename, category, total_bytes, downloaded_bytes,
                        etag, last_modified, expected_checksum, scan_status, status, error_message,
                        headers_json, created_at, updated_at
                 FROM downloads WHERE id = ?1",
            )?;
            stmt.query_row(params![id], row_to_download_record)
                .optional()
                .map_err(CoreError::Database)
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Lists all download records ordered by most recently created.
    pub async fn list_downloads(&self) -> Result<Vec<DownloadRecord>, CoreError> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<DownloadRecord>, CoreError> {
            let guard = conn
                .lock()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let mut stmt = guard.prepare(
                "SELECT id, url, final_path, filename, category, total_bytes, downloaded_bytes,
                        etag, last_modified, expected_checksum, scan_status, status, error_message,
                        headers_json, created_at, updated_at
                 FROM downloads ORDER BY created_at DESC",
            )?;
            let rows = stmt.query_map([], row_to_download_record)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Deletes a download record (and its chunks via ON DELETE CASCADE).
    pub async fn delete_download(&self, id: &str) -> Result<(), CoreError> {
        let conn = self.conn.clone();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
            let guard = conn
                .lock()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            guard.execute("DELETE FROM downloads WHERE id = ?1", params![id])?;
            Ok(())
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Transitions any tasks left in `Downloading`/`Verifying`/`Scanning` from a previous
    /// crash/exit to `Paused` so they can be cleanly resumed or deleted.
    pub async fn mark_interrupted_as_paused(&self) -> Result<(), CoreError> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
            let guard = conn
                .lock()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            guard.execute(
                "UPDATE downloads SET status = 'Paused'
                 WHERE status IN ('Downloading', 'Verifying', 'Scanning', 'Muxing', 'Queued')",
                [],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }

    /// Loads all saved chunks for `download_id`.
    pub async fn load_chunks(&self, download_id: &str) -> Result<Vec<ChunkRecord>, CoreError> {
        let conn = self.conn.clone();
        let id = download_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Vec<ChunkRecord>, CoreError> {
            let guard = conn
                .lock()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let mut stmt = guard.prepare(
                "SELECT chunk_index, start_offset, end_offset, cursor_offset, status
                 FROM chunks WHERE download_id = ?1 ORDER BY chunk_index ASC",
            )?;
            let rows = stmt.query_map(params![id], |row| {
                let status: String = row.get(4)?;
                Ok(ChunkRecord {
                    chunk_index: row.get::<_, i64>(0)? as usize,
                    start_offset: row.get::<_, i64>(1)? as u64,
                    end_offset: row.get::<_, i64>(2)? as u64,
                    cursor_offset: row.get::<_, i64>(3)? as u64,
                    completed: status == "Completed",
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))?
    }
}

fn row_to_download_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRecord> {
    let headers_json: String = row.get(13)?;
    let headers: HashMap<String, String> = serde_json::from_str(&headers_json).unwrap_or_default();
    let scan_str: String = row.get(10)?;
    let status_str: String = row.get(11)?;

    Ok(DownloadRecord {
        id: row.get(0)?,
        url: row.get(1)?,
        final_path: row.get(2)?,
        filename: row.get(3)?,
        category: row.get(4)?,
        total_bytes: row.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        downloaded_bytes: row.get::<_, i64>(6)? as u64,
        etag: row.get(7)?,
        last_modified: row.get(8)?,
        expected_checksum: row.get(9)?,
        scan_status: ScanStatus::parse(&scan_str),
        status: DownloadStatus::parse(&status_str),
        error_message: row.get(12)?,
        headers,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}
