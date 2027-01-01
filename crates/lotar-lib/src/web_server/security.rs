//! Request checks: allowed hosts and same-origin writes.

use super::*;

pub(super) fn is_mutating_method(method: &str) -> bool {
    !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") && !method.eq_ignore_ascii_case("OPTIONS")
}

pub(super) fn header_value<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn origin_authority(origin: &str) -> Option<String> {
    let rest = origin.split_once("://").map(|(_, r)| r).unwrap_or(origin);
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() { None } else { Some(authority.to_string()) }
}

/// Whether a `Host` header names this server rather than a rebound domain.
///
/// IP literals cannot be rebound, and `localhost`/`*.localhost` always
/// resolve to loopback, so those pass. Any other name must be listed in
/// `allowed` (the `--host` name and `--allow-host` values; `*` allows all).
pub(super) fn host_is_allowed(host_header: &str, allowed: &[String]) -> bool {
    let host_header = host_header.trim();
    if allowed.iter().any(|entry| entry == "*") {
        return true;
    }
    let name = if let Some(rest) = host_header.strip_prefix('[') {
        // Bracketed IPv6 literal, with an optional port after `]`.
        return match rest.split_once(']') {
            Some((literal, tail)) => literal.parse::<std::net::Ipv6Addr>().is_ok() && (tail.is_empty() || tail.starts_with(':')),
            None => false,
        };
    } else {
        match host_header.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            Some(_) => return false,
            None => host_header,
        }
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() {
        return false;
    }
    if name.parse::<std::net::Ipv4Addr>().is_ok() || name == "localhost" || name.ends_with(".localhost") {
        return true;
    }
    allowed.iter().any(|entry| entry.trim().trim_end_matches('.').eq_ignore_ascii_case(&name))
}

/// Whether a page of this server sent the request: a browser names the page's
/// origin with every write, and a page can't change it. A program can send
/// the header too, so this holds against other sites, not other programs.
pub(crate) fn from_own_page(headers: &HashMap<String, String>) -> bool {
    header_value(headers, "Origin").is_some_and(|origin| !origin.trim().is_empty()) && validate_request_origin(headers).is_ok()
}

pub(super) fn validate_request_origin(headers: &HashMap<String, String>) -> Result<(), String> {
    let Some(origin) = header_value(headers, "Origin").map(str::trim).filter(|o| !o.is_empty()) else {
        return Ok(());
    };
    let Some(host) = header_value(headers, "Host").map(str::trim).filter(|h| !h.is_empty()) else {
        return Err("{\"error\":{\"code\":\"FORBIDDEN\",\"message\":\"Missing Host header\"}}".to_string());
    };
    match origin_authority(origin) {
        Some(authority) if authority.eq_ignore_ascii_case(host) => Ok(()),
        _ => Err("{\"error\":{\"code\":\"FORBIDDEN\",\"message\":\"Cross-origin request rejected (Origin does not match Host)\"}}".to_string()),
    }
}
