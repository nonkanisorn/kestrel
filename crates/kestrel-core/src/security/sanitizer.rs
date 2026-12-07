use std::path::{Component, Path, PathBuf};

use url::Url;

use crate::error::CoreError;

const MAX_FILENAME_BYTES: usize = 200;

/// Sanitizes an untrusted filename from `Content-Disposition`, a URL, or a title.
///
/// Strips directory traversal (`..`), path separators, null bytes, control characters,
/// and OS-reserved names while preserving a safe extension when present.
pub fn sanitize_filename(raw: &str) -> Result<String, CoreError> {
    // Take only the final segment across both POSIX and Windows path separators first,
    // then strip control/null characters and replace remaining unsafe characters.
    let tail = raw
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .unwrap_or("");

    let cleaned: String = tail
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            other => other,
        })
        .collect();

    let candidate = Path::new(&cleaned)
        .components()
        .filter_map(|comp| match comp {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .next_back()
        .unwrap_or("")
        .trim_matches(|c: char| c == ' ' || c == '.');

    if candidate.is_empty() || candidate == "." || candidate == ".." {
        return Err(CoreError::PathSanitization(
            "filename is empty after sanitization".to_string(),
        ));
    }

    let safe = truncate_utf8_preserving_ext(candidate, MAX_FILENAME_BYTES);
    let stem_upper = Path::new(&safe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();

    if is_reserved_os_name(&stem_upper) {
        return Ok(format!("_{safe}"));
    }

    Ok(safe)
}

/// Extracts a sanitized filename from `Content-Disposition` or falls back to the URL path.
pub fn resolve_filename(content_disposition: Option<&str>, url: &Url) -> Result<String, CoreError> {
    if let Some(cd) = content_disposition
        && let Some(raw_name) = parse_content_disposition_filename(cd)
        && let Ok(name) = sanitize_filename(&raw_name)
    {
        return Ok(name);
    }

    if let Some(mut segments) = url.path_segments()
        && let Some(last) = segments.rfind(|s| !s.is_empty())
        && let Ok(name) = sanitize_filename(last)
    {
        return Ok(name);
    }

    Ok("download.bin".to_string())
}

/// Resolves `filename` inside `base_dir` and verifies via canonicalization that the
/// parent directory stays strictly contained within `base_dir`.
pub fn resolve_contained_path(base_dir: &Path, filename: &str) -> Result<PathBuf, CoreError> {
    let safe_name = sanitize_filename(filename)?;
    std::fs::create_dir_all(base_dir)?;
    let canonical_base = base_dir.canonicalize()?;
    let target = canonical_base.join(&safe_name);

    let parent = target
        .parent()
        .ok_or_else(|| CoreError::PathSanitization("target has no parent directory".to_string()))?;
    let canonical_parent = parent.canonicalize()?;

    if !canonical_parent.starts_with(&canonical_base) {
        return Err(CoreError::PathSanitization(format!(
            "path escapes base directory: {}",
            target.display()
        )));
    }

    Ok(target)
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    // Prefer RFC 5987 `filename*=` if present, otherwise `filename=`.
    let mut fallback = None;
    for part in header.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed.strip_prefix("filename*=") {
            let value = rest.trim_matches('"');
            if let Some((_, encoded)) = value.rsplit_once("''") {
                return Some(percent_decode_lossy(encoded));
            }
            return Some(percent_decode_lossy(value));
        } else if let Some(rest) = trimmed.strip_prefix("filename=") {
            let value = rest.trim_matches('"').trim();
            if !value.is_empty() {
                fallback = Some(value.to_string());
            }
        }
    }
    fallback
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn truncate_utf8_preserving_ext(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_string();
    }
    if let Some((stem, ext)) = name.rsplit_once('.')
        && ext.len() <= 16
    {
        let budget = max_bytes.saturating_sub(ext.len() + 1);
        let mut end = budget.min(stem.len());
        while end > 0 && !stem.is_char_boundary(end) {
            end -= 1;
        }
        return format!("{}.{ext}", &stem[..end]);
    }
    let mut end = max_bytes.min(name.len());
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_string()
}

fn is_reserved_os_name(stem_upper: &str) -> bool {
    matches!(
        stem_upper,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}
