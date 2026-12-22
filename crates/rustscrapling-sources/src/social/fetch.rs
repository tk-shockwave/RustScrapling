//! The HTTP client: same-host redirects, a body limit and bot-wall errors.

use super::*;

// ---------------------------------------------------------------------------
// Safe HTTP Fetch (Same-Host HTTPS Redirects + Body Cap + Error Classification)
// ---------------------------------------------------------------------------

/// Enforce same-host and HTTPS-only redirects (loopback HTTP allowed for mocks).
pub fn validate_redirect_target(current: &Url, location: &str) -> Result<Url, String> {
    common_validate_redirect_target(current, current, location).map_err(|msg| {
        typed_error(
            "blocked",
            msg,
            "Same-host HTTPS redirects only are permitted for login-free social adapters",
        )
    })
}

pub(super) fn build_http_client(timeout: Duration, direct: bool) -> Result<HttpClient, String> {
    let mut opts = HttpOptions {
        retries: 0,
        retry_on_status: false,
        follow_redirects: false,
        timeout,
        connect_timeout: timeout.min(Duration::from_secs(4)),
        read_timeout: timeout,
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        direct,
        ip_family_failover: false,
        ..Default::default()
    };
    policy::guard_http(&mut opts);
    HttpClient::new(opts).map_err(|e| {
        typed_error(
            "transport",
            format!("HTTP client initialization failed: {}", e.message),
            "Check proxy settings or pass --direct",
        )
    })
}

/// Bounded-memory, L1-cache-resident case-insensitive bot-wall marker scanner.
/// Lowercases 8 KiB overlapping chunks in-place (avoiding full-body `to_ascii_lowercase()`
/// allocations and skipping redundant UTF-8 re-validation) and searches all markers in L1 cache.
pub(super) fn find_bot_wall_marker(body: &str) -> Option<&'static str> {
    const CHUNK: usize = 8 * 1024;
    const OVERLAP: usize = 64; // > max BOT_WALL_MARKERS.len() (35)
    let bytes = body.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut window = String::with_capacity(bytes.len().min(CHUNK));
    let mut offset = 0usize;
    while offset < bytes.len() {
        let mut end = (offset + CHUNK).min(bytes.len());
        while end > offset && !body.is_char_boundary(end) {
            end -= 1;
        }
        window.clear();
        window.push_str(&body[offset..end]);
        window.make_ascii_lowercase();
        for &marker in BOT_WALL_MARKERS {
            if window.contains(marker) {
                return Some(marker);
            }
        }
        if end == bytes.len() {
            break;
        }
        let mut next_offset = end.saturating_sub(OVERLAP);
        while next_offset < end && !body.is_char_boundary(next_offset) {
            next_offset += 1;
        }
        offset = next_offset;
    }
    None
}

fn classify_response_error(resp: &HttpResponse, body: &str) -> Option<String> {
    for (k, v) in &resp.headers {
        if k.eq_ignore_ascii_case("cf-mitigated") && find_ascii_ci(v, "challenge").is_some() {
            return Some(typed_error(
                "blocked",
                format!("Bot-wall challenge detected (HTTP {})", resp.status),
                "Try an alternate instance/mirror or retry later",
            ));
        }
    }
    if resp.status != 200
        || find_ascii_ci(body, "<html").is_some()
        || find_ascii_ci(body, "<!doctype html").is_some()
        || body.len() <= 2048
    {
        if let Some(marker) = find_bot_wall_marker(body) {
            return Some(typed_error(
                "blocked",
                format!(
                    "Bot-wall detected (marker '{marker}', HTTP {})",
                    resp.status
                ),
                "Try an alternate instance/mirror or retry later",
            ));
        }
    }
    if (200..=299).contains(&resp.status) {
        return None;
    }
    let kind = classify_status_kind(resp.status, false);
    let (msg, hint) = match resp.status {
        429 => (
            "HTTP 429 Too Many Requests".to_owned(),
            "Wait briefly and retry, or specify another instance via --base-url",
        ),
        401 | 403 => (
            format!("HTTP {} Forbidden", resp.status),
            "Public endpoint refused access; check target visibility or --base-url",
        ),
        404 => (
            "HTTP 404 Not Found".to_owned(),
            "Verify the handle, channel, topic, or URL exists",
        ),
        status => (
            format!("Upstream returned HTTP {status}"),
            "Retry later or override the endpoint with --base-url",
        ),
    };
    Some(typed_error(kind.as_str(), msg, hint))
}

pub(super) async fn fetch_checked(
    client: &HttpClient,
    url_str: &str,
    accept: &str,
    max_body_bytes: usize,
) -> Result<(String, String), String> {
    let mut current = Url::parse(url_str).map_err(|e| {
        typed_error(
            "invalid_request",
            format!("Invalid URL '{url_str}': {e}"),
            "Provide a valid HTTP(S) URL or --base-url",
        )
    })?;

    if current.scheme() == "http" && !is_loopback_host(current.host_str().unwrap_or("")) {
        return Err(typed_error(
            "invalid_request",
            format!("Refusing non-HTTPS remote URL '{url_str}'"),
            "Use https:// for remote hosts (http:// is allowed only on loopback)",
        ));
    }

    for _ in 0..=MAX_REDIRECTS {
        let req = HttpRequest::new("GET", current.as_str())
            .header("User-Agent", SOCIAL_USER_AGENT)
            .header("Accept", accept)
            .header("Accept-Language", "ja,en-US;q=0.9,en;q=0.8");
        let resp = client.request(req).await.map_err(|e| {
            typed_error(
                e.kind.as_str(),
                format!("HTTP request to {} failed: {}", current, e.message),
                "Check network connectivity, --timeout, or --direct",
            )
        })?;

        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = response_header(&resp, "location") else {
                return Err(typed_error(
                    "blocked",
                    format!("HTTP {} redirect missing Location header", resp.status),
                    "Check upstream endpoint",
                ));
            };
            current = validate_redirect_target(&current, loc)?;
            continue;
        }

        if resp.body.len() > max_body_bytes {
            return Err(typed_error(
                "transport",
                format!(
                    "Response body ({} bytes) exceeded cap ({} bytes)",
                    resp.body.len(),
                    max_body_bytes
                ),
                "Reduce --limit or target a smaller feed",
            ));
        }

        let decoded = decode_response_text(&resp);
        if let Some(err) = classify_response_error(&resp, &decoded) {
            return Err(err);
        }
        return Ok((current.to_string(), decoded));
    }

    Err(typed_error(
        "blocked",
        format!("Exceeded maximum redirects ({MAX_REDIRECTS})"),
        "Check the target URL or --base-url",
    ))
}
