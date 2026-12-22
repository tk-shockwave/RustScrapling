//! Browser fetching using Chromium DevTools Protocol (CDP).
//!
//! D-007: the stealth path sends commands directly through the WebSocket
//! transport with chromiumoxide_cdp 0.9 types. It never initializes
//! chromiumoxide's Page/FrameManager, which unconditionally enables Runtime.
//! Runtime is never enabled, not even by the explicit `evaluate` operation:
//! `Runtime.evaluate` returns its result without the domain being enabled.

mod actions;
mod ad_domains;
pub mod ax_snapshot;
pub mod backend;
pub mod cloudflare;
pub mod init_script;
pub mod installed;
mod keys;
mod net_guard;
pub mod network;
mod options;
pub mod pre_extract;
pub mod proxy;
pub mod sandbox;
mod settings;
mod state;
mod transport;
pub mod waf;

pub use actions::{
    ActionError, BrowserAction, ElementState, LoadState, MouseButton, PointerTarget,
};
pub use ad_domains::{ad_domains, is_ad_domain, resolve_blocked_domains, AD_DOMAINS};
pub use ax_snapshot::{
    build_ax_snapshot, diff_ax_snapshots, parse_cdp_ax_tree, parse_cdp_ax_tree_str, AxDiffEntry,
    AxDiffKind, AxNodeEntry, AxProperty, AxRefMap, AxSnapshot, AxSnapshotDiff, AxSnapshotOptions,
    AxValue, RawAxNode, DEFAULT_MAX_LABEL_CHARS,
};
pub use backend::{
    default_browser_backend, emit_obscura_deprecation_notice_once,
    format_obscura_deprecation_notice, is_obscura_fallback_enabled, obscura_fallback_allowed,
    obscura_fallback_allowed_for, BackendCapabilities, BrowserBackend,
    CHROME_PENDING_NAV_PROBE_GRACE, CHROME_THIN_PAGE_QUIET, CHROME_UNRESPONSIVE_PROBE_LIMIT,
    OBSCURA_ALLOW_FALLBACK_ENV, OBSCURA_DEPRECATION_EVENT,
};
pub use cloudflare::{detect_cloudflare, solve_cloudflare, CloudflareChallenge};
pub use init_script::{InitScript, InitScriptError, INIT_SCRIPT_CDP_METHOD};
pub use net_guard::{
    is_ad_domain_or_subdomain, AddressPolicy, DestinationResolver, GuardResolving, NetGuard,
    RelayLimits, RunningNetGuard, SystemResolver, MAX_CONCURRENT_CONNECTIONS, RELAY_IDLE_TIMEOUT,
    RELAY_MAX_LIFETIME,
};
pub use network::{
    NetworkRecord, UPSTREAM_MAX_BODY_BYTES, UPSTREAM_MAX_RECORDED_REQUESTS,
    UPSTREAM_MAX_TOTAL_BODY_BYTES,
};
pub use options::{
    parse_additional_args, AdditionalArgs, AdditionalArgsError, Geolocation,
    SUPPORTED_ADDITIONAL_ARGS, UNSUPPORTED_ADDITIONAL_ARGS,
};
pub use pre_extract::{
    extract_webmcp_forms, PerformedAction, PerformedActionKind, PreExtractOptions, WebMcpFormTool,
    WebMcpParam, DEFAULT_MAX_EXPAND_CLICKS, DEFAULT_MAX_SCROLL_STEPS,
    DEFAULT_MAX_UNFOLD_ACCORDIONS, DEFAULT_MAX_UNFOLD_DETAILS, DEFAULT_MAX_UNFOLD_EXPAND_CLICKS,
    DEFAULT_MAX_UNFOLD_TABS,
};
pub use proxy::{construct_proxy_dict, ProxyAuth, ProxyConfig, ProxyError, ProxySecret};
pub use sandbox::{
    check_sandbox_availability, chrome_no_sandbox_from_env, evaluate_sandbox_status,
    is_sandbox_launch_failure, parse_env_opt_in, SandboxCheck, CHROME_NO_SANDBOX_ENV,
    CHROME_SANDBOX_DISABLED_WARNING, CHROME_SANDBOX_HINT,
};
pub use settings::{
    auth_chrome_launch_args, fingerprint_for, host_matches_domain, is_tracker_url,
    is_waf_challenge_url, merge_feature_switches, navigator_languages_for_accept_language,
    upstream_launch_args, Fingerprint, PageSettings, SmartResourceFilter, DISABLED_RESOURCE_TYPES,
    DNS_OVER_HTTPS_FLAG, FINGERPRINTS, PLAYWRIGHT_HEADLESS_SWITCHES, PLAYWRIGHT_SWITCHES,
    TRACKER_BLOCKLIST_HOSTS, TRACKER_BLOCKLIST_HOST_PATHS, UPSTREAM_LAUNCH_ARGS, UPSTREAM_VIEWPORT,
    WAF_ALLOWLIST_HOSTS, WAF_ALLOWLIST_HOST_PATHS, WAF_ALLOWLIST_PATH_PREFIXES,
};
pub use state::{
    canonical_origin, parse_state, read_state_file, validate_state, write_state_file,
    BrowserOriginState, BrowserState, LocalStorageItem, MAX_LOCAL_STORAGE_ITEMS,
    MAX_LOCAL_STORAGE_NAME_BYTES, MAX_ORIGIN_BYTES, MAX_STATE_BYTES, MAX_STATE_COOKIES,
    MAX_STATE_ORIGINS,
};
pub use transport::{BrowserError, CdpEvent};
pub use waf::{
    detect_waf_body, has_aws_waf_challenge_markers, solve_waf_challenge, WafChallengeVendor,
    WafSolveStrategy,
};

pub(crate) use network::{
    classify_request, forget_detached_document, is_empty_response, redact_network_url,
    sanitized_api_body, sanitized_request_body, InFlightResource, NetworkCapture,
    MAX_NETWORK_BODY_BYTES,
};

use chromiumoxide_cdp::cdp::browser_protocol::{dom, target};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::time::sleep;
use transport::Connection;

mod block_page;
mod client;
mod cookies;
mod launch;
mod page;
mod profile;

pub use block_page::*;
pub use client::*;
pub use cookies::*;
pub use launch::*;
pub use page::*;
use profile::*;

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub chrome_path: PathBuf,
    pub headless: bool,
    /// Chromium command-line proxy URI (host:port or scheme://host:port).
    /// Chrome cannot carry credentials on this switch, so a proxy that needs
    /// them also sets [`Self::proxy_auth`].
    pub proxy: Option<String>,
    /// Credentials for [`Self::proxy`], supplied over CDP
    /// (`Fetch.authRequired` → `Fetch.continueWithAuth`) instead of the
    /// command line, where any process of this user could read them.
    pub proxy_auth: Option<ProxyAuth>,
    pub extra_args: Vec<String>,
    /// D-027 destination guard. When set, the browser is launched behind a
    /// loopback checking proxy that is its only egress, and a caller-supplied
    /// `proxy` is refused (it would resolve destinations itself).
    pub net_guard: Option<NetGuard>,
    /// Upstream `init_script`: a JavaScript file run in every new document
    /// before the document's own scripts.
    pub init_script: Option<InitScript>,
    /// Explicitly opt in to passing `--no-sandbox` to Chrome (off by default;
    /// see DECISIONS D-011 and Issue #148).
    pub no_sandbox: bool,
    /// Optional persistent Chromium profile directory (`--user-data-dir`).
    /// When set, [`BrowserClient::launch`] uses this directory directly instead
    /// of creating a `/tmp` throwaway profile, and sets `owned_profile: None`
    /// so [`BrowserClient`] never deletes it on shutdown or drop (Issue #122 §3.1, D-063).
    pub user_data_dir: Option<PathBuf>,
    /// Explicitly permit `--password-store=basic` when [`Self::user_data_dir`]
    /// is set. Defaults to `false` so persistent auth profiles use the OS
    /// keyring unless the caller opts in (Issue #122 §3.1, D-063).
    pub allow_plain_store: bool,
}

impl LaunchOptions {
    pub fn new(chrome_path: impl Into<PathBuf>) -> Self {
        Self {
            chrome_path: chrome_path.into(),
            headless: true,
            proxy: None,
            proxy_auth: None,
            extra_args: Vec::new(),
            net_guard: None,
            init_script: None,
            no_sandbox: false,
            user_data_dir: None,
            allow_plain_store: false,
        }
    }
}

/// Set to `1` to see the window of a headed browser on the desktop.
pub const SHOW_BROWSER_ENV: &str = "RUSTSCRAPLING_SHOW_BROWSER";

/// Whether a launch keeps its window off the desktop. The headed tier exists
/// for sites that turn headless Chrome away, not for someone to watch: agents
/// start it on their own, and a window that takes the focus interrupts the
/// person at the machine. Chrome without `--headless` on the headless Ozone
/// platform is the same headed browser drawing to no display, so it also runs
/// where there is none. Linux only: other systems have no such platform.
fn offscreen(headless: bool, show: Option<&std::ffi::OsStr>) -> bool {
    cfg!(target_os = "linux") && !headless && show.is_none_or(|value| value != "1")
}

/// Chromium background-subsystem diet switches applied by default to cut
/// cold-launch latency and Peak RSS while preserving 100% stealth parity
/// (never adding bot-flagged switches such as `--disable-web-security` or
/// `--enable-automation`, and never weakening sandbox or `headless=new`).
pub const CHROME_DIET_BASE_FLAGS: &[&str] = &[
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-domain-reliability",
    "--disable-sync",
    "--metrics-recording-only",
    "--mute-audio",
    "--disable-extensions",
    "--disable-hang-monitor",
    "--disable-client-side-phishing-detection",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
];

/// Default renderer process cap to bound multi-process Peak RSS without
/// breaking OOPIF/Turnstile iframes (callers may override via `extra_args`).
pub const CHROME_DEFAULT_RENDERER_PROCESS_LIMIT: &str = "--renderer-process-limit=2";

#[inline]
fn is_chrome_diet_base_flag(arg: &str) -> bool {
    matches!(
        arg,
        "--no-first-run"
            | "--no-default-browser-check"
            | "--disable-background-networking"
            | "--disable-component-update"
            | "--disable-default-apps"
            | "--disable-domain-reliability"
            | "--disable-sync"
            | "--metrics-recording-only"
            | "--mute-audio"
            | "--disable-extensions"
            | "--disable-hang-monitor"
            | "--disable-client-side-phishing-detection"
            | "--disable-popup-blocking"
            | "--disable-prompt-on-repost"
            | "about:blank"
    )
}

/// Build the Chromium command-line arguments for a [`LaunchOptions`] launch
/// (excluding destination-guard switches appended right after). `--no-sandbox`
/// is never added unless `options.no_sandbox` is explicitly `true` (D-011).
///
/// When `options.user_data_dir` is `Some(dir)`, `dir` is used directly as
/// `--user-data-dir`, throwaway keychain bypass flags (`--use-mock-keychain`,
/// `--disable-cookie-encryption`) are stripped, and `--password-store=basic` is
/// filtered out unless `options.allow_plain_store` is explicitly `true` (D-063).
pub fn chrome_launch_args(options: &LaunchOptions, profile: &Path) -> Vec<String> {
    let effective_profile = options.user_data_dir.as_deref().unwrap_or(profile);
    let persistent = options.user_data_dir.is_some();
    let merged_extra = merge_feature_switches(&options.extra_args);
    let mut args = Vec::with_capacity(CHROME_DIET_BASE_FLAGS.len() + 10 + merged_extra.len());
    args.push(format!("--user-data-dir={}", effective_profile.display()));
    args.push("--remote-debugging-port=0".to_owned());
    for &flag in CHROME_DIET_BASE_FLAGS {
        args.push(flag.to_owned());
    }
    args.push(window_size_switch().to_owned());
    args.push("about:blank".to_owned());
    if options.headless {
        args.push("--headless=new".to_owned());
    }
    if let Some(proxy) = &options.proxy {
        args.push(format!("--proxy-server={proxy}"));
    }
    let mut has_blink_automation = false;
    let mut has_no_sandbox = false;
    let mut has_renderer_limit = false;
    let mut has_password_store = false;
    let mut has_mock_keychain = false;
    for arg in merged_extra {
        if arg == "--enable-automation" {
            continue;
        }
        if is_chrome_diet_base_flag(&arg) || (options.headless && arg == "--headless=new") {
            continue;
        }
        if persistent {
            if settings::is_throwaway_keychain_flag(&arg) {
                continue;
            }
            if !options.allow_plain_store && settings::is_plain_password_store_flag(&arg) {
                continue;
            }
        }
        if arg == "--no-sandbox" {
            has_no_sandbox = true;
        } else if arg.starts_with("--renderer-process-limit=") {
            has_renderer_limit = true;
        } else if arg.starts_with("--password-store=") {
            has_password_store = true;
        } else if arg == "--use-mock-keychain" {
            has_mock_keychain = true;
        }
        if let Some(rest) = arg.strip_prefix("--disable-blink-features=") {
            has_blink_automation = true;
            if rest.split(',').any(|f| f.trim() == "AutomationControlled") {
                args.push(arg);
            } else {
                let mut merged = String::with_capacity(arg.len() + ",AutomationControlled".len());
                merged.push_str(&arg);
                if !rest.is_empty() {
                    merged.push(',');
                }
                merged.push_str("AutomationControlled");
                args.push(merged);
            }
            continue;
        }
        args.push(arg);
    }
    if !has_renderer_limit {
        args.push(CHROME_DEFAULT_RENDERER_PROCESS_LIMIT.to_owned());
    }
    if !persistent {
        if !has_password_store {
            args.push("--password-store=basic".to_owned());
        }
        if !has_mock_keychain {
            args.push("--use-mock-keychain".to_owned());
        }
    }
    if !has_blink_automation {
        args.push("--disable-blink-features=AutomationControlled".to_owned());
    }
    if options.no_sandbox && !has_no_sandbox {
        args.push("--no-sandbox".to_owned());
    }
    args
}

/// Options for launching an Obscura (`obscura serve`) CDP server.
#[derive(Debug, Clone)]
pub struct ObscuraOptions {
    pub obscura_path: PathBuf,
    /// Passed to `obscura serve --proxy`.
    pub proxy: Option<String>,
    /// `--stealth`: consistent fingerprint, plus TLS impersonation and
    /// tracker blocking when Obscura was built with the `stealth` feature.
    pub stealth: bool,
    /// `--allow-private-network`: Obscura blocks loopback and private
    /// destinations by default (SSRF guard). The launch paths here fetch
    /// deterministic localhost fixtures, and Chrome — the fallback browser —
    /// does not block them either, so parity requires allowing them. Callers
    /// that need Obscura's stricter default can turn this off.
    pub allow_private_network: bool,
    /// D-027 destination guard: `obscura serve --proxy` points at the guard's
    /// loopback proxy, and `--allow-private-network` is implied because the
    /// proxy itself is loopback (a caller-supplied `proxy` is refused).
    pub net_guard: Option<NetGuard>,
    /// Upstream `init_script`. Obscura v0.2.7 implements the same CDP command
    /// Chrome does (`addScriptToEvaluateOnNewDocument`), so the script is
    /// registered per page here too, never silently dropped.
    pub init_script: Option<InitScript>,
}

impl ObscuraOptions {
    pub fn new(obscura_path: impl Into<PathBuf>) -> Self {
        Self {
            obscura_path: obscura_path.into(),
            proxy: None,
            stealth: true,
            allow_private_network: true,
            net_guard: None,
            init_script: None,
        }
    }
}

/// Options for launching a user-installed Lightpanda (`lightpanda serve`) as a
/// separate process. It is AGPL-3.0: RustScrapling only talks CDP to it and
/// never bundles, links or downloads it.
#[derive(Debug, Clone)]
pub struct LightpandaOptions {
    pub lightpanda_path: PathBuf,
    /// Passed to `lightpanda serve --http-proxy`.
    pub proxy: Option<String>,
    /// D-027 destination guard, passed as the HTTP proxy (a caller-supplied
    /// `proxy` is refused).
    pub net_guard: Option<NetGuard>,
    pub init_script: Option<InitScript>,
}

impl LightpandaOptions {
    pub fn new(lightpanda_path: impl Into<PathBuf>) -> Self {
        Self {
            lightpanda_path: lightpanda_path.into(),
            proxy: None,
            net_guard: None,
            init_script: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BrowserGetOptions {
    pub navigation_timeout: Duration,
    pub capture_network: bool,
    /// Whether [`BrowserClient::get`] fetches textual XHR/Fetch response and
    /// request bodies over CDP after navigation. Callers that only need the
    /// final document status and headers can disable this to avoid extra CDP
    /// round-trips on ad-heavy pages.
    pub capture_network_bodies: bool,
    /// Applied once when the reusable default page is created (upstream
    /// session settings such as the headless UA fix and 1920x1080 viewport).
    pub settings: Option<PageSettings>,
    /// Navigation referrer (upstream `google_search` uses Google's).
    pub referrer: Option<String>,
    /// Upstream `max_recorded_requests`: how many network responses the page
    /// keeps while `record_requests`/`capture_network` is on.
    pub max_recorded_requests: usize,
    /// What to wait for after the load (and after a Cloudflare solve) before
    /// the page is read: upstream `network_idle`, `wait` and `wait_selector`.
    pub wait: PageWait,
    /// Opt-in WAF-safe resource and tracker filter for this navigation.
    /// Defaults to disabled to preserve upstream parity.
    pub resource_filter: SmartResourceFilter,
    /// Bounded pre-extraction interaction pass (consent banner dismissal,
    /// in-page prose expand buttons, and lazy-load scrolling; #133).
    pub pre_extract: PreExtractOptions,
}

/// Upstream's post-load waits, applied on the page that was navigated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageWait {
    pub network_idle: bool,
    pub wait_ms: Option<u64>,
    pub wait_selector: Option<String>,
}

impl PageWait {
    /// Whether the caller asked for any wait.
    pub fn is_requested(&self) -> bool {
        self.network_idle || self.wait_ms.is_some() || self.wait_selector.is_some()
    }
}

/// Network-idle budget: polling or analytics can keep a page busy forever,
/// so the wait gives up and the page is read as it is.
const NETWORK_IDLE_WAIT_MS: f64 = 8_000.0;
/// A page whose main region has fewer visible characters than this after the
/// load is still rendering (a JavaScript shell); it is given time to render
/// unasked (#38).
const THIN_PAGE_TEXT: u64 = 120;
/// How long a thin page is given to render, and how often it is checked.
const CONTENT_WAIT_MS: u64 = 8_000;
const CONTENT_POLL: Duration = Duration::from_millis(300);
/// Poll cadence and quiet threshold after a solved Cloudflare challenge.
/// `SOLVED_PAGE_QUIET` stays above 1 s so delayed fetches started shortly
/// after load are still observed, while ending quickly on static short pages.
const SOLVED_CONTENT_POLL: Duration = Duration::from_millis(100);
const SOLVED_PAGE_QUIET: Duration = Duration::from_millis(1_200);

impl Default for BrowserGetOptions {
    fn default() -> Self {
        Self {
            navigation_timeout: Duration::from_secs(15),
            capture_network: true,
            capture_network_bodies: true,
            settings: None,
            referrer: None,
            max_recorded_requests: UPSTREAM_MAX_RECORDED_REQUESTS,
            wait: PageWait::default(),
            resource_filter: SmartResourceFilter::default(),
            pre_extract: PreExtractOptions::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    CloudflareChallenge,
    Captcha,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserResponse {
    /// File and data URLs have no HTTP status. Network capture may be disabled.
    pub status: Option<u16>,
    pub final_url: String,
    pub body: String,
    pub headers: BTreeMap<String, String>,
    pub blocked: Option<BlockKind>,
    pub network: Vec<NetworkRecord>,
    /// Pre-extraction interactions performed before DOM capture (#133).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<PerformedAction>,
    /// Uncaught JS exceptions captured passively via `Runtime.exceptionThrown`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub js_exceptions: Vec<String>,
}

/// Last observed top-level document response from CDP network events, retained
/// even when navigation or DOM reading drops mid-response (#149).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObservedDocument {
    pub url: String,
    pub status: Option<u16>,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub failed: Option<String>,
}

const MAX_SCREENSHOT_BASE64_BYTES: usize = 8 * 1024 * 1024;

/// Budget for one local-document navigation. The page is served from memory,
/// so this only covers a stalled browser, not a slow site.
const LOCAL_DOCUMENT_TIMEOUT: Duration = Duration::from_secs(20);

/// Origins this browser committed, in visit order.
///
/// Upstream `storage_state` walks `context._origins`, which accumulates every
/// origin any page navigated to; a tab only shows one origin, so the record is
/// what lets [`BrowserClient::save_state`] write the others.
struct OriginTracker {
    origins: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl OriginTracker {
    fn spawn(connection: &Arc<Connection>) -> Self {
        let origins = Arc::new(Mutex::new(Vec::new()));
        let recorded = origins.clone();
        let mut events = connection.subscribe();
        let task = tokio::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                if event.method != "Page.frameNavigated" {
                    continue;
                }
                if event.params.pointer("/frame/parentId").is_some()
                    || event.params.get("frame").is_none()
                {
                    continue;
                }
                let Some(url) = event.params.pointer("/frame/url").and_then(Value::as_str) else {
                    continue;
                };
                let Ok(parsed) = url::Url::parse(url) else {
                    continue;
                };
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    continue;
                }
                let origin = parsed.origin().ascii_serialization();
                let mut origins = recorded.lock().await;
                if origins.len() < MAX_STATE_ORIGINS && !origins.contains(&origin) {
                    origins.push(origin);
                }
            }
        });
        Self { origins, task }
    }
}

/// Budget of the DOM read behind `last_observed_document`.
const LAST_SOURCE_TIMEOUT: Duration = Duration::from_millis(250);

/// Bounds the navigation of [`BrowserPage::park`]. Only the next fetch on the
/// same tab waits for it.
const PARK_TIMEOUT: Duration = Duration::from_millis(500);

/// The default tab, held for one fetch. However the fetch ends (a cancelled
/// future included), dropping the lease parks the tab on a background task
/// that keeps the tab's lock: the caller gets its result at once, and the next
/// fetch starts after the tab has settled on `about:blank` (D-066).
struct DefaultPageLease {
    page: Option<tokio::sync::OwnedMutexGuard<Option<BrowserPage>>>,
    failed: bool,
    /// [`BrowserClient::unresponsive`], set when the tab cannot be parked.
    unresponsive: Arc<AtomicBool>,
}

impl Drop for DefaultPageLease {
    fn drop(&mut self) {
        let Some(page) = self.page.take().filter(|page| page.is_some()) else {
            return;
        };
        let failed = self.failed;
        let unresponsive = Arc::clone(&self.unresponsive);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Some(tab) = page.as_ref() {
                    if !tab.park(failed).await {
                        unresponsive.store(true, Ordering::Release);
                    }
                }
            });
        }
    }
}

mod content_wait;
use content_wait::{
    page_activity_snapshot, should_stop_embedded_turnstile_wait, MAX_ACTIVE_CONTENT_WAIT_MS,
};

fn remaining_until(deadline: tokio::time::Instant) -> Duration {
    deadline.saturating_duration_since(tokio::time::Instant::now())
}

/// Pure decision function for whether to keep waiting past the base 8 s window (#98).
/// Always keeps the full base `CONTENT_WAIT_MS` window for Obscura (D-048), then extends
/// up to `MAX_ACTIVE_CONTENT_WAIT_MS` only while in-flight requests or recent DOM/text
/// activity remain (without monkey-patching `setTimeout`).
#[cfg(test)]
pub(crate) fn should_extend_wait(elapsed: Duration, in_flight: bool, quiet: Duration) -> bool {
    BrowserBackend::Obscura
        .capabilities()
        .should_extend_content_wait(Some(0), elapsed, in_flight, quiet)
}

/// Apply the caller's post-load waits on the navigated page. Without any, a
/// page whose main region is still empty is polled until its content appears
/// (bounded), so a single-page app is read after it rendered (#38).
///
/// `after_solve` marks a page Chrome reached by solving a Cloudflare
/// challenge. Such a page is often short by nature ("you passed"), and Chrome
/// reports every request, so the wait also ends once the page has been still
/// for [`SOLVED_PAGE_QUIET`]. Obscura reports idle before an app's data
/// request lands (D-048), so its pages keep the full wait.
async fn wait_after_load(
    page: &BrowserPage,
    wait: &PageWait,
    after_solve: bool,
    deadline: tokio::time::Instant,
) -> Result<(), BrowserError> {
    if wait.network_idle {
        // Best effort, as upstream: a page that never goes idle is still read.
        let remaining_ms = remaining_until(deadline).as_secs_f64() * 1000.0;
        if remaining_ms > 0.0 {
            let _ = page
                .run_actions(
                    &[BrowserAction::WaitLoad {
                        state: LoadState::NetworkIdle,
                        timeout_ms: NETWORK_IDLE_WAIT_MS.min(remaining_ms),
                    }],
                    false,
                )
                .await;
        }
    } else if !wait.is_requested() {
        let initial = page_activity_snapshot(page).await;
        if initial.text.is_none_or(|len| len < THIN_PAGE_TEXT) {
            let initial_challenge = if after_solve {
                None
            } else {
                cloudflare::detect_cloudflare(&page.source_with_shadow(false).await?)
            };
            let is_interstitial = matches!(
                initial_challenge,
                Some(challenge) if challenge != cloudflare::CloudflareChallenge::Embedded
            );
            let embedded_turnstile =
                initial_challenge == Some(cloudflare::CloudflareChallenge::Embedded);
            if !is_interstitial {
                // Wait for the content itself rather than for the network: Obscura
                // reports idle before an app's data request lands, and a page's
                // navigation text alone made the whole body look rendered (note.com).
                let started = tokio::time::Instant::now();
                let max_deadline =
                    (started + Duration::from_millis(MAX_ACTIVE_CONTENT_WAIT_MS)).min(deadline);
                let mut stillness = Stillness::new(page, initial.text).await;
                let mut last_nodes = initial.nodes;
                let mut logged_extension: Option<&'static str> = None;
                let poll = if after_solve {
                    SOLVED_CONTENT_POLL
                } else if page.capabilities().thin_page_quiet_exit.is_some() {
                    content_wait::CHROME_CONTENT_POLL
                } else {
                    CONTENT_POLL
                };
                while tokio::time::Instant::now() < max_deadline {
                    sleep(poll.min(remaining_until(max_deadline))).await;
                    if page.is_main_navigating() {
                        stillness.mark_active();
                        if started.elapsed() >= Duration::from_millis(CONTENT_WAIT_MS)
                            && logged_extension != Some("navigation")
                        {
                            logged_extension = Some("navigation");
                            transport::trace(format_args!(
                                "content_wait extended past {}ms reason=navigation",
                                CONTENT_WAIT_MS
                            ));
                        }
                        continue;
                    }
                    let snap = page_activity_snapshot(page).await;
                    if snap.text.is_some_and(|len| len >= THIN_PAGE_TEXT) {
                        break;
                    }
                    if snap.nodes != last_nodes {
                        last_nodes = snap.nodes;
                        stillness.mark_active();
                    }
                    let quiet = stillness.still_for(snap.text);
                    let in_flight = stillness.is_in_flight();
                    if after_solve && quiet >= SOLVED_PAGE_QUIET {
                        break;
                    }
                    if should_stop_embedded_turnstile_wait(
                        embedded_turnstile,
                        snap.text,
                        in_flight,
                        quiet,
                    ) {
                        transport::trace(format_args!(
                            "content_wait stopped early reason=embedded_turnstile_quiet elapsed={}ms quiet={}ms",
                            started.elapsed().as_millis(),
                            quiet.as_millis()
                        ));
                        break;
                    }
                    let elapsed = started.elapsed();
                    let caps = page.capabilities();
                    if !caps.should_extend_content_wait(snap.text, elapsed, in_flight, quiet) {
                        break;
                    }
                    if let Some(reason) =
                        caps.content_wait_extension_reason(elapsed, in_flight, quiet)
                    {
                        if logged_extension != Some(reason) {
                            logged_extension = Some(reason);
                            transport::trace(format_args!(
                                "content_wait extended past {}ms elapsed={}ms reason={reason}",
                                CONTENT_WAIT_MS,
                                elapsed.as_millis()
                            ));
                        }
                    }
                }
            }
        }
    }
    if let Some(selector) = &wait.wait_selector {
        let remaining = remaining_until(deadline);
        if remaining.is_zero() {
            return Err(BrowserError::Timeout(format!(
                "waiting for selector `{selector}`: deadline exceeded"
            )));
        }
        page.run_actions(
            &[BrowserAction::WaitElement {
                target: selector.clone(),
                state: ElementState::Visible,
                timeout_ms: remaining.as_secs_f64() * 1000.0,
            }],
            false,
        )
        .await
        .map_err(|error| {
            BrowserError::Timeout(format!("waiting for selector `{selector}`: {error}"))
        })?;
    }
    if let Some(milliseconds) = wait.wait_ms.filter(|&ms| ms > 0) {
        let remaining = remaining_until(deadline);
        if !remaining.is_zero() {
            sleep(Duration::from_millis(milliseconds).min(remaining)).await;
        }
    }
    Ok(())
}

/// Tracks how long a page has been still: no data-bearing request
/// (`Document`/`XHR`/`Fetch`/`EventSource`), `Script`, or `Stylesheet` in
/// flight, no navigation, and no change in the main text.
struct Stillness<'a> {
    events: tokio::sync::MutexGuard<'a, tokio::sync::broadcast::Receiver<CdpEvent>>,
    session_id: &'a str,
    in_flight: HashMap<String, InFlightResource>,
    text: Option<u64>,
    quiet: Duration,
    last_tick: tokio::time::Instant,
}

impl<'a> Stillness<'a> {
    async fn new(page: &'a BrowserPage, initial_text: Option<u64>) -> Self {
        let mut events = page.events.lock().await;
        while events.try_recv().is_ok() {}
        let mut in_flight = if page.network_enabled {
            page.wait_network_caught_up(Duration::from_millis(50)).await;
            page.snapshot_in_flight().await
        } else {
            HashMap::new()
        };
        for resource in in_flight.values_mut() {
            if let InFlightResource::Script { blocking, .. } = resource {
                *blocking = true;
            }
        }
        Self {
            events,
            session_id: &page.session_id,
            in_flight,
            text: initial_text,
            quiet: Duration::ZERO,
            last_tick: tokio::time::Instant::now(),
        }
    }

    fn is_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    fn mark_active(&mut self) {
        self.quiet = Duration::ZERO;
        self.last_tick = tokio::time::Instant::now();
    }

    /// How long the page has been still, given the main text just measured.
    /// `None` means main text could not be read (e.g. execution context torn
    /// down during navigation) and is treated as active rather than rendered.
    fn still_for(&mut self, text: Option<u64>) -> Duration {
        let mut moved = match text {
            Some(len) => {
                let changed = self.text != Some(len);
                self.text = Some(len);
                changed
            }
            None => true,
        };
        let was_in_flight = !self.in_flight.is_empty();
        loop {
            match self.events.try_recv() {
                Ok(event) if event.session_id.as_deref() == Some(self.session_id) => {
                    let id = event.params.get("requestId").and_then(Value::as_str);
                    match (event.method.as_str(), id) {
                        ("Network.requestWillBeSent", Some(id)) => {
                            if let Some(resource) = classify_request(&event.params) {
                                self.in_flight.insert(id.to_owned(), resource);
                            }
                        }
                        ("Network.responseReceived", Some(id)) => {
                            let empty = is_empty_response(&event.params);
                            if let Some(slot) = self.in_flight.get_mut(id) {
                                match slot {
                                    InFlightResource::Data { empty: flag, .. }
                                    | InFlightResource::Script { empty: flag, .. } => *flag = empty,
                                    InFlightResource::Stylesheet => {}
                                }
                            } else if matches!(
                                classify_request(&event.params),
                                Some(InFlightResource::Data { .. })
                            ) && !empty
                            {
                                moved = true;
                            }
                        }
                        ("Network.loadingFinished", Some(id)) => {
                            if let Some(resource) = self.in_flight.remove(id) {
                                let encoded = event
                                    .params
                                    .get("encodedDataLength")
                                    .and_then(Value::as_f64);
                                match resource {
                                    InFlightResource::Data { empty, .. } => {
                                        if !empty && encoded != Some(0.0) {
                                            moved = true;
                                        }
                                    }
                                    InFlightResource::Script { empty, blocking } => {
                                        if blocking && !empty && encoded != Some(0.0) {
                                            moved = true;
                                        }
                                    }
                                    InFlightResource::Stylesheet => {}
                                }
                            }
                        }
                        ("Network.loadingFailed", Some(id)) => {
                            self.in_flight.remove(id);
                        }
                        ("Page.frameDetached", _) => {
                            forget_detached_document(&mut self.in_flight, &event.params);
                        }
                        ("Page.frameStartedNavigating" | "Page.frameNavigated", _) => {
                            moved = true;
                        }
                        _ => {}
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => moved = true,
                Err(_) => break,
            }
        }
        let now = tokio::time::Instant::now();
        let dt = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        for resource in self.in_flight.values_mut() {
            if let InFlightResource::Script { blocking, .. } = resource {
                *blocking = true;
            }
        }
        if moved {
            self.quiet = Duration::ZERO;
        }
        if text.is_none() || !self.in_flight.is_empty() {
            return Duration::ZERO;
        }
        if !moved && !was_in_flight {
            self.quiet += dt;
        }
        self.quiet
    }
}

/// Validate a CDP websocket endpoint (see [`BrowserClient::connect`]).
pub fn check_cdp_endpoint(endpoint: &str, allowed_hosts: Option<&str>) -> Result<(), BrowserError> {
    let invalid = |message: &str| Err(BrowserError::InvalidArgument(message.to_owned()));
    if endpoint
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return invalid("cdp_url must not contain whitespace or control characters");
    }
    let Ok(url) = url::Url::parse(endpoint) else {
        return invalid("cdp_url must be a ws:// or wss:// URL");
    };
    if !matches!(url.scheme(), "ws" | "wss") {
        return invalid("cdp_url must be a ws:// or wss:// URL");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return invalid("cdp_url must not embed credentials");
    }
    let host = match url.host() {
        Some(url::Host::Domain(name)) => name.to_ascii_lowercase(),
        Some(url::Host::Ipv4(address)) if address.is_loopback() => return Ok(()),
        Some(url::Host::Ipv6(address)) if address.is_loopback() => return Ok(()),
        Some(url::Host::Ipv4(address)) => address.to_string(),
        Some(url::Host::Ipv6(address)) => address.to_string(),
        None => return invalid("cdp_url needs a host"),
    };
    if host == "localhost" {
        return Ok(());
    }
    let allowed = allowed_hosts.unwrap_or_default().split(',').any(|entry| {
        let entry = entry.trim().trim_start_matches('[').trim_end_matches(']');
        !entry.is_empty() && entry.eq_ignore_ascii_case(&host)
    });
    if allowed {
        Ok(())
    } else {
        invalid(&format!(
            "cdp_url host {host} is not loopback; add it to RUSTSCRAPLING_CDP_ALLOWED_HOSTS to allow it"
        ))
    }
}

/// First `document.readyState` probe after the document committed. A browser
/// that emits lifecycle `load` does so well inside this window, so the normal
/// path never pays for a probe.
const READY_LOAD_GRACE: Duration = Duration::from_millis(750);

/// Spacing between readiness probes while the main-frame `load` is missing.
const READY_POLL_INTERVAL: Duration = Duration::from_millis(400);

/// Slack after the caller's navigation deadline before the transport gives up
/// on the command itself. The caller's deadline stays authoritative; this only
/// stops the transport's fixed 20 s from cutting a longer configured budget.
const NAVIGATION_COMMAND_GRACE: Duration = Duration::from_secs(5);

fn navigation_command_budget(navigation_timeout: Duration) -> Duration {
    navigation_timeout.saturating_add(NAVIGATION_COMMAND_GRACE)
}

/// True when a DOM command named a node from a document that has since been
/// replaced. Only this specific race is retried; other protocol errors are
/// returned unchanged.
fn is_stale_node_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("could not find node with given id")
        || lower.contains("no node with given id")
        || lower.contains("node with given id does not belong to the document")
}

#[doc(hidden)]
pub mod nav_ready;

#[doc(hidden)]
pub mod bench_support {
    use crate::{actions, network, settings, transport, CdpCookie, CdpEvent};
    use serde_json::Value;

    pub fn build_playwright_bootstrap(frame_seq: u64) -> std::borrow::Cow<'static, str> {
        actions::build_playwright_bootstrap(frame_seq)
    }

    pub fn build_ua_override_params(
        agent: &str,
        accept_language: Option<&str>,
        own_metadata: bool,
    ) -> Value {
        settings::build_ua_override_params(agent, accept_language, own_metadata)
    }

    pub fn is_unused_event_text(text: &str) -> bool {
        transport::is_unused_event_text(text)
    }

    pub fn format_cdp_command_raw_params(
        id: u64,
        method: &str,
        params_json: &str,
        session_id: Option<&str>,
    ) -> String {
        transport::format_cdp_command_raw_params(id, method, params_json, session_id)
    }

    pub fn format_init_script_command(
        id: u64,
        script: &crate::InitScript,
        session_id: Option<&str>,
    ) -> String {
        transport::format_cdp_command_raw_params(
            id,
            crate::INIT_SCRIPT_CDP_METHOD,
            script.cdp_params_json(),
            session_id,
        )
    }

    pub fn format_isolated_eval_command(
        id: u64,
        expression: &str,
        context_id: i64,
        session_id: Option<&str>,
    ) -> String {
        #[derive(serde::Serialize)]
        struct IsolatedEval<'a> {
            expression: &'a str,
            #[serde(rename = "contextId")]
            context_id: i64,
            #[serde(rename = "returnByValue")]
            return_by_value: bool,
            #[serde(rename = "awaitPromise")]
            await_promise: bool,
        }
        transport::format_cdp_command_params(
            id,
            "Runtime.evaluate",
            &IsolatedEval {
                expression,
                context_id,
                return_by_value: true,
                await_promise: false,
            },
            session_id,
        )
        .unwrap_or_default()
    }

    pub fn parse_cdp_cookie(raw: &Value) -> Option<CdpCookie> {
        crate::parse_cdp_cookie(raw)
    }

    pub fn playwright_cookie(raw: &Value) -> Value {
        crate::playwright_cookie(raw)
    }

    #[derive(Default)]
    pub struct NetworkCaptureBench {
        inner: network::NetworkCapture,
    }

    impl NetworkCaptureBench {
        pub fn observe(&mut self, event: &CdpEvent) {
            self.inner.observe(event);
        }

        pub fn record_count(&self) -> usize {
            self.inner.records.len()
        }

        pub fn document_count(&self) -> usize {
            self.inner.documents.len()
        }

        pub fn clear(&mut self) {
            self.inner.clear();
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod launch_diet_tests {
    use super::*;

    #[test]
    fn chrome_launch_args_applies_memory_diet_flags_without_duplicates_or_stealth_regressions() {
        let mut options = LaunchOptions::new("/usr/bin/chromium");
        options.extra_args = upstream_launch_args(true);
        let args = chrome_launch_args(&options, Path::new("/tmp/ephemeral-diet"));

        for &flag in CHROME_DIET_BASE_FLAGS {
            assert_eq!(
                args.iter().filter(|a| a.as_str() == flag).count(),
                1,
                "expected diet flag {flag} exactly once"
            );
        }
        assert_eq!(
            args.iter()
                .filter(|a| a.as_str() == CHROME_DEFAULT_RENDERER_PROCESS_LIMIT)
                .count(),
            1
        );
        assert!(args.iter().any(|a| a == "--password-store=basic"));
        assert!(args.iter().any(|a| a == "--use-mock-keychain"));
        assert!(args.iter().any(|a| a == "--headless=new"));
        assert!(args
            .iter()
            .any(|a| a.starts_with("--disable-blink-features=")
                && a.contains("AutomationControlled")));
        // Never add bot-flagged or sandbox-weakening switches by default.
        assert!(!args.iter().any(|a| a == "--disable-web-security"));
        assert!(!args.iter().any(|a| a == "--enable-automation"));
        assert!(!args.iter().any(|a| a == "--no-sandbox"));

        // Caller-provided --renderer-process-limit overrides the default cleanly.
        let mut custom = LaunchOptions::new("/usr/bin/chromium");
        custom.extra_args = vec!["--renderer-process-limit=4".to_owned()];
        let custom_args = chrome_launch_args(&custom, Path::new("/tmp/ephemeral-custom"));
        assert_eq!(
            custom_args
                .iter()
                .filter(|a| a.starts_with("--renderer-process-limit="))
                .count(),
            1
        );
        assert!(custom_args
            .iter()
            .any(|a| a == "--renderer-process-limit=4"));

        // Startup poll backoff starts at 5 ms and caps at 100 ms.
        assert_eq!(startup_poll_interval(0), Duration::from_millis(5));
        assert_eq!(startup_poll_interval(1), Duration::from_millis(10));
        assert_eq!(startup_poll_interval(5), Duration::from_millis(100));
        assert_eq!(startup_poll_interval(20), Duration::from_millis(100));
    }
}
