use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use rand::RngExt;
use reqwest::header::{HeaderMap, HeaderValue, RANGE};
use reqwest::{Client, StatusCode};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::error::CoreError;
use crate::http::preflight::parse_retry_after;
use crate::http::work_stealer::ChunkTable;
use crate::scheduler::rate_limiter::TokenBucketLimiter;
use crate::storage::disk::DiskWriterPool;

const MAX_RETRIES: u32 = 5;

/// Shared context passed to each parallel range worker.
#[derive(Clone)]
pub struct WorkerContext {
    pub client: Client,
    pub url: Url,
    pub headers: HeaderMap,
    pub file: Arc<File>,
    pub disk_pool: DiskWriterPool,
    pub chunk_table: ChunkTable,
    pub rate_limiter: TokenBucketLimiter,
    pub downloaded_counter: Arc<AtomicU64>,
    pub cancel: CancellationToken,
}

/// Runs a worker loop that claims pending chunks or steals work from slower workers
/// until all chunks are completed or `cancel` is triggered.
pub async fn run_range_worker(ctx: WorkerContext) -> Result<(), CoreError> {
    while let Some((slot_idx, mut cursor, _initial_end)) = ctx.chunk_table.claim_or_steal() {
        let mut attempt = 0u32;

        loop {
            if ctx.cancel.is_cancelled() {
                ctx.chunk_table.release_as_pending(slot_idx);
                return Err(CoreError::Cancelled);
            }

            let end = ctx.chunk_table.current_end(slot_idx);
            if cursor >= end {
                ctx.chunk_table.mark_completed(slot_idx);
                break;
            }

            match download_chunk_range(&ctx, slot_idx, &mut cursor).await {
                Ok(()) => {
                    ctx.chunk_table.mark_completed(slot_idx);
                    break;
                }
                Err(CoreError::Cancelled) => {
                    ctx.chunk_table.release_as_pending(slot_idx);
                    return Err(CoreError::Cancelled);
                }
                Err(err) if err.is_retryable() && attempt < MAX_RETRIES => {
                    attempt += 1;
                    let delay = match &err {
                        CoreError::HttpStatus {
                            retry_after: Some(d),
                            ..
                        } => *d,
                        _ => backoff_with_jitter(attempt),
                    };
                    tokio::select! {
                        _ = ctx.cancel.cancelled() => {
                            ctx.chunk_table.release_as_pending(slot_idx);
                            return Err(CoreError::Cancelled);
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                Err(err) => {
                    ctx.chunk_table.release_as_pending(slot_idx);
                    return Err(err);
                }
            }
        }
    }

    Ok(())
}

async fn download_chunk_range(
    ctx: &WorkerContext,
    slot_idx: usize,
    cursor: &mut u64,
) -> Result<(), CoreError> {
    let end = ctx.chunk_table.current_end(slot_idx);
    if *cursor >= end {
        return Ok(());
    }

    let range_header = format!("bytes={}-{}", *cursor, end - 1);
    let mut headers = ctx.headers.clone();
    headers.insert(
        RANGE,
        HeaderValue::from_str(&range_header).map_err(|e| CoreError::InvalidUrl(e.to_string()))?,
    );

    let resp = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err(CoreError::Cancelled),
        res = ctx.client.get(ctx.url.clone()).headers(headers).send() => {
            res.map_err(|e| CoreError::Network {
                retryable: e.is_timeout() || e.is_connect(),
                source: e,
            })?
        }
    };

    let status = resp.status();
    if status != StatusCode::PARTIAL_CONTENT && !status.is_success() {
        return Err(CoreError::HttpStatus {
            status: status.as_u16(),
            retry_after: parse_retry_after(resp.headers()),
        });
    }

    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::select! {
            _ = ctx.cancel.cancelled() => return Err(CoreError::Cancelled),
            res = tokio::time::timeout(Duration::from_secs(15), stream.next()) => {
                res.map_err(|_| CoreError::StreamStalled)?
            }
        };

        let Some(chunk_res) = next else {
            break;
        };

        let mut data = chunk_res.map_err(|e| CoreError::Network {
            retryable: true,
            source: e,
        })?;

        let current_end = ctx.chunk_table.current_end(slot_idx);
        if *cursor >= current_end {
            break;
        }

        let remaining = (current_end - *cursor) as usize;
        if data.len() > remaining {
            data = data.slice(..remaining);
        }

        if data.is_empty() {
            break;
        }

        let len = data.len();
        ctx.rate_limiter.acquire(len).await;
        ctx.disk_pool
            .write_all_at(ctx.file.clone(), *cursor, data)
            .await?;

        *cursor += len as u64;
        ctx.chunk_table.advance(slot_idx, *cursor);
        ctx.downloaded_counter
            .fetch_add(len as u64, Ordering::Relaxed);

        if *cursor >= ctx.chunk_table.current_end(slot_idx) {
            break;
        }
    }

    Ok(())
}

/// Shared context for single-stream fallback downloads.
pub struct SingleStreamContext<'a> {
    pub client: &'a Client,
    pub url: &'a Url,
    pub headers: &'a HeaderMap,
    pub file: Arc<File>,
    pub disk_pool: &'a DiskWriterPool,
    pub rate_limiter: &'a TokenBucketLimiter,
    pub downloaded_counter: Arc<AtomicU64>,
    pub cancel: CancellationToken,
}

/// Downloads a file in single-stream mode (when `Accept-Ranges` is unsupported or length is unknown).
pub async fn run_single_stream(ctx: SingleStreamContext<'_>) -> Result<u64, CoreError> {
    let resp = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err(CoreError::Cancelled),
        res = ctx.client.get(ctx.url.clone()).headers(ctx.headers.clone()).send() => {
            res.map_err(|e| CoreError::Network {
                retryable: e.is_timeout() || e.is_connect(),
                source: e,
            })?
        }
    };

    if !resp.status().is_success() {
        return Err(CoreError::HttpStatus {
            status: resp.status().as_u16(),
            retry_after: parse_retry_after(resp.headers()),
        });
    }

    let mut stream = resp.bytes_stream();
    let mut offset = 0u64;

    loop {
        let next = tokio::select! {
            _ = ctx.cancel.cancelled() => return Err(CoreError::Cancelled),
            res = tokio::time::timeout(Duration::from_secs(15), stream.next()) => {
                res.map_err(|_| CoreError::StreamStalled)?
            }
        };

        let Some(chunk_res) = next else {
            break;
        };

        let data = chunk_res.map_err(|e| CoreError::Network {
            retryable: e.is_timeout() || e.is_body(),
            source: e,
        })?;
        let len = data.len();
        if len == 0 {
            continue;
        }
        ctx.rate_limiter.acquire(len).await;
        ctx.disk_pool
            .write_all_at(ctx.file.clone(), offset, data)
            .await?;
        offset += len as u64;
        ctx.downloaded_counter.store(offset, Ordering::Relaxed);
    }

    Ok(offset)
}

fn backoff_with_jitter(attempt: u32) -> Duration {
    let base_ms = 250u64.saturating_mul(1u64 << attempt.min(6));
    let jitter_ms = rand::rng().random_range(0..=200);
    Duration::from_millis((base_ms + jitter_ms).min(15_000))
}
