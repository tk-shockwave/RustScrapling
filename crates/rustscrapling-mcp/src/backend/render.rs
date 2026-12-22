//! The tool result built from a page.

use super::*;

pub(super) fn record_limitbreak(
    result: &mut Value,
    url: &str,
    html: &str,
    limitbreak: Option<&LimitBreakRuntime>,
) -> Result<(), BackendError> {
    let receipt = match limitbreak {
        Some(lb) => lb.extract_for_url(url, html)?,
        None => LimitBreakReceipt::disabled(),
    };
    result["limitbreak"] = serde_json::to_value(receipt)
        .map_err(|e| BackendError::new("internal", format!("serializing limitbreak: {e}")))?;
    Ok(())
}

pub(super) fn render_http(
    response: HttpResponse,
    args: &Map<String, Value>,
    limitbreak: Option<&LimitBreakRuntime>,
) -> Outcome {
    if let Some(err) = rustscrapling_fetch::ContentInput::from(&response).defect() {
        if matches!(
            err.kind,
            rustscrapling_fetch::FetchErrorKind::Blocked
                | rustscrapling_fetch::FetchErrorKind::LoginRequired
                | rustscrapling_fetch::FetchErrorKind::Empty
                | rustscrapling_fetch::FetchErrorKind::NeedsRendering
                | rustscrapling_fetch::FetchErrorKind::ThinContent
        ) {
            return Err(BackendError::from_fetch_error(err));
        }
    }
    let (body, _charset) = decode_body(&response.headers, &response.body, &response.final_url);
    let content = render_args(&body, args)?;
    let mut result = json!({"status":response.status,"url":response.final_url,"content":content});
    record_limitbreak(&mut result, &response.final_url, &body, limitbreak)?;
    Ok(structured(result))
}
/// Launch failed on both engines: name both, so a log is not silent.
pub(super) fn both_launch_errors(
    primary: BackendError,
    fallback: BackendError,
    plan: &BrowserPlan,
) -> BackendError {
    let mut error = fallback;
    error.message = format!(
        "{} [{} after {} unavailable; primary: {}]",
        error.message,
        plan.fallback_label(),
        plan.primary.label(),
        primary.message
    );
    error
}

/// Neither engine produced a page: name both failures, as `BrowserLadder` does.
pub(super) fn both_capture_errors(
    primary: CaptureFailure,
    fallback: BackendError,
    plan: &BrowserPlan,
) -> BackendError {
    let mut error = fallback;
    error.message = format!(
        "{} [{} after {} {}; primary: {}]",
        error.message,
        plan.fallback_label(),
        plan.primary.label(),
        primary.reason.label(),
        primary.error.message
    );
    error
}

/// A page the MCP executor itself refuses as a challenge.
pub(super) fn challenge_reason(fetched: &Fetched) -> Option<FallbackReason> {
    check_challenge(&fetched.body, fetched.status)
        .err()
        .map(|_| FallbackReason::Blocked)
}

/// Upstream `PlaywrightConfig.__post_init__` → `construct_proxy_dict`: the
/// proxy is validated before a browser starts, and a rejected value names the
/// reason without echoing the value (it may carry a credential).
pub(super) fn browser_proxy(
    args: &Map<String, Value>,
) -> Result<Option<ProxyConfig>, BackendError> {
    match args.get("proxy").filter(|value| !value.is_null()) {
        None => Ok(None),
        Some(value) => rustscrapling_browser::construct_proxy_dict(value)
            .map(Some)
            .map_err(|error| BackendError::new("invalid_arguments", error.to_string())),
    }
}

/// Hand a validated proxy to a Chrome launch: the server goes on the command
/// line, the credentials stay in memory for the CDP auth response.
pub(super) fn apply_proxy(launch: &mut LaunchOptions, proxy: Option<&ProxyConfig>) {
    if let Some(proxy) = proxy {
        launch.proxy = Some(proxy.server().to_owned());
        launch.proxy_auth = proxy.auth();
    }
}

/// The launch arguments a session was opened with, kept for a later engine
/// switch (`browser_session_settings` stores exactly these keys).
pub(super) fn session_launch_args(settings: &Value) -> Map<String, Value> {
    settings.as_object().cloned().unwrap_or_default()
}

/// Record an engine switch in `protocol`, the field the CLI receipt prints, so
/// a caller can tell the default engine did not produce the page.
pub(super) fn record_note(result: &mut Value, note: Option<&FallbackNote>) {
    if let Some(note) = note {
        result["protocol"] = json!(note.to_protocol(Some("CDP")));
    }
}

/// Record a warning whenever Chrome `--no-sandbox` was explicitly opted into
/// (Issue #148).
pub(super) fn record_sandbox_warning(result: &mut Value, no_sandbox: bool) {
    if no_sandbox {
        result["warnings"] = json!([rustscrapling_browser::CHROME_SANDBOX_DISABLED_WARNING]);
    }
}

/// Upstream `_translate_response`, plus the ladder's `protocol` note when the
/// default engine was switched for this page.
pub(super) fn render_browser_with_note(
    html: &str,
    url: &str,
    status: Option<u16>,
    args: &Map<String, Value>,
    note: Option<&FallbackNote>,
    limitbreak: Option<&LimitBreakRuntime>,
    no_sandbox: bool,
) -> Outcome {
    if let Some(err) = rustscrapling_fetch::content_defect(
        status.unwrap_or(200),
        &[],
        html.as_bytes(),
        FetchTier::Browser,
        url,
    ) {
        if matches!(
            err.kind,
            rustscrapling_fetch::FetchErrorKind::Blocked
                | rustscrapling_fetch::FetchErrorKind::LoginRequired
                | rustscrapling_fetch::FetchErrorKind::Empty
        ) {
            return Err(BackendError::from_fetch_error(err));
        }
    }
    let content = render_args(html, args)?;
    let mut result = json!({"status":status.unwrap_or(0),"url":url,"content":content});
    record_note(&mut result, note);
    record_sandbox_warning(&mut result, no_sandbox);
    record_limitbreak(&mut result, url, html, limitbreak)?;
    Ok(structured(result))
}
/// Upstream `_translate_response`: every chunk of `Convertor._extract_content`
/// (including its trailing empty chunk) with C0 control characters removed.
fn render_args(html: &str, args: &Map<String, Value>) -> Result<Vec<String>, BackendError> {
    let format = opt_str(args, "extraction_type")?.unwrap_or("markdown");
    let mut chunks = render_chunks(
        html,
        format,
        opt_str(args, "css_selector")?,
        opt_bool(args, "main_content_only", true)?,
    )?;
    chunks.push(String::new());
    Ok(chunks)
}
pub(super) fn render_chunks(
    html: &str,
    format: &str,
    css_selector: Option<&str>,
    main_content_only: bool,
) -> Result<Vec<String>, BackendError> {
    let format = ContentFormat::parse(format).ok_or_else(|| {
        BackendError::new(
            "invalid_arguments",
            format!("Unknown extraction type: {format}"),
        )
    })?;
    let chunks = convert_content(html, format, css_selector, main_content_only)
        .map_err(|error| BackendError::new("invalid_arguments", error))?;
    Ok(chunks
        .into_iter()
        .map(|chunk| {
            chunk
                .chars()
                .filter(|&c| !matches!(c as u32, 0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f))
                .collect()
        })
        .collect())
}

pub(super) fn check_challenge(body: &str, status: Option<u16>) -> Result<(), BackendError> {
    if let Some(kind) = detect_block(body, status, &BTreeMap::new()) {
        return Err(BackendError::new(
            "blocked",
            format!("Browser encountered a challenge: {kind:?}"),
        ));
    }
    Ok(())
}
