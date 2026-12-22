//! Resolving and checking link and image URLs.

use super::*;

/// Pre-parsed base URL plus its origin prefix (`scheme://host[:port]`) for fast
/// zero-parse joining of clean root-relative paths (`/path/to/page`).
pub(crate) struct ParsedBaseUrl {
    pub(super) url: Url,
    origin_len: usize,
}

impl ParsedBaseUrl {
    #[inline]
    fn origin_prefix(&self) -> &str {
        &self.url.as_str()[..self.origin_len]
    }
}

pub(crate) fn parse_base_url(page_url: Option<&str>) -> Option<ParsedBaseUrl> {
    let url = page_url.and_then(|u| Url::parse(u).ok()).filter(|b| {
        matches!(b.scheme(), "http" | "https") && b.username().is_empty() && b.password().is_none()
    })?;
    let s = url.as_str();
    let after_scheme = s.find("://").map(|p| p + 3)?;
    let origin_len = s[after_scheme..]
        .find('/')
        .map(|p| after_scheme + p)
        .unwrap_or(s.len());
    Some(ParsedBaseUrl { url, origin_len })
}

/// Accept only http(s) URLs, fragments and ordinary relative references.
/// Reject active schemes and malformed control-byte URLs even when the
/// original page supplied them as attributes or entity-escaped values.
pub(crate) fn safe_url(raw: &str, page_url: Option<&str>) -> Option<String> {
    let parsed_base = parse_base_url(page_url);
    safe_url_with_base(raw, parsed_base.as_ref()).map(Cow::into_owned)
}

#[inline]
fn is_clean_absolute_http_ascii(raw: &str) -> bool {
    let rest = if let Some(r) = raw.strip_prefix("https://") {
        r
    } else if let Some(r) = raw.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let bytes = rest.as_bytes();
    let Some(slash) = bytes.iter().position(|&b| b == b'/') else {
        return false;
    };
    let host = &bytes[..slash];
    if host.is_empty()
        || !host[0].is_ascii_lowercase() && !host[0].is_ascii_digit()
        || !host[host.len() - 1].is_ascii_lowercase() && !host[host.len() - 1].is_ascii_digit()
    {
        return false;
    }
    let mut has_alpha = false;
    let mut prev_dot = false;
    for &b in host {
        if b.is_ascii_lowercase() {
            has_alpha = true;
            prev_dot = false;
        } else if b.is_ascii_digit() || b == b'-' {
            prev_dot = false;
        } else if b == b'.' {
            if prev_dot {
                return false;
            }
            prev_dot = true;
        } else {
            return false;
        }
    }
    if !has_alpha {
        return false;
    }
    let path_and_more = &bytes[slash..];
    let mut prev = b'/';
    for &b in &path_and_more[1..] {
        if !(0x21..=0x7E).contains(&b)
            || matches!(b, b'\\' | b'<' | b'>' | b'"' | b'`' | b'{' | b'}' | b'^')
        {
            return false;
        }
        if prev == b'/' && b == b'.' {
            return false;
        }
        prev = b;
    }
    true
}

#[inline]
fn is_clean_root_relative_ascii(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'/' || bytes[1] == b'/' {
        return false;
    }
    let mut prev = b'/';
    for &b in &bytes[1..] {
        // Reject non-ASCII, control chars, spaces, and characters that WHATWG URL
        // percent-encodes or normalizes differently.
        if !(0x21..=0x7E).contains(&b)
            || matches!(b, b'\\' | b'<' | b'>' | b'"' | b'`' | b'{' | b'}' | b'^')
        {
            return false;
        }
        // Reject dot-segments (`/.` or `/..`) so `Url::join` normalizes them.
        if prev == b'/' && b == b'.' {
            return false;
        }
        prev = b;
    }
    true
}

/// Zero-allocation resolved URL representation for clean absolute and
/// clean root-relative URLs (avoiding per-link `String` allocations).
pub(super) enum SafeUrl<'a> {
    Borrowed(&'a str),
    OriginRelative(&'a str, &'a str),
    Owned(String),
}

impl SafeUrl<'_> {
    #[inline]
    pub(super) fn push_into(&self, out: &mut String) {
        match self {
            Self::Borrowed(s) => out.push_str(s),
            Self::OriginRelative(origin, path) => {
                out.push_str(origin);
                out.push_str(path);
            }
            Self::Owned(s) => out.push_str(s),
        }
    }

    #[inline]
    pub(super) fn push_escaped_html_into(&self, out: &mut String) {
        match self {
            Self::Borrowed(s) => push_escaped_html(s, out),
            Self::OriginRelative(origin, path) => {
                push_escaped_html(origin, out);
                push_escaped_html(path, out);
            }
            Self::Owned(s) => push_escaped_html(s, out),
        }
    }
}

pub(super) fn safe_url_ref_with_base<'a>(
    raw: &'a str,
    base: Option<&'a ParsedBaseUrl>,
) -> Option<SafeUrl<'a>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // Zero-alloc fast path for clean canonical `http(s)://host/path` ASCII URLs.
    if is_clean_absolute_http_ascii(raw) {
        return Some(SafeUrl::Borrowed(raw));
    }
    // Browsers normalize backslashes into separators for special schemes.
    // Do not let a seemingly relative URL turn into an authority-bearing URL.
    if raw.is_ascii() {
        if raw.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\') {
            return None;
        }
    } else if raw.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }
    // Fast-path obvious relative URLs (`#...` or `/path` without `//`) to avoid a
    // failing `Url::parse(raw)` call on every internal link.
    let is_obvious_relative =
        raw.starts_with('#') || (raw.starts_with('/') && !raw.starts_with("//"));
    if !is_obvious_relative {
        if let Ok(parsed) = Url::parse(raw) {
            return (matches!(parsed.scheme(), "http" | "https")
                && parsed.username().is_empty()
                && parsed.password().is_none())
            .then(|| SafeUrl::Owned(parsed.to_string()));
        }
    }
    // A protocol-relative reference is an absolute authority URL in a browser.
    // When there is no trusted page_url, the generic relative-reference path
    // below would otherwise preserve embedded credentials verbatim.
    if raw.starts_with("//") {
        let authority = Url::parse(&format!("https:{raw}")).ok()?;
        if !authority.username().is_empty() || authority.password().is_some() {
            return None;
        }
    }
    // A colon preceding a slash/query/fragment denotes an unsupported scheme.
    if !is_obvious_relative {
        let first_part = raw.split(['/', '?', '#']).next().unwrap_or_default();
        if first_part.contains(':') {
            return None;
        }
    }
    if let Some(base) = base {
        if is_clean_root_relative_ascii(raw) {
            return Some(SafeUrl::OriginRelative(base.origin_prefix(), raw));
        }
        return base
            .url
            .join(raw)
            .ok()
            .filter(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.username().is_empty()
                    && u.password().is_none()
            })
            .map(|u| SafeUrl::Owned(u.to_string()));
    }
    Some(SafeUrl::Borrowed(raw))
}

pub(super) fn safe_url_with_base<'a>(
    raw: &'a str,
    base: Option<&'a ParsedBaseUrl>,
) -> Option<Cow<'a, str>> {
    match safe_url_ref_with_base(raw, base)? {
        SafeUrl::Borrowed(s) => Some(Cow::Borrowed(s)),
        SafeUrl::OriginRelative(origin, path) => {
            let mut out = String::with_capacity(origin.len() + path.len());
            out.push_str(origin);
            out.push_str(path);
            Some(Cow::Owned(out))
        }
        SafeUrl::Owned(s) => Some(Cow::Owned(s)),
    }
}

#[inline]
pub(super) fn ends_with_ascii_icase(haystack: &str, suffix_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let sb = suffix_lower.as_bytes();
    hb.len() >= sb.len() && hb[hb.len() - sb.len()..].eq_ignore_ascii_case(sb)
}
