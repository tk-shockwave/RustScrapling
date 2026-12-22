//! Fetching one page and what it returned.

use super::*;

/// One engine's capture of the page, before it is rendered for the caller.
pub(super) struct Capture {
    pub(super) status: Option<u16>,
    pub(super) final_url: String,
    pub(super) body: String,
}

/// A failed capture, and whether another engine could plausibly serve it.
pub(super) struct CaptureFailure {
    pub(super) error: BackendError,
    /// Why the ladder would retry, recorded in the note.
    pub(super) reason: FallbackReason,
    /// False when the failure is the caller's request or the destination policy
    /// (D-027), which a second browser would repeat.
    pub(super) escalate: bool,
}

impl CaptureFailure {
    pub(super) fn new(error: BackendError, reason: FallbackReason, escalate: bool) -> Self {
        Self {
            error,
            reason,
            escalate,
        }
    }

    /// Classify a CDP failure by the ladder's own retry kinds. Only a
    /// challenge the solver could not clear and an engine that cannot start
    /// go to the other engine; a timeout or a navigation error stays the
    /// primary's answer (D-041).
    pub(super) fn from_backend(error: BackendError) -> Self {
        let (reason, escalate) = match error.kind.as_str() {
            "blocked" => (FallbackReason::Blocked, true),
            "timeout" => (FallbackReason::Timeout, false),
            "browser_unavailable" => (FallbackReason::Unavailable, true),
            _ => (FallbackReason::Error, false),
        };
        Self {
            error,
            reason,
            escalate,
        }
    }
}

pub(super) struct Fetched {
    pub(super) body: String,
    pub(super) final_url: String,
    pub(super) status: Option<u16>,
    pub(super) network: Vec<NetworkRecord>,
}

/// Navigate a configured page with the per-request upstream fetch options
/// (`google_search`, `extra_headers`, `blocked_domains`,
/// `disable_resources`, `network_idle`, `wait_selector`, `wait`,
/// `pierce_shadow`, `timeout`). Request-scoped settings are reset after.
pub(super) async fn fetch_on_page(
    page: &BrowserPage,
    args: &Map<String, Value>,
) -> Result<Fetched, BackendError> {
    let url = required(args, "url")?;
    // Upstream `StealthConfig.__post_init__` raises the request timeout to 60 s
    // when `solve_cloudflare` is set, and the navigation uses that value.
    let solves_cloudflare = opt_bool(args, "solve_cloudflare", false)?;
    let timeout_ms =
        validate::fetch_timeout_ms(number(args, "timeout", 30000.0)?, solves_cloudflare);
    let mut headers = BTreeMap::new();
    if let Some(extra) = args.get("extra_headers").filter(|value| !value.is_null()) {
        for (name, value) in extra.as_object().ok_or_else(|| {
            BackendError::new("invalid_arguments", "extra_headers must be an object")
        })? {
            let value = value.as_str().ok_or_else(|| {
                BackendError::new("invalid_arguments", "extra_headers values must be strings")
            })?;
            headers.insert(name.clone(), value.to_owned());
        }
    }
    // Chrome rejects a Referer in Network.setExtraHTTPHeaders, so — like
    // Playwright — it becomes the navigation referrer instead. Upstream's
    // `google_search` overrides any supplied referer.
    let google = opt_bool(args, "google_search", true)?;
    let supplied_referer = headers
        .keys()
        .find(|name| name.eq_ignore_ascii_case("referer"))
        .cloned()
        .and_then(|name| headers.remove(&name));
    let referrer = if google {
        Some("https://www.google.com/".to_owned())
    } else {
        supplied_referer
    };
    let blocked: Vec<String> = match args.get("blocked_domains").filter(|v| !v.is_null()) {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or_else(|| {
                BackendError::new("invalid_arguments", "blocked_domains must be a list")
            })?
            .iter()
            .map(|domain| domain.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                BackendError::new("invalid_arguments", "blocked_domains must contain strings")
            })?,
    };
    let disable_resources = opt_bool(args, "disable_resources", false)?;
    if !headers.is_empty() {
        page.set_extra_headers(&headers).await?;
    }
    if !blocked.is_empty() {
        page.set_blocked_domains(&blocked).await?;
    }
    if disable_resources {
        page.set_resources_disabled(true).await?;
    }
    let total_timeout =
        Duration::try_from_secs_f64(timeout_ms / 1000.0).unwrap_or(Duration::from_secs(30));
    let deadline = tokio::time::Instant::now()
        .checked_add(total_timeout)
        .unwrap_or_else(tokio::time::Instant::now);
    let remaining_budget = || deadline.saturating_duration_since(tokio::time::Instant::now());
    let outcome = async {
        let nav_budget = remaining_budget();
        if nav_budget.is_zero() {
            return Err(BackendError::new("timeout", "navigation deadline exceeded"));
        }
        page.navigate_with_referrer(url, nav_budget, referrer.as_deref())
            .await?;
        // Upstream: the stability waits are best effort ("continue if the wait
        // fails"). `_wait_for_page_stability` runs once after `page.goto`, then
        // again after the Cloudflare solver.
        if opt_bool(args, "network_idle", false)? {
            let idle_ms = remaining_budget().as_secs_f64() * 1000.0;
            if idle_ms > 0.0 {
                best_effort_network_idle(page, idle_ms).await;
            }
        }
        // Upstream `StealthySession.fetch` solves before `page_action` and
        // `wait_selector`, so a caller's selector is waited for on the settled
        // page, not on the interstitial the solver is about to clear.
        if solves_cloudflare {
            let solve_ms = remaining_budget().as_secs_f64() * 1000.0;
            if solve_ms <= 0.0 {
                return Err(BackendError::new(
                    "timeout",
                    "cloudflare solve deadline exceeded",
                ));
            }
            // The single `_cloudflare_solver` port, shared with the CLI's
            // browser tier; its `BrowserError::Blocked` becomes `blocked` here.
            rustscrapling_browser::solve_cloudflare(page, solve_ms).await?;
            // "Make sure the page is fully loaded after the captcha".
            if opt_bool(args, "network_idle", false)? {
                let idle_ms = remaining_budget().as_secs_f64() * 1000.0;
                if idle_ms > 0.0 {
                    best_effort_network_idle(page, idle_ms).await;
                }
            }
        }
        if let Some(selector) = opt_str(args, "wait_selector")? {
            let state = match opt_str(args, "wait_selector_state")?.unwrap_or("attached") {
                "attached" => ElementState::Attached,
                "detached" => ElementState::Detached,
                "visible" => ElementState::Visible,
                "hidden" => ElementState::Hidden,
                other => {
                    return Err(BackendError::new(
                        "invalid_arguments",
                        format!("unknown wait_selector_state '{other}'"),
                    ))
                }
            };
            let selector_ms = remaining_budget().as_secs_f64() * 1000.0;
            if selector_ms > 0.0 {
                let _ = page
                    .run_actions(
                        &[BrowserAction::WaitElement {
                            target: format!("{selector} >> nth=0"),
                            state,
                            timeout_ms: selector_ms,
                        }],
                        false,
                    )
                    .await;
            }
        }
        let wait = number(args, "wait", 0.0)?;
        if wait > 0.0 {
            let rem = remaining_budget();
            if !rem.is_zero() {
                sleep(Duration::from_millis(wait as u64).min(rem)).await;
            }
        }
        // Upstream returns page.content() (no shadow DOM) unless
        // `pierce_shadow`, which serializes open shadow roots as
        // <shadow-root> elements via SHADOW_SNAPSHOT_JS.
        let pierced = if opt_bool(args, "pierce_shadow", false)? {
            page.evaluate_expression(SHADOW_SNAPSHOT_JS, None, true)
                .await
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
        } else {
            None
        };
        let body = match pierced {
            Some(body) => body,
            None => page.source_with_shadow(false).await?,
        };
        let final_url = page.current_url().await?;
        Ok::<_, BackendError>((body, final_url))
    }
    .await;
    // Request-scoped settings never leak into the next session request.
    if !headers.is_empty() {
        let _ = page.set_extra_headers(&BTreeMap::new()).await;
    }
    if !blocked.is_empty() {
        let _ = page.set_blocked_domains(&[]).await;
    }
    if disable_resources {
        let _ = page.set_resources_disabled(false).await;
    }
    let (body, final_url) = outcome?;
    let network = page.take_network().await;
    let status = document_status(&network, &final_url);
    Ok(Fetched {
        body,
        final_url,
        status,
        network,
    })
}

/// The HTTP status of the document `fetch_on_page` returns. `take_network`
/// puts the document responses first, newest first. A page that navigated
/// again on its own (a Cloudflare challenge that cleared and reloaded to the
/// same URL) holds several documents for `final_url`; the newest is the one
/// whose body is returned, so that scan runs forward. Without a URL match the
/// oldest document is the page's own navigation rather than a later iframe's.
pub(super) fn document_status(network: &[NetworkRecord], final_url: &str) -> Option<u16> {
    let document = |record: &&NetworkRecord| record.resource_type.as_deref() == Some("Document");
    network
        .iter()
        .filter(document)
        .find(|record| record.url == final_url)
        .or_else(|| network.iter().rev().find(document))
        .and_then(|record| record.status)
}
