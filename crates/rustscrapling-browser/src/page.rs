//! One page: navigation, input, storage, network records and evaluation.

use super::*;

pub struct BrowserPage {
    pub(super) connection: Arc<Connection>,
    pub(super) backend: BrowserBackend,
    pub(super) target_id: String,
    pub(super) main_frame: String,
    pub(super) monitor: Arc<actions::PageMonitor>,
    pub(super) _monitor_guard: actions::MonitorGuard,
    /// Applies this page's User-Agent override to its out-of-process
    /// iframes as they attach (`BrowserPage::override_child_frames`).
    pub(super) child_overrides: std::sync::Mutex<Option<actions::MonitorGuard>>,
    pub(super) session_id: String,
    pub(super) events: Mutex<tokio::sync::broadcast::Receiver<CdpEvent>>,
    /// Fed by [`spawn_network_feed`] while the page lives, not when the page
    /// is read: a Cloudflare solve keeps a page busy for seconds, and a heavy
    /// page's events overflowed the broadcast buffer in between, losing the
    /// document response that carries the page's status (D-043).
    pub(super) network: Arc<Mutex<NetworkCapture>>,
    pub(super) network_feed: Option<NetworkFeed>,
    pub(super) network_enabled: bool,
}

/// The task that records this page's network events as they arrive.
pub(super) struct NetworkFeed {
    _guard: actions::MonitorGuard,
    /// Set when the feed has read every event the transport has delivered.
    caught_up: Arc<std::sync::atomic::AtomicBool>,
}

pub(super) fn spawn_network_feed(
    connection: &Arc<Connection>,
    session_id: String,
    capture: &Arc<Mutex<NetworkCapture>>,
) -> NetworkFeed {
    let mut events = connection.subscribe();
    let capture = Arc::clone(capture);
    let caught_up = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let flag = Arc::clone(&caught_up);
    let task = tokio::spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                // Events lost to an overflow cannot be replayed; the feed
                // keeps reading so the rest of the page is still recorded.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            };
            flag.store(false, Ordering::Release);
            if event.session_id.as_deref() == Some(session_id.as_str()) {
                capture.lock().await.observe(&event);
            }
            if events.is_empty() {
                flag.store(true, Ordering::Release);
            }
        }
    });
    NetworkFeed {
        _guard: actions::MonitorGuard(task.abort_handle()),
        caught_up,
    }
}

pub(super) struct StorageContext {
    pub(super) origin: String,
    pub(super) storage_key: String,
}

/// How much CDP interception one page has done.
///
/// `Fetch.enable` is only sent for a resource block (upstream
/// `disable_resources`) or for proxy credentials. Chrome refuses an empty
/// pattern list together with `handleAuthRequests` ("Can't specify empty
/// patterns with handleAuth set", measured in CI), so a credential makes the
/// domain pause every request and the page monitor continue it — the cost
/// Playwright pays too. `requests_paused` measures that cost, and
/// `auth_challenges`/`credentials_provided` prove the hook ran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InterceptionCounts {
    /// `Fetch.authRequired` events seen.
    pub auth_challenges: u64,
    /// Of those, the ones answered with the launch's proxy credentials.
    pub credentials_provided: u64,
    /// `Fetch.requestPaused` events seen.
    pub requests_paused: u64,
}

impl BrowserPage {
    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    pub(crate) fn is_main_navigating(&self) -> bool {
        self.monitor.lock().navigation.is_navigating()
    }

    pub(crate) async fn snapshot_in_flight(&self) -> HashMap<String, InFlightResource> {
        self.network.lock().await.in_flight.clone()
    }

    /// Drain uncaught JS exceptions captured via `Runtime.exceptionThrown`.
    pub async fn take_js_exceptions(&self) -> Vec<String> {
        let mut state = self.network.lock().await;
        std::mem::take(&mut state.js_exceptions)
    }

    pub(crate) fn main_loader_id(&self) -> Option<String> {
        self.monitor.lock().loader_id.clone()
    }

    pub(crate) fn monitored_url(&self) -> Option<String> {
        self.monitor.lock().navigated_url.clone()
    }

    pub(crate) fn applied_user_agent(&self) -> Option<String> {
        self.monitor.lock().applied_user_agent.clone()
    }

    pub(crate) fn monitor_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.monitor.changed.notified()
    }

    pub(crate) async fn wait_network_caught_up(&self, max_wait: Duration) {
        let Some(feed) = &self.network_feed else {
            return;
        };
        tokio::task::yield_now().await;
        let deadline = tokio::time::Instant::now() + max_wait;
        while !feed.caught_up.load(Ordering::Acquire) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    pub(crate) async fn latest_document_status(&self, url: &str) -> Option<u16> {
        let matching_url = redact_network_url(url);
        let state = self.network.lock().await;
        state
            .documents
            .iter()
            .rev()
            .find(|entry| entry.url == matching_url)
            .or_else(|| state.documents.back())
            .and_then(|entry| entry.status)
    }

    /// Inspect the most recent top-level document response captured by this
    /// page's network feed without draining it (#149).
    pub async fn last_observed_document(&self, url: &str) -> Option<ObservedDocument> {
        let matching_url = redact_network_url(url);
        self.wait_network_caught_up(Duration::from_millis(50)).await;
        for attempt in 0..2 {
            {
                let state = self.network.lock().await;
                let entry = state
                    .documents
                    .iter()
                    .rev()
                    .find(|entry| entry.url == matching_url)
                    .or_else(|| state.documents.back())
                    .or_else(|| {
                        state.records.iter().rev().find(|entry| {
                            entry.resource_type.as_deref() == Some("Document")
                                || entry.url == matching_url
                        })
                    });
                if let Some(entry) = entry {
                    return Some(ObservedDocument {
                        url: entry.url.clone(),
                        status: entry.status,
                        headers: entry.headers.clone(),
                        body: entry.body.clone(),
                        failed: entry.failed.clone(),
                    });
                }
            }
            if attempt == 0 {
                sleep(Duration::from_millis(5)).await;
                self.wait_network_caught_up(Duration::from_millis(20)).await;
            }
        }
        None
    }

    /// Interception counters for this page (D-027 measurement and the proxy
    /// auth regression test).
    pub fn interception_counts(&self) -> InterceptionCounts {
        let state = self.monitor.lock();
        InterceptionCounts {
            auth_challenges: state.auth_challenges,
            credentials_provided: state.credentials_provided,
            requests_paused: state.requests_paused,
        }
    }

    /// Answer proxy authentication challenges with `auth`
    /// (upstream Playwright's `proxy.username`/`password`).
    ///
    /// The credentials stay in this process: they reach Chrome only inside the
    /// `Fetch.continueWithAuth` response to a challenge the proxy itself sent.
    pub async fn enable_proxy_auth(&self, auth: ProxyAuth) -> Result<(), BrowserError> {
        self.monitor.lock().proxy_auth = Some(auth);
        self.sync_fetch_interception().await
    }

    /// One `Fetch.enable` for both interception users, so neither can reset
    /// the other's state: `Fetch.enable` replaces the pattern list and the
    /// `handleAuthRequests` flag wholesale, and `Fetch.disable` clears both.
    pub(crate) async fn sync_fetch_interception(&self) -> Result<(), BrowserError> {
        let (block, auth, local, was_enabled) = {
            let state = self.monitor.lock();
            (
                state.resource_filter.is_active(),
                state.proxy_auth.is_some(),
                state.local_documents,
                state.fetch_enabled,
            )
        };
        if !block && !auth && !local {
            if !was_enabled {
                return Ok(());
            }
            self.raw("Fetch.disable", json!({})).await?;
            self.monitor.lock().fetch_enabled = false;
            return Ok(());
        }
        // Chrome refuses an empty pattern list while `handleAuthRequests` is
        // set ("Can't specify empty patterns with handleAuth set"), so the
        // domain has to pause every request and the page monitor continues
        // each one; Playwright enables the same pattern for auth. The paused
        // requests are counted (`requests_paused`) rather than hidden.
        self.raw(
            "Fetch.enable",
            json!({
                "patterns": [{"urlPattern": "*", "requestStage": "Request"}],
                "handleAuthRequests": auth,
            }),
        )
        .await?;
        self.monitor.lock().fetch_enabled = true;
        Ok(())
    }

    pub(super) async fn raw(&self, method: &str, params: Value) -> Result<Value, BrowserError> {
        self.connection
            .send(method, params, Some(&self.session_id))
            .await
    }

    /// A command that may legitimately take longer than the transport default.
    /// `Page.navigate` is synchronous on some CDP servers (they resolve the
    /// document before replying), so the caller's navigation budget must reach
    /// the transport; a fixed 20 s cut would abort a 30 s navigation.
    pub(super) async fn raw_within(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, BrowserError> {
        self.connection
            .send_with_timeout(method, params, Some(&self.session_id), timeout)
            .await
    }

    /// Post-commit readiness probe with Runtime left disabled (D-007), for
    /// servers that report the commit but never emit the main frame's `load`
    /// or stall in `loading` while substantial content has already stabilized
    /// (#85). Accepts either a full [`nav_ready::NavProbe`] object or a bare
    /// `document.readyState` string.
    async fn probe_post_commit_readiness(
        &self,
        timeout: Duration,
    ) -> Option<Result<nav_ready::NavProbe, String>> {
        let value = self
            .raw_within(
                "Runtime.evaluate",
                json!({
                    "expression": nav_ready::PROBE_EXPRESSION,
                    "returnByValue": true,
                    "awaitPromise": false
                }),
                timeout,
            )
            .await
            .ok()?;
        if value.get("exceptionDetails").is_some() {
            return None;
        }
        if let Some(probe) = nav_ready::parse_nav_probe(&value) {
            return Some(Ok(probe));
        }
        value
            .pointer("/result/value")
            .and_then(Value::as_str)
            .map(|state| Err(state.to_owned()))
    }

    /// Navigate without injecting JavaScript or enabling Runtime.
    pub async fn navigate(
        &self,
        url: &str,
        navigation_timeout: Duration,
    ) -> Result<(), BrowserError> {
        self.navigate_with_referrer(url, navigation_timeout, None)
            .await
    }

    /// [`Self::navigate`] with an explicit `Referer` (upstream
    /// `google_search=True` uses `https://www.google.com/`).
    pub async fn navigate_with_referrer(
        &self,
        url: &str,
        navigation_timeout: Duration,
        referrer: Option<&str>,
    ) -> Result<(), BrowserError> {
        self.navigate_with_options(url, navigation_timeout, referrer, true, true)
            .await
    }

    pub(super) async fn navigate_with_options(
        &self,
        url: &str,
        navigation_timeout: Duration,
        referrer: Option<&str>,
        settle_after_load: bool,
        allow_early_ready: bool,
    ) -> Result<(), BrowserError> {
        let parsed =
            url::Url::parse(url).map_err(|e| BrowserError::InvalidArgument(e.to_string()))?;
        if !matches!(
            parsed.scheme(),
            "http" | "https" | "file" | "about" | "data"
        ) {
            return Err(BrowserError::InvalidArgument(
                "unsupported navigation URL scheme".into(),
            ));
        }
        // Upstream `StealthyFetcher.fetch` retries the whole navigation up to
        // `retries` (3) times when `page.goto` raises, so one timeout on the
        // load event is not the end of a fetch. A *load* timeout after the
        // document committed is the common cold-cache case (a tracker request
        // keeps the event pending); retrying once on the same tab lets the
        // cached navigation finish, which is what upstream's second attempt
        // does. Two attempts also stay inside the corpus' per-URL budget.
        let mut attempt = 0;
        loop {
            match self
                .navigate_once(
                    url,
                    navigation_timeout,
                    referrer,
                    settle_after_load,
                    allow_early_ready,
                )
                .await
            {
                Ok(()) => return Ok(()),
                Err(BrowserError::Timeout(command))
                    if command == "Page.loadEventFired" && attempt == 0 =>
                {
                    attempt += 1;
                    // Upstream `retry_delay` (1 s). Stop the stuck load first so
                    // the next Page.navigate is not rejected as ERR_ABORTED.
                    let _ = self.raw("Page.stopLoading", json!({})).await;
                    sleep(Duration::from_secs(1)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// One navigation attempt. Each attempt owns a fresh deadline for the
    /// command acknowledgment and the subsequent load events; otherwise a
    /// stalled Page.navigate can spend the transport's full fixed timeout
    /// before the configured navigation timeout even starts.
    async fn navigate_once(
        &self,
        url: &str,
        navigation_timeout: Duration,
        referrer: Option<&str>,
        settle_after_load: bool,
        allow_early_ready: bool,
    ) -> Result<(), BrowserError> {
        let deadline = tokio::time::Instant::now()
            .checked_add(navigation_timeout)
            .ok_or_else(|| BrowserError::InvalidArgument("navigation timeout too large".into()))?;
        let prior_url = {
            let prior = self.monitor.lock().navigated_url.take();
            let mut capture = self.network.lock().await;
            capture.clear();
            capture.navigation_url = Some(redact_network_url(url));
            prior
        };
        let mut receiver = self.events.lock().await;
        while receiver.try_recv().is_ok() {} // discard prior-page events
        let mut params = json!({ "url": url });
        if let Some(referrer) = referrer {
            // As Playwright does, send the referrer verbatim even on
            // HTTPS -> HTTP navigations.
            params["referrer"] = referrer.into();
            params["referrerPolicy"] = "unsafeUrl".into();
        }
        // A slow or synchronous Page.navigate (heavy pages like Reddit on some
        // CDP servers, #85) must not stop event consumption: an ad-heavy page
        // can emit more events than the broadcast buffer holds while the
        // command is pending, and the oldest one is the navigation's own
        // Document response. After a grace window, probe readiness via
        // Runtime.evaluate (Runtime.enable stays off, D-007) so a page
        // whose body is already rendered (D-048) returns early instead of
        // waiting out a 22-30 s synchronous Page.navigate stall.
        let result = match self
            .await_navigate_or_ready(
                url,
                params,
                navigation_timeout,
                deadline,
                prior_url.as_deref(),
                &mut receiver,
                allow_early_ready,
            )
            .await?
        {
            nav_ready::PendingNavOutcome::Acknowledged(value) => value,
            nav_ready::PendingNavOutcome::EarlyReady => return Ok(()),
        };
        if let Some(error) = result
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|error| !error.is_empty())
        {
            return Err(BrowserError::Protocol(error.into()));
        }
        // `Page.loadEventFired` carries no frame or loader identity. Matching
        // only `parentId` let the new tab's own about:blank commit (or a late
        // old-document load event) satisfy the wait, so the caller read a
        // half-parsed document and could miss the navigation's
        // Network.responseReceived. Correlate with the loader Page.navigate
        // reported: the commit is the frameNavigated whose loaderId matches.
        // An empty loader id means the document was served by a worker; it
        // cannot identify the commit, so fall back to the frame event.
        let expected_loader = result
            .get("loaderId")
            .and_then(Value::as_str)
            .filter(|loader| !loader.is_empty())
            .map(str::to_owned);
        let wait = async {
            let mut committed = false;
            let mut saw_lifecycle = false;
            // A bare load event after a lifecycle-enabled commit may come from
            // a subframe. Wait for the main frame's lifecycle "load"; if this
            // browser emits lifecycle events but no "load", accept the bare
            // event after a bounded grace so a minimal CDP server still works.
            let mut fallback: Option<tokio::time::Instant> = None;
            // A committed document whose main-frame `load` never arrives still
            // has a readable DOM once the parser ended (or once substantial
            // non-challenge text stabilizes while stuck in "loading", #85).
            // Readiness is polled from the commit onward (Runtime stays
            // disabled, D-007): "complete" ends the wait, "interactive" twice
            // confirms that deferred scripts have run, and stable substantial
            // text across consecutive "loading" probes exits early with a
            // best-effort Page.stopLoading. A thin or unparsed document stuck
            // in "loading" still times out at the caller's deadline.
            let mut ready_poll: Option<tokio::time::Instant> = None;
            let mut tracker = nav_ready::NavReadinessTracker::default();
            let capabilities = self.capabilities();
            let chrome_fast_exit = capabilities.fast_post_commit_readiness;
            let (ready_load_grace, ready_poll_interval) = capabilities.post_commit_probe_timing();
            loop {
                let received = {
                    let recv = receiver.recv();
                    tokio::pin!(recv);
                    let wake = match (fallback, ready_poll) {
                        (Some(grace), Some(poll)) => Some(grace.min(poll)),
                        (grace, poll) => grace.or(poll),
                    };
                    match wake {
                        Some(at) => tokio::select! {
                            result = &mut recv => Some(result),
                            _ = tokio::time::sleep_until(at) => None,
                        },
                        None => Some(recv.await),
                    }
                };
                let Some(received) = received else {
                    let now = tokio::time::Instant::now();
                    if ready_poll.is_some_and(|at| at <= now) {
                        let probe_budget = deadline
                            .saturating_duration_since(now)
                            .min(nav_ready::PENDING_NAV_PROBE_TIMEOUT);
                        let stable_loading_probes = if allow_early_ready {
                            nav_ready::STABLE_LOADING_PROBES
                        } else {
                            0
                        };
                        let readiness = match self.probe_post_commit_readiness(probe_budget).await {
                            Some(Ok(probe)) => {
                                if chrome_fast_exit && allow_early_ready {
                                    let in_flight = if self.network_enabled {
                                        !self.snapshot_in_flight().await.is_empty()
                                    } else {
                                        false
                                    };
                                    tracker.observe_chrome_fast_exit(
                                        &probe,
                                        url,
                                        prior_url.as_deref(),
                                        in_flight,
                                    )
                                } else {
                                    tracker.observe_post_commit(
                                        &probe,
                                        url,
                                        prior_url.as_deref(),
                                        stable_loading_probes,
                                    )
                                }
                            }
                            Some(Err(state)) => tracker.observe_ready_state_only(Some(&state)),
                            None => {
                                tracker.reset();
                                nav_ready::PostCommitReadiness::NotReady
                            }
                        };
                        match readiness {
                            nav_ready::PostCommitReadiness::ReadyState => return Ok(false),
                            nav_ready::PostCommitReadiness::StableLoading => return Ok(true),
                            nav_ready::PostCommitReadiness::NotReady => {
                                ready_poll =
                                    Some(tokio::time::Instant::now() + ready_poll_interval);
                                continue;
                            }
                        }
                    }
                    // The lifecycle grace expired: this server emits only the
                    // bare load event, which is its completion signal.
                    return Ok(false);
                };
                match received {
                    Ok(event) if event.session_id.as_deref() == Some(&self.session_id) => {
                        match event.method.as_str() {
                            "Page.frameNavigated" => {
                                let frame = event.params.get("frame");
                                let loader = frame
                                    .and_then(|frame| frame.get("loaderId"))
                                    .and_then(Value::as_str);
                                let same_loader = match (expected_loader.as_deref(), loader) {
                                    (Some(expected), Some(actual)) => expected == actual,
                                    // Browsers that omit loader ids (and mock
                                    // CDP servers) keep the old behaviour.
                                    _ => true,
                                };
                                if same_loader && event.params.pointer("/frame/parentId").is_none()
                                {
                                    committed = true;
                                    ready_poll.get_or_insert_with(|| {
                                        tokio::time::Instant::now() + ready_load_grace
                                    });
                                }
                            }
                            "Page.lifecycleEvent" => {
                                let frame = event.params.get("frameId").and_then(Value::as_str);
                                let loader = event.params.get("loaderId").and_then(Value::as_str);
                                let name = event
                                    .params
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default();
                                // Only the document we navigated to can report
                                // its load; a stale about:blank lifecycle event
                                // belongs to a different loader.
                                let same_loader = match (expected_loader.as_deref(), loader) {
                                    (Some(expected), Some(actual)) => expected == actual,
                                    _ => true,
                                };
                                if same_loader && frame == Some(self.main_frame.as_str()) {
                                    saw_lifecycle = true;
                                    // Some CDP servers report the navigation's
                                    // loader id on the lifecycle stream but a
                                    // different one on `frameNavigated`
                                    // (seen on a Cloudflare challenge page).
                                    // The loader-matched main-frame `commit`
                                    // is the commit just as much as the frame
                                    // event; without it the whole wait hung
                                    // until the deadline on such pages.
                                    if matches!(name, "commit" | "DOMContentLoaded") {
                                        committed = true;
                                        ready_poll.get_or_insert_with(|| {
                                            tokio::time::Instant::now() + ready_load_grace
                                        });
                                    }
                                    if committed && name == "load" {
                                        return Ok(false);
                                    }
                                }
                            }
                            "Page.navigatedWithinDocument" => return Ok(false),
                            "Page.loadEventFired" if committed => {
                                if !saw_lifecycle {
                                    return Ok(false);
                                }
                                fallback.get_or_insert_with(|| {
                                    tokio::time::Instant::now() + Duration::from_millis(300)
                                });
                            }
                            _ => {}
                        }
                    }
                    // The transport drops high-volume events it does not use
                    // (Network.dataReceived and *ExtraInfo), so a lag here
                    // means a genuinely overloaded tab. It cannot be replayed;
                    // the loader-matched commit above still bounds the wait.
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return Err(BrowserError::Disconnected),
                }
            }
        };
        let exited_early_loading = tokio::time::timeout_at(deadline, wait)
            .await
            .map_err(|_| BrowserError::Timeout("Page.loadEventFired".into()))??;
        if exited_early_loading {
            let _ = self
                .raw_within(
                    "Page.stopLoading",
                    json!({}),
                    nav_ready::EARLY_STOP_LOADING_TIMEOUT,
                )
                .await;
            return Ok(());
        }
        if !settle_after_load {
            return Ok(());
        }
        // Late XHR/fetch responses often render the body after the load event
        // (single-page apps). Upstream's Playwright overhead gives those a
        // moment before page.content(); waiting for a short quiet period makes
        // the same document available without holding ads open indefinitely.
        const SETTLE_QUIET: Duration = Duration::from_millis(50);
        const SETTLE_MAX: Duration = Duration::from_millis(500);
        let mut quiet_until = tokio::time::Instant::now() + SETTLE_QUIET;
        let settle_deadline = tokio::time::Instant::now() + SETTLE_MAX;
        loop {
            let now = tokio::time::Instant::now();
            if now >= settle_deadline {
                break;
            }
            let wait_until = quiet_until.min(settle_deadline);
            match tokio::time::timeout_at(wait_until, receiver.recv()).await {
                Ok(Ok(event)) if event.session_id.as_deref() == Some(&self.session_id) => {
                    if event.method == "Page.lifecycleEvent" {
                        let frame = event.params.get("frameId").and_then(Value::as_str);
                        let loader = event.params.get("loaderId").and_then(Value::as_str);
                        let name = event
                            .params
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let same_loader = match (expected_loader.as_deref(), loader) {
                            (Some(expected), Some(actual)) => expected == actual,
                            _ => true,
                        };
                        if same_loader
                            && frame == Some(self.main_frame.as_str())
                            && matches!(name, "networkAlmostIdle" | "networkIdle")
                        {
                            break;
                        }
                    }
                    if matches!(
                        event.method.as_str(),
                        "Network.requestWillBeSent"
                            | "Network.responseReceived"
                            | "Network.loadingFinished"
                            | "Network.loadingFailed"
                    ) {
                        quiet_until = tokio::time::Instant::now() + SETTLE_QUIET;
                    }
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => break,
            }
        }
        Ok(())
    }

    /// Leave a fetched page for `about:blank`, so its scripts, timers and
    /// requests stop while the tab waits for the next fetch (D-066). Best
    /// effort. Returns once the monitor has seen the blank document load, so
    /// none of its events are left for the next navigation. Returns `false`
    /// when the browser did not answer the navigation within
    /// [`PARK_TIMEOUT`]: it is still busy with the page it was asked to leave.
    pub(super) async fn park(&self, failed: bool) -> bool {
        // `last_observed_document` reads the DOM after a failed fetch, and the
        // blank page would replace it.
        let source = if failed {
            self.source_within(LAST_SOURCE_TIMEOUT).await
        } else {
            None
        };
        self.wait_network_caught_up(Duration::from_millis(50)).await;
        self.network.lock().await.parked = Some(network::ParkedPage { source });
        let deadline = tokio::time::Instant::now() + PARK_TIMEOUT;
        let Ok(navigated) = tokio::time::timeout_at(
            deadline,
            self.raw("Page.navigate", json!({"url": "about:blank"})),
        )
        .await
        else {
            return false;
        };
        let loader = navigated
            .ok()
            .and_then(|navigated| Some(navigated.get("loaderId")?.as_str()?.to_owned()));
        if let Some(loader) = loader {
            let loaded = async {
                loop {
                    let changed = self.monitor_notified();
                    tokio::pin!(changed);
                    changed.as_mut().enable();
                    {
                        let state = self.monitor.lock();
                        if state.loader_id.as_ref() == Some(&loader)
                            && state.lifecycle.contains("load")
                        {
                            return;
                        }
                    }
                    changed.await;
                }
            };
            let _ = tokio::time::timeout_at(deadline, loaded).await;
        }
        true
    }

    pub(super) async fn source_within(&self, timeout: Duration) -> Option<String> {
        tokio::time::timeout(timeout, self.source())
            .await
            .ok()?
            .ok()
    }

    /// HTML source via DOM.getDocument/getOuterHTML, including open Shadow
    /// DOM where the browser protocol supports includeShadowDOM.
    pub async fn source(&self) -> Result<String, BrowserError> {
        self.source_with_shadow(true).await
    }

    /// Document HTML; `include_shadow` serializes open shadow roots as
    /// declarative `<template shadowrootmode>` (upstream `pierce_shadow`).
    pub async fn source_with_shadow(&self, include_shadow: bool) -> Result<String, BrowserError> {
        // DOM node ids belong to one document. A page that replaces its document
        // between DOM.getDocument and DOM.getOuterHTML (a client-side redirect
        // right after load, as ocw.mit.edu does) invalidates the root id. That is
        // a race, not a fetch failure: resolve the new root and read again.
        let mut attempt = 0;
        loop {
            match self.outer_html_once(include_shadow).await {
                Ok(html) => return Ok(html),
                Err(BrowserError::Protocol(message))
                    if attempt < 2 && is_stale_node_error(&message) =>
                {
                    attempt += 1;
                    sleep(Duration::from_millis(50 * attempt)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn outer_html_once(&self, include_shadow: bool) -> Result<String, BrowserError> {
        // Only the root `#document` node id is needed for `DOM.getOuterHTML`;
        // `depth: -1` serializes the entire DOM tree over CDP and discards it.
        let document = self
            .connection
            .send_typed(
                dom::GetDocumentParams {
                    depth: Some(0),
                    pierce: Some(false),
                },
                Some(&self.session_id),
            )
            .await?;
        let response = self
            .connection
            .send_typed(
                dom::GetOuterHtmlParams::builder()
                    .node_id(document.root.node_id)
                    .include_shadow_dom(include_shadow)
                    .build(),
                Some(&self.session_id),
            )
            .await?;
        Ok(response.outer_html)
    }

    pub async fn current_url(&self) -> Result<String, BrowserError> {
        let result = self.raw("Page.getFrameTree", json!({})).await?;
        result
            .pointer("/frameTree/frame/url")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| BrowserError::Protocol("Page.getFrameTree has no URL".into()))
    }

    /// Locate a CSS element through DOM CDP commands, without Runtime.enable
    /// or JavaScript injection. This currently targets the main document only.
    async fn css_node(&self, selector: &str) -> Result<u64, BrowserError> {
        if selector.trim().is_empty() || selector.len() > 2048 || selector.contains('\0') {
            return Err(BrowserError::InvalidArgument(
                "CSS selector must be 1..=2048 bytes and contain no NUL".into(),
            ));
        }
        let root = self.raw("DOM.getDocument", json!({"depth":0})).await?;
        let root_id = root
            .pointer("/root/nodeId")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0)
            .ok_or_else(|| BrowserError::Protocol("DOM root node missing".into()))?;
        let queried = self
            .raw(
                "DOM.querySelector",
                json!({"nodeId":root_id,"selector":selector}),
            )
            .await?;
        queried
            .get("nodeId")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0)
            .ok_or_else(|| BrowserError::InvalidArgument("CSS selector matched no element".into()))
    }

    /// Click the center of the first matching element using real CDP mouse
    /// events, not a DOM-dispatched synthetic click. Does not enter iframes.
    pub async fn click_css(&self, selector: &str) -> Result<(), BrowserError> {
        let node = self.css_node(selector).await?;
        self.raw("DOM.scrollIntoViewIfNeeded", json!({"nodeId":node}))
            .await?;
        let model = self.raw("DOM.getBoxModel", json!({"nodeId":node})).await?;
        let quad = model
            .pointer("/model/content")
            .and_then(Value::as_array)
            .filter(|points| points.len() == 8)
            .ok_or_else(|| BrowserError::Protocol("element has no usable box model".into()))?;
        let mut position = [0.0_f64; 2];
        for pair in quad.as_chunks::<2>().0 {
            for (index, value) in pair.iter().enumerate() {
                position[index] += value
                    .as_f64()
                    .filter(|v| v.is_finite() && v.abs() <= 65536.0)
                    .ok_or_else(|| BrowserError::Protocol("invalid element coordinates".into()))?
                    / 4.0;
            }
        }
        if position[0] < 0.0 || position[1] < 0.0 {
            return Err(BrowserError::InvalidArgument(
                "element is outside the visible viewport".into(),
            ));
        }
        let [x, y] = position;
        self.raw(
            "Input.dispatchMouseEvent",
            json!({"type":"mousePressed","x":x,"y":y,
                "button":"left","clickCount":1}),
        )
        .await?;
        self.raw(
            "Input.dispatchMouseEvent",
            json!({"type":"mouseReleased","x":x,"y":y,
                "button":"left","clickCount":1}),
        )
        .await?;
        Ok(())
    }

    /// Focus the first CSS match and append UTF-8 text via Chrome's input
    /// domain. Deliberately not called `fill`: it does not clear existing text.
    pub async fn type_text_css(&self, selector: &str, text: &str) -> Result<(), BrowserError> {
        if text.len() > 65536 || text.contains('\0') {
            return Err(BrowserError::InvalidArgument(
                "input text exceeds 64 KiB or contains NUL".into(),
            ));
        }
        let node = self.css_node(selector).await?;
        self.raw("DOM.focus", json!({"nodeId":node})).await?;
        if !text.is_empty() {
            self.raw("Input.insertText", json!({"text":text})).await?;
        }
        Ok(())
    }

    /// Replace the value of a native input/textarea with UTF-8 text.
    /// Uses a focused Ctrl+A / Backspace / insertText sequence on the actual
    /// CDP Input domain, so ordinary input/change handlers can observe input.
    /// Rich contenteditable widgets and platform-specific shortcuts remain
    /// outside this contract.
    pub async fn fill_text_css(&self, selector: &str, text: &str) -> Result<(), BrowserError> {
        if text.len() > 65536 || text.contains('\0') {
            return Err(BrowserError::InvalidArgument(
                "input text exceeds 64 KiB or contains NUL".into(),
            ));
        }
        let node = self.css_node(selector).await?;
        let description = self.raw("DOM.describeNode", json!({"nodeId":node})).await?;
        let node_name = description
            .pointer("/node/nodeName")
            .and_then(Value::as_str)
            .ok_or_else(|| BrowserError::Protocol("element type unavailable".into()))?;
        if !matches!(node_name, "INPUT" | "TEXTAREA") {
            return Err(BrowserError::InvalidArgument(
                "fill_text_css only supports native input and textarea elements".into(),
            ));
        }
        if node_name == "INPUT" {
            let attributes = description
                .pointer("/node/attributes")
                .and_then(Value::as_array);
            let input_type = attributes
                .and_then(|attributes| {
                    attributes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .find(|pair| {
                            pair[0]
                                .as_str()
                                .is_some_and(|key| key.eq_ignore_ascii_case("type"))
                        })
                        .and_then(|pair| pair[1].as_str())
                })
                .unwrap_or("text");
            if ![
                "text", "search", "email", "password", "url", "tel", "number",
            ]
            .iter()
            .any(|allowed| input_type.eq_ignore_ascii_case(allowed))
            {
                return Err(BrowserError::InvalidArgument(
                    "fill_text_css supports only editable text-like input types".into(),
                ));
            }
        }
        self.raw("DOM.focus", json!({"nodeId":node})).await?;
        for event_type in ["keyDown", "keyUp"] {
            self.raw(
                "Input.dispatchKeyEvent",
                json!({"type":event_type,"modifiers":2,"key":"a","code":"KeyA",
                    "windowsVirtualKeyCode":65,"nativeVirtualKeyCode":65}),
            )
            .await?;
        }
        self.press_key("Backspace").await?;
        if !text.is_empty() {
            self.raw("Input.insertText", json!({"text":text})).await?;
        }
        Ok(())
    }

    /// Press and release a supported physical key in the current page.
    pub async fn press_key(&self, key: &str) -> Result<(), BrowserError> {
        let (code, virtual_key) = match key {
            "Enter" => ("Enter", 13),
            "Tab" => ("Tab", 9),
            "Escape" => ("Escape", 27),
            "Backspace" => ("Backspace", 8),
            "Delete" => ("Delete", 46),
            "ArrowUp" => ("ArrowUp", 38),
            "ArrowDown" => ("ArrowDown", 40),
            "ArrowLeft" => ("ArrowLeft", 37),
            "ArrowRight" => ("ArrowRight", 39),
            _ => {
                return Err(BrowserError::InvalidArgument(
                    "unsupported key; use Enter/Tab/Escape/Backspace/Delete/Arrow keys".into(),
                ))
            }
        };
        for event_type in ["keyDown", "keyUp"] {
            self.raw(
                "Input.dispatchKeyEvent",
                json!({"type":event_type,"key":key,"code":code,
                    "windowsVirtualKeyCode":virtual_key,"nativeVirtualKeyCode":virtual_key}),
            )
            .await?;
        }
        Ok(())
    }

    /// The main frame's canonical HTTP(S) origin and CDP frame id, or `None`
    /// for a document without one (`about:blank`, `file:`, `data:`).
    ///
    /// `securityOrigin` is cross-checked so a frame cannot claim an origin it
    /// does not have; the server-supplied state origin is never trusted.
    pub(super) async fn current_origin(&self) -> Result<Option<(String, String)>, BrowserError> {
        let tree = self.raw("Page.getFrameTree", json!({})).await?;
        let frame = tree
            .pointer("/frameTree/frame")
            .ok_or_else(|| BrowserError::Protocol("missing main frame".into()))?;
        let url = frame
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| BrowserError::Protocol("missing main frame URL".into()))?;
        let frame_id = frame
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| BrowserError::Protocol("missing main frame ID".into()))?;
        // `about:blank` parses as a URL but has an opaque origin.
        let Ok(parsed) = url::Url::parse(url) else {
            return Ok(None);
        };
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Ok(None);
        }
        let origin = parsed.origin().ascii_serialization();
        if frame
            .get("securityOrigin")
            .and_then(Value::as_str)
            .is_some_and(|security| security != origin)
        {
            return Err(BrowserError::InvalidArgument(
                "main frame security origin mismatch".into(),
            ));
        }
        Ok(Some((origin, frame_id.to_owned())))
    }

    /// The main frame id from the frame tree (the target id on real Chrome,
    /// but a mock or a remote server may report another one).
    pub(super) async fn main_frame_id(&self) -> Result<String, BrowserError> {
        let tree = self.raw("Page.getFrameTree", json!({})).await?;
        tree.pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| BrowserError::Protocol("missing main frame ID".into()))
    }

    /// Resolve the first-party storage key for one frame.
    pub(super) async fn storage_key(&self, frame_id: &str) -> Result<String, BrowserError> {
        let key_response = self
            .raw("Storage.getStorageKeyForFrame", json!({"frameId":frame_id}))
            .await?;
        key_response
            .get("storageKey")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty() && key.len() <= 4096)
            .map(str::to_owned)
            .ok_or_else(|| BrowserError::Protocol("missing storage key for main frame".into()))
    }

    /// Resolve the first-party storage key from the *current page session*.
    /// The server-supplied state origin is never passed as a CDP storage target.
    pub(super) async fn storage_context(&self) -> Result<StorageContext, BrowserError> {
        let Some((origin, frame_id)) = self.current_origin().await? else {
            return Err(BrowserError::InvalidArgument(
                "localStorage requires an HTTP(S) top-level page".into(),
            ));
        };
        let storage_key = self.storage_key(&frame_id).await?;
        Ok(StorageContext {
            origin,
            storage_key,
        })
    }

    /// Serve this page's documents from memory instead of the network: only
    /// the top-level document of the origin being visited is fulfilled and
    /// every other request is aborted (see `BrowserClient::storage_page`).
    pub(super) async fn enable_local_documents(&self) -> Result<(), BrowserError> {
        self.monitor.lock().local_documents = true;
        self.sync_fetch_interception().await
    }

    /// Navigate to `origin` through the local-document hook and return the
    /// committed document's storage key.
    pub(super) async fn visit_origin(&self, origin: &str) -> Result<String, BrowserError> {
        self.monitor.lock().local_origin = Some(origin.to_owned());
        let outcome: Result<String, BrowserError> = async {
            self.navigate(&format!("{origin}/"), LOCAL_DOCUMENT_TIMEOUT)
                .await?;
            match self.current_origin().await? {
                Some((current, frame_id)) if current == origin => self.storage_key(&frame_id).await,
                Some((current, _)) => Err(BrowserError::Protocol(format!(
                    "local document committed at {current} instead of {origin}"
                ))),
                None => Err(BrowserError::Protocol(
                    "local document has no HTTP(S) origin".into(),
                )),
            }
        }
        .await;
        self.monitor.lock().local_origin = None;
        outcome
    }

    /// This origin's IndexedDB in Playwright's shape.
    ///
    /// Chrome's experimental CDP `IndexedDB` domain can enumerate a database
    /// (`requestDatabaseNames`/`requestDatabase`/`requestData`) but has no
    /// command that writes a record, and `requestData` hands back
    /// `Runtime.RemoteObject` values. Collection and restore therefore both run
    /// through the page's own IndexedDB API, which is also what Playwright's
    /// injected storage script does.
    pub(super) async fn collect_indexed_db(&self) -> Result<Vec<Value>, BrowserError> {
        let value = self
            .evaluate_expression(state::INDEXED_DB_COLLECT_SCRIPT, None, true)
            .await?;
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Err(BrowserError::InvalidArgument(error.to_owned()));
        }
        let databases = value
            .get("databases")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                BrowserError::Protocol("IndexedDB collector returned no databases".into())
            })?;
        Ok(databases.clone())
    }

    /// Replace this origin's IndexedDB with Playwright's snapshot.
    pub(super) async fn restore_indexed_db(&self, databases: &[Value]) -> Result<(), BrowserError> {
        if databases.is_empty() {
            return Ok(());
        }
        let payload = Value::Array(databases.to_vec());
        let outcome = self
            .evaluate_expression(state::INDEXED_DB_RESTORE_SCRIPT, Some(&payload), true)
            .await?;
        match outcome.as_str() {
            None => Ok(()),
            Some(message) => Err(BrowserError::InvalidArgument(message.to_owned())),
        }
    }

    pub(super) async fn get_local_storage(
        &self,
        key: &str,
    ) -> Result<Vec<LocalStorageItem>, BrowserError> {
        let storage_id = json!({"storageKey":key,"isLocalStorage":true});
        let result = self
            .raw(
                "DOMStorage.getDOMStorageItems",
                json!({"storageId":storage_id}),
            )
            .await?;
        let entries = result
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| BrowserError::Protocol("DOMStorage returned no entries array".into()))?;
        if entries.len() > MAX_LOCAL_STORAGE_ITEMS {
            return Err(BrowserError::InvalidArgument(
                "too many localStorage items".into(),
            ));
        }
        let mut items = Vec::with_capacity(entries.len());
        for entry in entries {
            let pair = entry
                .as_array()
                .filter(|pair| pair.len() == 2)
                .ok_or_else(|| BrowserError::Protocol("invalid DOMStorage entry".into()))?;
            let name = pair[0]
                .as_str()
                .ok_or_else(|| BrowserError::Protocol("invalid DOMStorage name".into()))?;
            let value = pair[1]
                .as_str()
                .ok_or_else(|| BrowserError::Protocol("invalid DOMStorage value".into()))?;
            items.push(LocalStorageItem {
                name: name.to_owned(),
                value: value.to_owned(),
            });
        }
        items.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(items)
    }

    pub(super) async fn replace_local_storage(
        &self,
        key: &str,
        items: &[LocalStorageItem],
    ) -> Result<(), BrowserError> {
        let storage_id = json!({"storageKey":key,"isLocalStorage":true});
        self.raw("DOMStorage.clear", json!({"storageId":storage_id}))
            .await?;
        for item in items {
            self.raw(
                "DOMStorage.setDOMStorageItem",
                json!({
                    "storageId":storage_id,"key":item.name,"value":item.value
                }),
            )
            .await?;
        }
        Ok(())
    }

    /// Let the network feed record what the transport has delivered, then
    /// give in-flight API responses a short grace window after the top-level
    /// load event.
    async fn collect_network_events(&self) {
        let Some(feed) = &self.network_feed else {
            return;
        };
        tokio::task::yield_now().await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(200);
        while !feed.caught_up.load(Ordering::Acquire) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(120);
        while self.network.lock().await.awaiting_api_completion()
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn refresh_network(&self) {
        self.collect_network_events().await;
        let ready = self.network.lock().await.take_ready();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        for id in ready {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let result = self
                .connection
                .send_with_timeout(
                    "Network.getResponseBody",
                    json!({"requestId":id}),
                    Some(&self.session_id),
                    remaining,
                )
                .await;
            let Ok(response) = result else {
                continue;
            };
            if response.get("base64Encoded").and_then(Value::as_bool) != Some(false) {
                continue; // CDP binary or unknown encoding must not be retained.
            }
            let Some(raw) = response
                .get("body")
                .and_then(Value::as_str)
                .filter(|body| body.len() <= MAX_NETWORK_BODY_BYTES)
            else {
                continue;
            };
            let mime = self
                .network
                .lock()
                .await
                .records
                .iter()
                .rev()
                .find(|record| record.request_id.as_deref() == Some(id.as_str()))
                .and_then(|record| {
                    record.mime_type.clone().or_else(|| {
                        record
                            .headers
                            .iter()
                            .find(|(key, _)| key.eq_ignore_ascii_case("content-type"))
                            .map(|(_, value)| value.clone())
                    })
                });
            if let Some(body) = sanitized_api_body(raw, mime.as_deref()) {
                self.network.lock().await.store_body(&id, body);
            }
        }
        // Chrome omits `request.postData` for streams and large uploads and
        // flags them with `hasPostData`. Upstream's Playwright request always
        // carries the buffer, so ask CDP for it; a transport that does not
        // implement the command simply leaves the body absent.
        let pending = self.network.lock().await.take_pending_request_bodies();
        for id in pending {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let content_type = self.network.lock().await.request_content_type(&id);
            let result = self
                .connection
                .send_with_timeout(
                    "Network.getRequestPostData",
                    json!({"requestId":id}),
                    Some(&self.session_id),
                    remaining,
                )
                .await;
            let Ok(response) = result else {
                continue;
            };
            let Some(raw) = response
                .get("postData")
                .and_then(Value::as_str)
                .filter(|body| body.len() <= MAX_NETWORK_BODY_BYTES)
            else {
                continue;
            };
            if let Some(body) = sanitized_request_body(raw, content_type.as_deref()) {
                self.network.lock().await.store_request_body(&id, body);
            }
        }
    }

    /// Snapshot of a page's bounded network history, including captured API bodies.
    pub async fn network_records(&self) -> Vec<NetworkRecord> {
        self.refresh_network().await;
        self.network.lock().await.records.iter().cloned().collect()
    }

    /// Upstream `max_recorded_requests` (`_network.py` `NetworkRecorder`): how
    /// many responses this page keeps. Upstream rejects a value below 1 with
    /// `ValueError("max_requests must be greater than zero.")`; the port answers
    /// with a typed `InvalidArgument` and leaves the ring unchanged.
    pub async fn set_max_recorded_requests(
        &self,
        max_recorded_requests: usize,
    ) -> Result<(), BrowserError> {
        if max_recorded_requests == 0 {
            return Err(BrowserError::InvalidArgument(
                "max_recorded_requests must be greater than zero".into(),
            ));
        }
        let mut capture = self.network.lock().await;
        capture.max_records = max_recorded_requests;
        while capture.records.len() > max_recorded_requests {
            capture.evict_oldest();
        }
        Ok(())
    }

    /// The ring capacity in force, for callers that report the recording range.
    pub async fn max_recorded_requests(&self) -> usize {
        self.network.lock().await.max_records
    }

    /// Search captured textual API response bodies (case-sensitive).
    pub async fn search_network_bodies(&self, needle: &str) -> Vec<NetworkRecord> {
        if needle.is_empty() || needle.len() > 256 {
            return Vec::new();
        }
        self.network_records()
            .await
            .into_iter()
            .filter(|record| {
                record
                    .body
                    .as_ref()
                    .is_some_and(|body| body.contains(needle))
            })
            .collect()
    }

    /// Preserve the existing take-and-clear contract for BrowserClient and MCP.
    /// The bounded ring can evict the navigation's Document response under a
    /// burst of subresources, but MCP derives the HTTP status from this list.
    /// Put the separately held documents first (the caller's default filters
    /// start after them), with the oldest navigation document last so the
    /// reverse status scan sees it before later iframe documents.
    pub async fn take_network(&self) -> Vec<NetworkRecord> {
        let (mut records, documents) = self.take_network_and_documents().await;
        let document_ids: HashSet<String> = documents
            .iter()
            .filter_map(|record| record.request_id.clone())
            .collect();
        records.retain(|record| {
            record
                .request_id
                .as_deref()
                .is_none_or(|id| !document_ids.contains(id))
        });
        let mut merged: Vec<NetworkRecord> = documents.into_iter().rev().collect();
        merged.extend(records);
        merged
    }

    /// Take the bounded ring together with the navigation's document responses,
    /// in a single lock so a late `Network.responseReceived` cannot land between
    /// the two reads.
    async fn take_network_and_documents(&self) -> (Vec<NetworkRecord>, Vec<NetworkRecord>) {
        self.take_network_and_documents_with_bodies(true).await
    }

    pub(super) async fn take_network_and_documents_with_bodies(
        &self,
        fetch_bodies: bool,
    ) -> (Vec<NetworkRecord>, Vec<NetworkRecord>) {
        if fetch_bodies {
            self.refresh_network().await;
        } else {
            self.wait_network_caught_up(Duration::from_millis(200))
                .await;
        }
        let mut state = self.network.lock().await;
        let records = state.records.drain(..).collect();
        let documents = state.documents.drain(..).collect();
        state.clear();
        (records, documents)
    }

    /// Which browser backend this page belongs to.
    #[inline]
    pub fn backend(&self) -> BrowserBackend {
        self.backend
    }

    /// Static capability descriptor for this page's backend.
    #[inline]
    pub fn capabilities(&self) -> BackendCapabilities {
        self.backend.capabilities()
    }

    pub(crate) async fn raw_params_within<P: Serialize + ?Sized>(
        &self,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<Value, BrowserError> {
        self.connection
            .send_params(method, params, Some(&self.session_id), timeout)
            .await
    }

    pub(crate) async fn raw_json_params(
        &self,
        method: &str,
        params_json: &str,
    ) -> Result<Value, BrowserError> {
        self.connection
            .send_raw_params(
                method,
                params_json,
                Some(&self.session_id),
                Duration::from_secs(20),
            )
            .await
    }

    /// Create or reuse a lightweight anonymous isolated world
    /// (`Page.createIsolatedWorld` with empty `worldName` and zero injected
    /// Playwright script) keyed by the current main-frame `loader_id`.
    async fn isolated_probe_world(&self, timeout: Duration) -> Result<i64, BrowserError> {
        let loader = {
            let state = self.monitor.lock();
            if let Some((cached_loader, id)) = &state.probe_world {
                if *cached_loader == state.loader_id {
                    return Ok(*id);
                }
            }
            state.loader_id.clone()
        };
        #[derive(Serialize)]
        struct CreateIsolatedWorldParams<'a> {
            #[serde(rename = "frameId")]
            frame_id: &'a str,
            #[serde(rename = "worldName")]
            world_name: &'a str,
            #[serde(rename = "grantUniveralAccess")]
            grant_universal_access: bool,
        }
        let created = self
            .raw_params_within(
                "Page.createIsolatedWorld",
                &CreateIsolatedWorldParams {
                    frame_id: &self.main_frame,
                    world_name: "",
                    grant_universal_access: true,
                },
                timeout,
            )
            .await?;
        let id = created
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| BrowserError::Protocol("isolated world has no context id".into()))?;
        self.monitor.lock().probe_world = Some((loader, id));
        Ok(id)
    }

    fn clear_isolated_probe_world(&self) {
        self.monitor.lock().probe_world = None;
    }

    #[inline]
    fn is_stale_context_error(err: &BrowserError) -> bool {
        match err {
            BrowserError::Protocol(msg) => {
                msg.contains("Cannot find context")
                    || msg.contains("Execution context was destroyed")
                    || msg.contains("Invalid execution context")
                    || msg.contains("uniqueContextId")
            }
            _ => false,
        }
    }

    pub(crate) async fn evaluate_main_raw_within(
        &self,
        expression: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<Value, BrowserError> {
        #[derive(Serialize)]
        struct EvaluateParams<'a> {
            expression: &'a str,
            #[serde(rename = "returnByValue")]
            return_by_value: bool,
            #[serde(rename = "awaitPromise")]
            await_promise: bool,
        }
        self.raw_params_within(
            "Runtime.evaluate",
            &EvaluateParams {
                expression,
                return_by_value: true,
                await_promise,
            },
            timeout,
        )
        .await
    }

    /// Evaluate `expression` inside a cached anonymous isolated world
    /// (`Page.createIsolatedWorld` + `Runtime.evaluate` with `contextId`),
    /// falling back to main-world evaluation only if `Page.createIsolatedWorld`
    /// is refused by the CDP server. Never sends `Runtime.enable`.
    pub(crate) async fn evaluate_isolated_raw_within(
        &self,
        expression: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<Value, BrowserError> {
        #[derive(Serialize)]
        struct IsolatedEvaluateParams<'a> {
            expression: &'a str,
            #[serde(rename = "contextId")]
            context_id: i64,
            #[serde(rename = "returnByValue")]
            return_by_value: bool,
            #[serde(rename = "awaitPromise")]
            await_promise: bool,
        }
        for attempt in 0..2 {
            let context_id = match self.isolated_probe_world(timeout).await {
                Ok(id) => id,
                Err(BrowserError::Protocol(_)) => {
                    return self
                        .evaluate_main_raw_within(expression, await_promise, timeout)
                        .await;
                }
                Err(other) => return Err(other),
            };
            match self
                .raw_params_within(
                    "Runtime.evaluate",
                    &IsolatedEvaluateParams {
                        expression,
                        context_id,
                        return_by_value: true,
                        await_promise,
                    },
                    timeout,
                )
                .await
            {
                Ok(value) => return Ok(value),
                Err(err) if attempt == 0 && Self::is_stale_context_error(&err) => {
                    self.clear_isolated_probe_world();
                }
                Err(err) => return Err(err),
            }
        }
        self.evaluate_main_raw_within(expression, await_promise, timeout)
            .await
    }

    /// Evaluate `expression` in an anonymous isolated world, unwrapping
    /// `result.value` and falling back to main-world evaluation if the CDP
    /// server does not implement `Page.createIsolatedWorld`.
    pub(crate) async fn evaluate_isolated_or_fallback(
        &self,
        expression: &str,
    ) -> Result<Value, BrowserError> {
        let value = self
            .evaluate_isolated_raw_within(expression, true, Duration::from_secs(20))
            .await?;
        if let Some(error) = value.get("exceptionDetails") {
            return Err(BrowserError::Protocol(error.to_string()));
        }
        Ok(value
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Stealth JavaScript evaluation inside a cached anonymous isolated world
    /// (`Page.createIsolatedWorld` + `Runtime.evaluate` with `contextId`).
    ///
    /// Avoids enabling `Runtime.enable`, avoids touching main-world globals,
    /// and isolates DOM/metadata probes from page-defined getter traps or
    /// `Error.prepareStackTrace` detectors.
    pub async fn evaluate_isolated(&self, expression: &str) -> Result<Value, BrowserError> {
        #[derive(Serialize)]
        struct IsolatedEvaluateParams<'a> {
            expression: &'a str,
            #[serde(rename = "contextId")]
            context_id: i64,
            #[serde(rename = "returnByValue")]
            return_by_value: bool,
            #[serde(rename = "awaitPromise")]
            await_promise: bool,
        }
        let timeout = Duration::from_secs(20);
        for attempt in 0..2 {
            let context_id = self.isolated_probe_world(timeout).await?;
            match self
                .raw_params_within(
                    "Runtime.evaluate",
                    &IsolatedEvaluateParams {
                        expression,
                        context_id,
                        return_by_value: true,
                        await_promise: true,
                    },
                    timeout,
                )
                .await
            {
                Ok(value) => {
                    if let Some(error) = value.get("exceptionDetails") {
                        return Err(BrowserError::Protocol(error.to_string()));
                    }
                    return Ok(value
                        .pointer("/result/value")
                        .cloned()
                        .unwrap_or(Value::Null));
                }
                Err(err) if attempt == 0 && Self::is_stale_context_error(&err) => {
                    self.clear_isolated_probe_world();
                }
                Err(err) => return Err(err),
            }
        }
        Err(BrowserError::Protocol(
            "isolated world context became stale after retry".into(),
        ))
    }

    /// Explicit JavaScript evaluation, never called from `get`/`source`.
    /// Runtime stays disabled: only the `Runtime.evaluate` command response
    /// (`exceptionDetails` / `result.value`) is used, and no Runtime event is
    /// subscribed, so `Runtime.enable` would only leak the domain to the page.
    pub async fn evaluate(&self, expression: &str) -> Result<Value, BrowserError> {
        let value = self
            .evaluate_main_raw_within(expression, true, Duration::from_secs(20))
            .await?;
        if let Some(error) = value.get("exceptionDetails") {
            return Err(BrowserError::Protocol(error.to_string()));
        }
        Ok(value
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Returns an encoded PNG/JPEG CDP screenshot; limits page size and response size.
    /// This does not initialize Runtime or execute page JavaScript.
    pub async fn screenshot(
        &self,
        image_type: &str,
        quality: Option<u8>,
        full_page: bool,
    ) -> Result<String, BrowserError> {
        if !matches!(image_type, "png" | "jpeg") || (image_type == "png" && quality.is_some()) {
            return Err(BrowserError::InvalidArgument(
                "invalid screenshot format or quality".into(),
            ));
        }
        let mut args = json!({"format": image_type, "fromSurface": true});
        if let Some(quality) = quality {
            if quality > 100 {
                return Err(BrowserError::InvalidArgument(
                    "JPEG quality must be 0-100".into(),
                ));
            }
            args["quality"] = json!(quality);
        }
        if full_page {
            let layout = self.raw("Page.getLayoutMetrics", json!({})).await?;
            let size = layout
                .get("cssContentSize")
                .or_else(|| layout.get("contentSize"))
                .ok_or_else(|| BrowserError::Protocol("CDP layout metrics missing".into()))?;
            let width = size["width"].as_f64().unwrap_or(0.0);
            let height = size["height"].as_f64().unwrap_or(0.0);
            if !(width.is_finite()
                && height.is_finite()
                && width > 0.0
                && height > 0.0
                && width <= 8192.0
                && height <= 8192.0
                && width * height <= 32_000_000.0)
            {
                return Err(BrowserError::InvalidArgument(
                    "full-page screenshot exceeds 8192px or 32MP limits".into(),
                ));
            }
            args["captureBeyondViewport"] = json!(true);
            args["clip"] = json!({"x":0,"y":0,"width":width,"height":height,"scale":1});
        }
        self.capture_screenshot(args).await
    }

    /// Run `Page.captureScreenshot` and validate the encoded result size.
    pub(crate) async fn capture_screenshot(&self, args: Value) -> Result<String, BrowserError> {
        // Large viewports on a busy host can exceed the transport's 20 s
        // default; callers bound the operation with the tool's own timeout.
        let response = self
            .connection
            .send_with_timeout(
                "Page.captureScreenshot",
                args,
                Some(&self.session_id),
                Duration::from_secs(120),
            )
            .await?;
        let encoded = response
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| BrowserError::Protocol("screenshot data missing".into()))?;
        if encoded.is_empty()
            || encoded.len() > MAX_SCREENSHOT_BASE64_BYTES
            || encoded.len() % 4 != 0
            || !encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
        {
            return Err(BrowserError::Protocol(
                "invalid or oversized screenshot data".into(),
            ));
        }
        Ok(encoded.to_owned())
    }

    pub async fn close(self) -> Result<(), BrowserError> {
        self.connection
            .send(
                "Target.closeTarget",
                json!({"targetId":self.target_id}),
                None,
            )
            .await?;
        Ok(())
    }
}
