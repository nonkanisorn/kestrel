use std::collections::HashMap;
use std::time::Duration;

use reqwest::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
    HeaderMap, HeaderName, HeaderValue, LAST_MODIFIED, RANGE, RETRY_AFTER,
};
use reqwest::{Client, StatusCode};
use url::Url;

use crate::error::CoreError;
use crate::security::sanitizer::resolve_filename;

/// Metadata obtained from preflight probing of a download URL.
#[derive(Debug, Clone)]
pub struct PreflightInfo {
    pub total_bytes: Option<u64>,
    pub accept_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub filename: String,
    pub content_type: Option<String>,
}

/// Probes the origin server via `HEAD` (falling back to `GET Range: bytes=0-0`) to
/// determine size, range support, validators (`ETag`/`Last-Modified`), and filename.
pub async fn probe_url(
    client: &Client,
    url: &Url,
    custom_headers: &HashMap<String, String>,
) -> Result<PreflightInfo, CoreError> {
    let header_map = build_header_map(custom_headers)?;

    let head_resp = client
        .head(url.clone())
        .headers(header_map.clone())
        .send()
        .await
        .map_err(|e| CoreError::Network {
            retryable: e.is_timeout() || e.is_connect(),
            source: e,
        })?;

    if head_resp.status().is_success() {
        let info = parse_headers(head_resp.headers(), url, None);
        if info.total_bytes.is_some() && info.accept_ranges {
            return Ok(info);
        }
        // If HEAD omitted Content-Length or Accept-Ranges, try a 1-byte Range GET probe.
        if let Ok(range_info) = probe_range_get(client, url, &header_map).await {
            return Ok(range_info);
        }
        return Ok(info);
    }

    let status = head_resp.status();
    if status == StatusCode::METHOD_NOT_ALLOWED || status == StatusCode::NOT_IMPLEMENTED {
        return probe_range_get(client, url, &header_map).await;
    }

    Err(CoreError::HttpStatus {
        status: status.as_u16(),
        retry_after: parse_retry_after(head_resp.headers()),
    })
}

async fn probe_range_get(
    client: &Client,
    url: &Url,
    header_map: &HeaderMap,
) -> Result<PreflightInfo, CoreError> {
    let mut headers = header_map.clone();
    headers.insert(RANGE, HeaderValue::from_static("bytes=0-0"));

    let resp = client
        .get(url.clone())
        .headers(headers)
        .send()
        .await
        .map_err(|e| CoreError::Network {
            retryable: e.is_timeout() || e.is_connect(),
            source: e,
        })?;

    let status = resp.status();
    if status == StatusCode::PARTIAL_CONTENT {
        let total = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total);
        return Ok(parse_headers(resp.headers(), url, total).with_ranges(true));
    }

    if status.is_success() {
        return Ok(parse_headers(resp.headers(), url, None).with_ranges(false));
    }

    Err(CoreError::HttpStatus {
        status: status.as_u16(),
        retry_after: parse_retry_after(resp.headers()),
    })
}

impl PreflightInfo {
    fn with_ranges(mut self, accept_ranges: bool) -> Self {
        self.accept_ranges = accept_ranges;
        self
    }
}

fn parse_headers(headers: &HeaderMap, url: &Url, override_total: Option<u64>) -> PreflightInfo {
    let content_length = override_total.or_else(|| {
        headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
    });

    let accept_ranges = headers
        .get(ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));

    let etag = headers
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let last_modified = headers
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let content_disposition = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok());

    let filename =
        resolve_filename(content_disposition, url).unwrap_or_else(|_| "download.bin".to_string());

    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    PreflightInfo {
        total_bytes: content_length,
        accept_ranges,
        etag,
        last_modified,
        filename,
        content_type,
    }
}

fn parse_content_range_total(value: &str) -> Option<u64> {
    let (_, total_str) = value.rsplit_once('/')?;
    if total_str.trim() == "*" {
        return None;
    }
    total_str.trim().parse::<u64>().ok()
}

/// Parses an HTTP `Retry-After` integer seconds header if present.
pub fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// Converts user-supplied string headers into a `reqwest::header::HeaderMap`.
pub fn build_header_map(custom: &HashMap<String, String>) -> Result<HeaderMap, CoreError> {
    let mut map = HeaderMap::new();
    for (k, v) in custom {
        let name = HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| CoreError::InvalidUrl(format!("invalid header name '{k}': {e}")))?;
        let val = HeaderValue::from_str(v)
            .map_err(|e| CoreError::InvalidUrl(format!("invalid header value for '{k}': {e}")))?;
        map.insert(name, val);
    }
    Ok(map)
}
