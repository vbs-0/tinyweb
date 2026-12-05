//! Just enough URL handling to follow links: split, resolve a reference against a base.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// `(scheme, authority, path-and-query)` of an absolute URL; the fragment is dropped.
pub fn split(url: &str) -> Option<(&str, &str, &str)> {
    let url = url.split('#').next().unwrap_or(url);
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        return None;
    }
    match rest.find(['/', '?']) {
        Some(at) => Some((scheme, &rest[..at], &rest[at..])),
        None => Some((scheme, rest, "/")),
    }
}

fn has_scheme(href: &str) -> bool {
    match href.find(':') {
        Some(at) if at > 0 => href[..at].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) && href.as_bytes()[0].is_ascii_alphabetic(),
        _ => false,
    }
}

fn normalise(path: &str) -> String {
    let (path, tail) = match path.find(['?', '#']) {
        Some(at) => (&path[..at], &path[at..]),
        None => (path, ""),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut out = String::from("/");
    out.push_str(&parts.join("/"));
    if path.ends_with('/') && !out.ends_with('/') {
        out.push('/');
    }
    out.push_str(tail);
    out
}

/// Resolves `href` as found on the page at `base`.
pub fn resolve(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.is_empty() {
        return base.to_string();
    }
    if has_scheme(href) && !href.starts_with("//") {
        return href.to_string();
    }
    let Some((scheme, authority, path)) = split(base) else { return href.to_string() };
    if let Some(rest) = href.strip_prefix("//") {
        return alloc::format!("{scheme}://{rest}");
    }
    if href.starts_with('#') {
        return alloc::format!("{}{href}", base.split('#').next().unwrap_or(base));
    }
    if href.starts_with('/') {
        return alloc::format!("{scheme}://{authority}{}", normalise(href));
    }
    if href.starts_with('?') {
        let without_query = path.split('?').next().unwrap_or(path);
        return alloc::format!("{scheme}://{authority}{without_query}{href}");
    }
    let path_only = path.split('?').next().unwrap_or(path);
    let directory = &path_only[..path_only.rfind('/').map_or(0, |at| at + 1)];
    alloc::format!("{scheme}://{authority}{}", normalise(&alloc::format!("{directory}{href}")))
}
