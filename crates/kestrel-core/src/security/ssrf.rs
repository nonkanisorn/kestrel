use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::Url;

use crate::error::CoreError;

/// Policy controlling whether private/loopback IP targets are allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsrfPolicy {
    /// Reject loopback, RFC1918 private, and link-local addresses (Browser Extension default).
    StrictPublicOnly,
    /// Allow user-initiated LAN/local downloads (CLI / Desktop GUI direct entry).
    AllowLocalNetwork,
}

/// Validates that `raw_url` uses `http` or `https` and obeys the active `SsrfPolicy`.
pub fn validate_url(raw_url: &str, policy: SsrfPolicy) -> Result<Url, CoreError> {
    let parsed =
        Url::parse(raw_url).map_err(|e| CoreError::InvalidUrl(format!("{raw_url}: {e}")))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(CoreError::InvalidUrl(format!(
                "unsupported URL scheme '{other}'; only http and https are allowed"
            )));
        }
    }

    let host = parsed
        .host_str()
        .ok_or_else(|| CoreError::InvalidUrl("URL is missing a host".to_string()))?;

    if policy == SsrfPolicy::StrictPublicOnly {
        if host.eq_ignore_ascii_case("localhost") || host.ends_with(".local") {
            return Err(CoreError::SsrfBlocked(format!(
                "local hostname '{host}' blocked by SSRF policy"
            )));
        }

        let stripped = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = stripped.parse::<IpAddr>()
            && is_restricted_ip(ip)
        {
            return Err(CoreError::SsrfBlocked(format!(
                "private or loopback IP '{ip}' blocked by SSRF policy"
            )));
        }
    }

    Ok(parsed)
}

/// Checks if an IP address is loopback, RFC1918 private, link-local, or unspecified.
pub fn is_restricted_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_restricted_v4(v4),
        IpAddr::V6(v6) => is_restricted_v6(v6),
    }
}

fn is_restricted_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || (ip.octets()[0] == 100 && (ip.octets()[1] & 0b1100_0000) == 64) // CGNAT 100.64.0.0/10
}

fn is_restricted_v6(ip: Ipv6Addr) -> bool {
    ip.is_loopback()
        || ip.is_unspecified()
        || (ip.segments()[0] & 0xfe00) == 0xfc00 // Unique local fc00::/7
        || (ip.segments()[0] & 0xffc0) == 0xfe80 // Link-local fe80::/10
        || ip.to_ipv4_mapped().is_some_and(is_restricted_v4)
}
