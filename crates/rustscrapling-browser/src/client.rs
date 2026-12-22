//! The browser process or connection, and its default page.

use super::*;

/// An independent browser connection with a single reusable default tab.
/// Use `open_page` to create additional tabs in the same browser context.
pub struct BrowserClient {
    pub(super) connection: Arc<Connection>,
    pub(super) endpoint: String,
    pub(super) backend: BrowserBackend,
    default_page: Arc<Mutex<Option<BrowserPage>>>,
    /// Set when the default tab did not answer the navigation that parks it
    /// (D-066): the browser is still busy with the page it was asked to leave,
    /// as Obscura is with a navigation the fetch gave up on (#487).
    pub(super) unresponsive: Arc<AtomicBool>,
    owned_child: Option<Child>,
    pub(super) owned_profile: Option<PathBuf>,
    /// D-027 egress guard, when this client was launched with one. Dropping it
    /// stops the checking proxy with the client.
    pub(super) net_guard: Option<RunningNetGuard>,
    /// Upstream `init_script`, registered on every page this client opens.
    pub(super) init_script: Option<InitScript>,
    /// Proxy credentials every page of this client answers a
    /// `Fetch.authRequired` challenge with. `None` leaves the `Fetch` domain
    /// off, so ordinary proxying costs no interception.
    pub(super) proxy_auth: Option<ProxyAuth>,
    /// Origins this client's pages committed (upstream `context._origins`).
    pub(super) recorded: Arc<Mutex<Vec<String>>>,
    origin_tracker: tokio::task::JoinHandle<()>,
}

impl BrowserClient {
    /// Launch Chrome/Chrome for Testing with a private ephemeral profile and
    /// a random loopback CDP port. No shared personal browser profiles.
    pub async fn launch(options: LaunchOptions) -> Result<Self, BrowserError> {
        if !options.chrome_path.is_file() {
            return Err(BrowserError::InvalidArgument(format!(
                "Chrome executable not found: {}",
                options.chrome_path.display()
            )));
        }
        validate_proxy(options.proxy.as_deref())?;
        if options.proxy_auth.is_some() && options.proxy.is_none() {
            return Err(BrowserError::InvalidArgument(
                "proxy credentials need a proxy server to answer for".into(),
            ));
        }
        if options.proxy_auth.is_some() && options.net_guard.is_some() {
            // The guard is the browser's only egress and needs no credential;
            // a credential that answered for a different proxy would be a
            // second egress the guard cannot police.
            return Err(BrowserError::InvalidArgument(
                "a destination guard cannot be combined with a proxy credential".into(),
            ));
        }
        if options.net_guard.is_some() {
            // D-027 review: a caller that passes `--proxy-server` (or a QUIC /
            // bypass switch) through `extra_args` would otherwise disable the
            // guard without an error.
            if let Some(switch) = guard_overriding_switch(&options.extra_args) {
                return Err(BrowserError::InvalidArgument(format!(
                    "extra_args may not override the destination guard's egress switches ({switch})"
                )));
            }
        }
        let net_guard = start_net_guard(&options.net_guard, options.proxy.as_deref()).await?;
        let (mut profile_guard, profile) = match options.user_data_dir.clone() {
            Some(dir) => {
                // Clear any stale `DevToolsActivePort` left behind by a killed
                // run on this persistent profile so we never dial an old port.
                let _ = tokio::fs::remove_file(dir.join("DevToolsActivePort")).await;
                (ProfileCleanupGuard(None), dir)
            }
            None => {
                let dir = private_temp_dir().await?;
                (ProfileCleanupGuard(Some(dir.clone())), dir)
            }
        };
        let mut cmd = Command::new(&options.chrome_path);
        cmd.kill_on_drop(true);
        // Extra switches go here and the guard's switches after them: Chrome
        // keeps the last occurrence of a switch, so the guard wins a duplicate.
        // `guard_overriding_switch` already refused the switches that would
        // replace the proxy outright (D-027 review).
        let launch_args = chrome_launch_args(&options, &profile);
        let uses_basic_store = launch_args
            .iter()
            .any(|arg| settings::is_plain_password_store_flag(arg));
        for arg in launch_args {
            cmd.arg(arg);
        }
        if offscreen(
            options.headless,
            std::env::var_os(SHOW_BROWSER_ENV).as_deref(),
        ) {
            cmd.arg("--ozone-platform=headless");
            for name in ["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"] {
                cmd.env_remove(name);
            }
        }
        if let Some(guard) = &net_guard {
            // D-027: the guard's loopback proxy is the browser's only egress.
            cmd.arg(format!("--proxy-server={}", guard.address()))
                // Chrome bypasses a proxy for loopback by default; `<-loopback>`
                // removes that rule so internal destinations reach the guard
                // instead of dialling directly.
                .arg("--proxy-bypass-list=<-loopback>")
                // Transports that would otherwise leave without the proxy.
                .arg("--disable-quic")
                .arg("--dns-prefetch-disable")
                .arg("--webrtc-ip-handling-policy=disable_non_proxied_udp")
                .arg("--force-webrtc-ip-handling-policy");
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        // With a session bus, Chrome moves itself into its own systemd scope
        // (`app-org.chromium.Chromium-<pid>.scope`) shortly after start. It
        // then leaves the caller's cgroup, so a service's MemoryMax no longer
        // counts it and stopping the service does not stop it. Throwaway
        // launches and explicit `--password-store=basic` runs need no session
        // bus, so disable it there; persistent OS-keyring profiles keep it so
        // libsecret / KWallet remain accessible (Issue #122 §3.1, D-063).
        if options.user_data_dir.is_none() || uses_basic_store {
            cmd.env("DBUS_SESSION_BUS_ADDRESS", "disabled:");
        }
        die_with_parent(&mut cmd);
        // A spawn that never started leaves an unused profile behind; remove it
        // before returning, or repeated failures fill the temp directory with
        // empty rustscrapling-cdp-* directories.
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some(dir) = profile_guard.take() {
                    discard_profile(&dir).await;
                }
                return Err(BrowserError::Io(error.to_string()));
            }
        };
        let stderr_tail = StderrTail::drain(child.stderr.take());
        let endpoint = match read_debugging_endpoint(&profile, &mut child).await {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let _ = child.kill().await;
                if let Some(dir) = profile_guard.take() {
                    discard_profile(&dir).await;
                }
                return Err(stderr_tail.annotate(error).await);
            }
        };
        let connection = match Connection::connect(&endpoint).await {
            Ok(connection) => connection,
            Err(error) => {
                let _ = child.kill().await;
                if let Some(dir) = profile_guard.take() {
                    discard_profile(&dir).await;
                }
                return Err(error);
            }
        };
        let tracker = OriginTracker::spawn(&connection);
        Ok(Self {
            connection,
            endpoint,
            backend: BrowserBackend::Chrome,
            default_page: Arc::new(Mutex::new(None)),
            unresponsive: Arc::new(AtomicBool::new(false)),
            owned_child: Some(child),
            owned_profile: profile_guard.take(),
            net_guard,
            init_script: options.init_script,
            proxy_auth: options.proxy_auth,
            recorded: tracker.origins,
            origin_tracker: tracker.task,
        })
    }

    /// Launch `obscura serve` on a kernel-assigned loopback port with a
    /// private temporary storage directory. The server is killed when the
    /// client is shut down or dropped, and the directory is removed like a
    /// Chrome profile: the readiness wait and the connect below both discard
    /// it (and the child) before returning an error.
    pub async fn launch_obscura(options: ObscuraOptions) -> Result<Self, BrowserError> {
        if !options.obscura_path.is_file() {
            return Err(BrowserError::InvalidArgument(format!(
                "Obscura executable not found: {}",
                options.obscura_path.display()
            )));
        }
        backend::emit_obscura_deprecation_notice_once("launch_obscura");
        validate_proxy(options.proxy.as_deref())?;
        let net_guard = start_net_guard(&options.net_guard, options.proxy.as_deref()).await?;
        let profile = private_temp_dir().await?;
        let storage = profile.join("storage");
        if let Err(error) = tokio::fs::create_dir(&storage).await {
            discard_profile(&profile).await;
            return Err(BrowserError::Io(error.to_string()));
        }
        let ready = profile.join("ready.json");
        let mut cmd = Command::new(&options.obscura_path);
        if options.stealth {
            cmd.arg("--stealth");
        }
        if options.allow_private_network || net_guard.is_some() {
            // The guard's proxy is a loopback listener, and Obscura refuses
            // loopback destinations (its own SSRF guard) unless this is set.
            // With a guard the proxy is the authority for what may be dialled
            // (D-027), so Obscura's guard is not a second line of defence here.
            cmd.arg("--allow-private-network");
        }
        cmd.arg("serve")
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg("0")
            .arg("--quiet")
            .arg("--storage-dir")
            .arg(&storage)
            .arg("--ready-file")
            .arg(&ready)
            .kill_on_drop(true);
        if let Some(proxy) = &options.proxy {
            cmd.arg("--proxy").arg(proxy);
        }
        if let Some(guard) = &net_guard {
            // `endpoint()` carries credentials only for a guard started with
            // `with_proxy_token`; the launch path above does not, because the
            // pinned Obscura build does not send `Proxy-Authorization` for
            // plain-http requests (D-027).
            cmd.arg("--proxy").arg(guard.endpoint());
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        die_with_parent(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                discard_profile(&profile).await;
                return Err(BrowserError::Io(error.to_string()));
            }
        };
        let endpoint = match read_obscura_ready_file(&ready, &mut child).await {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let _ = child.kill().await;
                discard_profile(&profile).await;
                return Err(error);
            }
        };
        let connection = match Connection::connect(&endpoint).await {
            Ok(connection) => connection,
            Err(error) => {
                let _ = child.kill().await;
                discard_profile(&profile).await;
                return Err(error);
            }
        };
        let tracker = OriginTracker::spawn(&connection);
        Ok(Self {
            connection,
            endpoint,
            backend: BrowserBackend::Obscura,
            default_page: Arc::new(Mutex::new(None)),
            unresponsive: Arc::new(AtomicBool::new(false)),
            owned_child: Some(child),
            owned_profile: Some(profile),
            net_guard,
            init_script: options.init_script,
            // Obscura has no `Fetch.authRequired` hook, so its options carry
            // no credentials; the MCP layer refuses one instead of dropping it.
            proxy_auth: None,
            recorded: tracker.origins,
            origin_tracker: tracker.task,
        })
    }

    /// Launch `lightpanda serve` on a kernel-assigned loopback port. It keeps
    /// its state in memory, so there is no profile directory to remove.
    pub async fn launch_lightpanda(options: LightpandaOptions) -> Result<Self, BrowserError> {
        if !options.lightpanda_path.is_file() {
            return Err(BrowserError::InvalidArgument(format!(
                "Lightpanda executable not found: {}",
                options.lightpanda_path.display()
            )));
        }
        validate_proxy(options.proxy.as_deref())?;
        let net_guard = start_net_guard(&options.net_guard, options.proxy.as_deref()).await?;
        let mut cmd = Command::new(&options.lightpanda_path);
        // One process serves one client, so the process-wide time zone
        // override cannot leak into another session.
        cmd.args([
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            "0",
            "--cdp-allow-timezone-override",
            "--disable-metrics",
            "--log-format",
            "logfmt",
            "--log-level",
            "warn",
        ])
        .env("LIGHTPANDA_DISABLE_TELEMETRY", "true")
        .kill_on_drop(true);
        // A proxy or proxy exception inherited from the environment would let
        // requests leave without the guard.
        for name in ["NO_PROXY", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            cmd.env_remove(name).env_remove(name.to_ascii_lowercase());
        }
        if let Some(guard) = &net_guard {
            cmd.arg("--http-proxy").arg(guard.endpoint());
        } else if let Some(proxy) = &options.proxy {
            cmd.arg("--http-proxy").arg(proxy);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        die_with_parent(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|error| BrowserError::Io(error.to_string()))?;
        // `kill_on_drop` stops the child on every early return below.
        let endpoint = read_lightpanda_endpoint(&mut child).await?;
        let connection = Connection::connect(&endpoint).await?;
        let tracker = OriginTracker::spawn(&connection);
        Ok(Self {
            connection,
            endpoint,
            backend: BrowserBackend::Lightpanda,
            default_page: Arc::new(Mutex::new(None)),
            unresponsive: Arc::new(AtomicBool::new(false)),
            owned_child: Some(child),
            owned_profile: None,
            net_guard,
            init_script: options.init_script,
            proxy_auth: None,
            recorded: tracker.origins,
            origin_tracker: tracker.task,
        })
    }

    /// Attach to a browser-level DevTools WebSocket endpoint. The caller
    /// retains ownership of the externally managed browser.
    /// Attach to an existing browser-level DevTools websocket. Only `ws`/`wss`
    /// endpoints without embedded credentials are accepted, on loopback or on
    /// a host listed in `RUSTSCRAPLING_CDP_ALLOWED_HOSTS` (Plan 7.1: external
    /// CDP connections only to allowed endpoints).
    pub async fn connect(ws_endpoint: &str) -> Result<Self, BrowserError> {
        Self::connect_with_backend(ws_endpoint, BrowserBackend::External).await
    }

    /// Attach to a browser-level DevTools WebSocket endpoint with an explicit
    /// [`BrowserBackend`] descriptor (e.g. [`BrowserBackend::Chrome`] for a
    /// known remote Chrome instance to unlock Chrome fast paths).
    pub async fn connect_with_backend(
        ws_endpoint: &str,
        backend: BrowserBackend,
    ) -> Result<Self, BrowserError> {
        check_cdp_endpoint(
            ws_endpoint,
            std::env::var("RUSTSCRAPLING_CDP_ALLOWED_HOSTS")
                .ok()
                .as_deref(),
        )?;
        let connection = Connection::connect(ws_endpoint).await?;
        let tracker = OriginTracker::spawn(&connection);
        Ok(Self {
            connection,
            endpoint: ws_endpoint.to_owned(),
            backend,
            default_page: Arc::new(Mutex::new(None)),
            unresponsive: Arc::new(AtomicBool::new(false)),
            owned_child: None,
            owned_profile: None,
            net_guard: None,
            init_script: None,
            proxy_auth: None,
            recorded: tracker.origins,
            origin_tracker: tracker.task,
        })
    }

    /// Which browser backend this client is driving.
    #[inline]
    pub fn backend(&self) -> BrowserBackend {
        self.backend
    }

    /// Static capability descriptor for this client's backend.
    #[inline]
    pub fn capabilities(&self) -> BackendCapabilities {
        self.backend.capabilities()
    }

    /// Register `init_script` on every page this client opens, for a client
    /// that attaches to a browser somebody else started ([`Self::connect`] has
    /// no launch options to carry it). Upstream applies `init_script` to the
    /// context it creates for a `cdp_url` connection too (`_base.py`
    /// `_initialize_context`), so an attached browser is no exception.
    pub fn with_init_script(mut self, script: Option<InitScript>) -> Self {
        self.init_script = script;
        self
    }

    /// Answer `Fetch.authRequired` on every page of an attached browser with
    /// these proxy credentials (upstream Playwright does this inside the
    /// browser; over CDP it is the `Fetch` domain).
    pub fn with_proxy_auth(mut self, auth: Option<ProxyAuth>) -> Self {
        self.proxy_auth = auth;
        self
    }

    /// The browser closed its DevTools connection: it exited, crashed or was
    /// killed (for example by the OOM killer). Nothing sent through this
    /// client can succeed any more; launch or connect a new one.
    pub fn is_disconnected(&self) -> bool {
        self.connection.is_closed()
    }

    /// Whether the browser still answers: it is connected, and its default tab
    /// left the last fetched page when asked (D-066). Waits for that tab to be
    /// parked first. A browser that does not answer would hold every later
    /// fetch on it until that fetch times out (#487); launch a new one.
    pub async fn is_responsive(&self) -> bool {
        drop(self.default_page.lock().await);
        !self.is_disconnected() && !self.unresponsive.load(Ordering::Acquire)
    }

    /// Process id of a browser this client launched (none when attached).
    pub fn process_id(&self) -> Option<u32> {
        self.owned_child.as_ref().and_then(Child::id)
    }

    /// Browser-level DevTools WebSocket, suitable for attaching a second client.
    pub fn cdp_endpoint(&self) -> &str {
        &self.endpoint
    }

    /// D-027: hosts the guard refused since the last
    /// [`Self::take_blocked_destinations`], oldest first.
    pub fn blocked_destinations(&self) -> Vec<String> {
        self.net_guard
            .as_ref()
            .map(RunningNetGuard::blocked_hosts)
            .unwrap_or_default()
    }

    /// D-027: take the refused host names, leaving the record empty.
    pub fn take_blocked_destinations(&self) -> Vec<String> {
        self.net_guard
            .as_ref()
            .map(RunningNetGuard::take_blocked_hosts)
            .unwrap_or_default()
    }

    /// The guard's loopback proxy (`host:port`), when this client has one.
    ///
    /// An attached browser ([`Self::connect`]) has none: the guard is applied
    /// at launch, because it has to be the browser's only egress.
    pub fn net_guard_address(&self) -> Option<String> {
        self.net_guard.as_ref().map(RunningNetGuard::address)
    }

    pub async fn open_page(&self, capture_network: bool) -> Result<BrowserPage, BrowserError> {
        let created = self
            .connection
            .send_typed(target::CreateTargetParams::new("about:blank"), None)
            .await?;
        let id = created.target_id.inner().clone();
        let mut attach = target::AttachToTargetParams::new(created.target_id);
        attach.flatten = Some(true);
        let attached = self.connection.send_typed(attach, None).await?;
        let session_id = attached.session_id.inner().clone();
        let events = self.connection.subscribe();
        // For page targets the main frame id equals the target id.
        let (monitor, monitor_guard) =
            actions::spawn_monitor(&self.connection, session_id.clone(), id.clone());
        let network = Arc::new(Mutex::new(NetworkCapture::default()));
        let network_feed = capture_network
            .then(|| spawn_network_feed(&self.connection, session_id.clone(), &network));
        let page = BrowserPage {
            connection: self.connection.clone(),
            backend: self.backend,
            main_frame: id.clone(),
            target_id: id,
            session_id,
            events: Mutex::new(events),
            network,
            network_feed,
            network_enabled: capture_network,
            monitor,
            _monitor_guard: monitor_guard,
            child_overrides: std::sync::Mutex::new(None),
        };
        page.raw("Page.enable", json!({})).await?;
        // Upstream's Playwright answers the proxy's `407` inside the browser.
        // Over CDP that is the `Fetch` domain, so it is enabled here — before
        // this page can navigate — and only when the launch carried proxy
        // credentials: an ordinary proxy never sees an interception.
        if let Some(auth) = &self.proxy_auth {
            if let Err(error) = page.enable_proxy_auth(auth.clone()).await {
                let _ = page.close().await;
                return Err(error);
            }
        }
        // Upstream registers `init_script` on the context before any page
        // navigates (`_base.py`: `ctx.add_init_script(path=...)`); the CDP
        // command is per page, so it is sent here, before the caller can
        // navigate this one. A refusal is reported, never skipped: a session
        // that silently lost its script would look like success.
        if let Some(script) = &self.init_script {
            if let Err(error) = page
                .raw_json_params(INIT_SCRIPT_CDP_METHOD, script.cdp_params_json())
                .await
            {
                // A page that lost the session's script must not be handed
                // back, and the half-configured target must not stay open.
                let _ = page.close().await;
                return Err(match error {
                    BrowserError::Protocol(message) => BrowserError::Protocol(format!(
                        "init_script: {INIT_SCRIPT_CDP_METHOD} was refused: {message}"
                    )),
                    other => other,
                });
            }
        }
        // Pipeline independent setup commands concurrently over the multiplexed
        // CDP transport to eliminate 1-2 sequential round-trips per page open.
        // Like Playwright/patchright: keep document.hasFocus() and focus events
        // consistent even when the tab is in the background.
        let lifecycle = page.raw("Page.setLifecycleEventsEnabled", json!({"enabled": true}));
        let focus = page.raw(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
        );
        if capture_network {
            let network = page.raw("Network.enable", json!({}));
            tokio::try_join!(lifecycle, focus, network)?;
        } else {
            tokio::try_join!(lifecycle, focus)?;
        }
        Ok(page)
    }

    /// Fetch through the reusable default page. Calls on the same client are
    /// serialized to avoid concurrent navigations racing in one tab.
    pub async fn get(
        &self,
        url: &str,
        options: BrowserGetOptions,
    ) -> Result<BrowserResponse, BrowserError> {
        self.get_on_default_page(url, options, None).await
    }

    /// [`Self::get`] that clears a Cloudflare challenge on the same navigation,
    /// as upstream `solve_cloudflare` does: the page is read once the solver
    /// has finished, with the status of the document that replaced the
    /// interstitial. A challenge that stays is a typed
    /// [`BrowserError::Blocked`]; any other block is returned as it is, with
    /// `blocked` set, for the caller to judge.
    pub async fn get_solving_cloudflare(
        &self,
        url: &str,
        options: BrowserGetOptions,
        solve_timeout_ms: f64,
    ) -> Result<BrowserResponse, BrowserError> {
        self.get_solving_waf(
            url,
            options,
            WafChallengeVendor::Cloudflare,
            WafChallengeVendor::Cloudflare.default_strategy(),
            solve_timeout_ms,
        )
        .await
    }

    /// [`Self::get`] with a per-vendor Chrome WAF challenge strategy (#129).
    ///
    /// Runs the vendor's settle/interaction strategy on the same navigation
    /// and strictly verifies the rendered DOM afterward: if the page still
    /// matches a WAF block/challenge, returns [`BrowserError::Blocked`].
    pub async fn get_solving_waf(
        &self,
        url: &str,
        options: BrowserGetOptions,
        vendor: WafChallengeVendor,
        strategy: WafSolveStrategy,
        solve_timeout_ms: f64,
    ) -> Result<BrowserResponse, BrowserError> {
        self.get_on_default_page(url, options, Some((vendor, strategy, solve_timeout_ms)))
            .await
    }

    /// `navigator.userAgent` of the default page: the agent the cookies it
    /// collected were issued to. `None` before the first [`Self::get`].
    pub async fn default_page_user_agent(&self) -> Result<Option<String>, BrowserError> {
        let page = self.default_page.lock().await;
        let Some(tab) = page.as_ref() else {
            return Ok(None);
        };
        if let Some(agent) = tab.applied_user_agent() {
            return Ok(Some(agent));
        }
        Ok(tab
            .evaluate("navigator.userAgent")
            .await?
            .as_str()
            .map(str::to_owned))
    }
    /// Last top-level document response observed on the default page for `url`,
    /// including status/headers captured before a mid-response CDP disconnect or
    /// EOF (#149). When the connection is still open and no body was captured,
    /// attempts a short best-effort DOM read, or uses the one made before a
    /// failed fetch's tab was parked (D-066).
    pub async fn last_observed_document(&self, url: &str) -> Option<ObservedDocument> {
        let page = self.default_page.lock().await;
        let tab = page.as_ref()?;
        let mut observed = tab.last_observed_document(url).await;
        if !self.is_disconnected() && observed.as_ref().is_none_or(|doc| doc.body.is_none()) {
            let parked = tab.network.lock().await.parked.clone();
            let html = match parked {
                Some(parked) => parked.source,
                None => tab.source_within(LAST_SOURCE_TIMEOUT).await,
            };
            if let Some(html) = html {
                if !html.is_empty() {
                    match observed.as_mut() {
                        Some(doc) => doc.body = Some(html),
                        None => {
                            observed = Some(ObservedDocument {
                                url: redact_network_url(url),
                                status: None,
                                headers: BTreeMap::new(),
                                body: Some(html),
                                failed: None,
                            });
                        }
                    }
                }
            }
        }
        observed
    }
    async fn ensure_default_page<'a>(
        &self,
        page: &'a mut Option<BrowserPage>,
        capture_network: bool,
        settings: Option<&PageSettings>,
    ) -> Result<&'a BrowserPage, BrowserError> {
        if page.is_none() {
            let created = self.open_page(capture_network).await?;
            if let Some(settings) = settings {
                created.apply_settings(settings).await?;
            }
            *page = Some(created);
        }
        Ok(page.as_ref().expect("initialized above"))
    }
    /// Open and configure the reusable default tab ahead of the first
    /// navigation, so a warm daemon avoids tab creation and UA/viewport setup
    /// on the request critical path (D-059). Idempotent once initialized.
    pub async fn prepare_default_page(
        &self,
        capture_network: bool,
        settings: Option<&PageSettings>,
    ) -> Result<(), BrowserError> {
        let mut page = self.default_page.lock().await;
        let _ = self
            .ensure_default_page(&mut page, capture_network, settings)
            .await?;
        Ok(())
    }

    async fn get_on_default_page(
        &self,
        url: &str,
        options: BrowserGetOptions,
        solve_waf: Option<(WafChallengeVendor, WafSolveStrategy, f64)>,
    ) -> Result<BrowserResponse, BrowserError> {
        let mut page = Arc::clone(&self.default_page).lock_owned().await;
        // An attached browser is the user's own: its tab keeps the page, which
        // they may be looking at or solving by hand.
        if self.owned_child.is_none() {
            return self
                .fetch_on_default_page(&mut page, url, options, solve_waf)
                .await;
        }
        let mut lease = DefaultPageLease {
            page: Some(page),
            failed: true,
            unresponsive: Arc::clone(&self.unresponsive),
        };
        let page = lease.page.as_mut().expect("taken only on drop");
        let result = self
            .fetch_on_default_page(page, url, options, solve_waf)
            .await;
        lease.failed = result.is_err();
        result
    }

    async fn fetch_on_default_page(
        &self,
        page: &mut Option<BrowserPage>,
        url: &str,
        options: BrowserGetOptions,
        solve_waf: Option<(WafChallengeVendor, WafSolveStrategy, f64)>,
    ) -> Result<BrowserResponse, BrowserError> {
        let tab = self
            .ensure_default_page(page, options.capture_network, options.settings.as_ref())
            .await?;
        if options.capture_network && !tab.network_enabled {
            tab.raw("Network.enable", json!({})).await?;
        }
        let effective_filter = SmartResourceFilter {
            disable_resources: options.resource_filter.disable_resources
                || options
                    .settings
                    .as_ref()
                    .is_some_and(|s| s.resource_filter.disable_resources),
            block_trackers: options.resource_filter.block_trackers
                || options
                    .settings
                    .as_ref()
                    .is_some_and(|s| s.resource_filter.block_trackers),
        };
        if tab.resource_filter() != effective_filter {
            tab.set_resource_filter(effective_filter).await?;
        }
        tab.set_max_recorded_requests(options.max_recorded_requests)
            .await?;
        let overall_deadline = tokio::time::Instant::now()
            .checked_add(options.navigation_timeout)
            .ok_or_else(|| BrowserError::InvalidArgument("navigation timeout too large".into()))?;
        tab.navigate_with_options(
            url,
            remaining_until(overall_deadline),
            options.referrer.as_deref(),
            solve_waf.is_none(),
            !options.wait.is_requested(),
        )
        .await?;
        let mut solved = false;
        if let Some((vendor, strategy, timeout_ms)) = solve_waf {
            let remaining = remaining_until(overall_deadline);
            if remaining.is_zero() {
                return Err(BrowserError::Timeout("waf solve: deadline exceeded".into()));
            }
            let remaining_ms = remaining.as_secs_f64() * 1000.0;
            let solve_budget_ms = if timeout_ms > 0.0 && timeout_ms.is_finite() {
                timeout_ms.min(remaining_ms)
            } else {
                remaining_ms
            };
            solved = waf::solve_waf_challenge(tab, vendor, strategy, solve_budget_ms).await?;
        }
        wait_after_load(tab, &options.wait, solved, overall_deadline).await?;
        let actions = if options.pre_extract.enabled {
            pre_extract::run_pre_extract(tab, &options.pre_extract).await
        } else {
            Vec::new()
        };
        let body = tab.source().await?;
        if solve_waf.is_some() {
            if let Some(still_waf) = waf::detect_waf_body(&body) {
                return Err(BrowserError::Blocked(format!(
                    "{} WAF challenge/block remained after Chrome render",
                    still_waf.as_str()
                )));
            }
        }
        let final_url = match tab.monitored_url() {
            Some(monitored) => monitored,
            None => tab.current_url().await.unwrap_or_else(|_| url.to_owned()),
        };
        // The document response is read out of the ring's companion list: a
        // burst of sub-resource events must not evict the navigation's own
        // status and headers before the caller asks for them.
        let (network, documents) = if options.capture_network {
            tab.take_network_and_documents_with_bodies(options.capture_network_bodies)
                .await
        } else {
            (Vec::new(), Vec::new())
        };
        let matching_url = redact_network_url(&final_url);
        let response = documents
            .iter()
            .rev()
            .find(|entry| entry.url == matching_url)
            .or_else(|| documents.last());
        let status = response.and_then(|entry| entry.status);
        let headers = response
            .map(|entry| entry.headers.clone())
            .unwrap_or_default();
        let js_exceptions = tab.take_js_exceptions().await;
        let blocked = detect_block(&body, status, &headers);
        Ok(BrowserResponse {
            status,
            final_url,
            body,
            headers,
            blocked,
            network,
            actions,
            js_exceptions,
        })
    }

    pub async fn commands(&self) -> Vec<String> {
        self.connection.history().await
    }
    /// Cookie-only state, the part of Playwright's `storage_state` that never
    /// needs a document. Used by the MCP fallback when the engine has no
    /// storage domains.
    pub async fn save_cookies(&self) -> Result<BrowserState, BrowserError> {
        let mut result = self
            .connection
            .send("Storage.getCookies", json!({}), None)
            .await?;
        let cookies = match result.as_object_mut().and_then(|o| o.remove("cookies")) {
            Some(Value::Array(cookies)) => {
                cookies.into_iter().map(playwright_cookie_owned).collect()
            }
            _ => Vec::new(),
        };
        Ok(BrowserState {
            cookies,
            origins: Vec::new(),
        })
    }

    /// Retrieve raw structured cookies from the browser profile via CDP
    /// `Storage.getCookies` (Issue #122 §3.4). Cookie values are redacted in
    /// [`CdpCookie`]'s [`std::fmt::Debug`] implementation.
    pub async fn get_cookies(&self) -> Result<Vec<CdpCookie>, BrowserError> {
        let result = self
            .connection
            .send("Storage.getCookies", json!({}), None)
            .await?;
        let cookies = result
            .get("cookies")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_cdp_cookie).collect())
            .unwrap_or_default();
        Ok(cookies)
    }

    /// Origins this client's pages committed, in visit order (upstream
    /// `context._origins`, which `storage_state` walks).
    pub async fn recorded_origins(&self) -> Vec<String> {
        self.recorded.lock().await.clone()
    }

    /// Playwright `context.storage_state(indexed_db=True)`: cookies plus every
    /// recorded origin's `localStorage` and IndexedDB.
    pub async fn save_state(&self) -> Result<BrowserState, BrowserError> {
        self.save_state_excluding(None).await
    }

    /// [`Self::save_state`] without `skip`: the session tab reads its own
    /// origin through its own document, so it must not be navigated twice.
    async fn save_state_excluding(&self, skip: Option<&str>) -> Result<BrowserState, BrowserError> {
        let mut state = self.save_cookies().await?;
        let origins: Vec<String> = self
            .recorded_origins()
            .await
            .into_iter()
            .filter(|origin| Some(origin.as_str()) != skip)
            .collect();
        state.origins = self.read_origins(&origins).await?;
        validate_state(&state)?;
        Ok(state)
    }

    /// Capture cookies plus the current tab's origin and every origin this
    /// client recorded. The active tab is read through its own document; other
    /// origins need a local-document page because `DOMStorage` can only address
    /// an origin that a frame is currently showing (measured on Chrome 159).
    pub async fn save_state_for_page(
        &self,
        page: &BrowserPage,
    ) -> Result<BrowserState, BrowserError> {
        self.check_page(page)?;
        if page.current_origin().await?.is_none() {
            return self.save_state().await;
        }
        // `storage_context` doubles as the capability probe: an engine without
        // `Storage.getStorageKeyForFrame` (Obscura v0.2.7) fails here with the
        // message the MCP fallback recognises, before a page is opened.
        let context = page.storage_context().await?;
        let collected = BrowserOriginState {
            origin: context.origin.clone(),
            local_storage: page.get_local_storage(&context.storage_key).await?,
            indexed_db: page.collect_indexed_db().await?,
        };
        let mut state = self.save_state_excluding(Some(&context.origin)).await?;
        state
            .origins
            .retain(|origin| origin.origin != collected.origin);
        state.origins.push(collected);
        validate_state(&state)?;
        Ok(state)
    }

    fn check_page(&self, page: &BrowserPage) -> Result<(), BrowserError> {
        if Arc::ptr_eq(&self.connection, &page.connection) {
            Ok(())
        } else {
            Err(BrowserError::InvalidArgument(
                "page does not belong to this browser connection".into(),
            ))
        }
    }

    /// Upstream `context.set_storage_state`: replace cookies and the storage of
    /// every origin in the file. Every origin is validated before the first
    /// cookie is cleared, so a malformed file changes nothing.
    pub async fn restore_state(&self, state: &BrowserState) -> Result<(), BrowserError> {
        let origins = state::prepare_restore(state)?;
        self.restore_cookies(state).await?;
        if origins.is_empty() {
            return Ok(());
        }
        self.restore_origins(None, &origins, None).await
    }

    /// Replace cookies and every origin in the file, using the session's own
    /// tab for its origin (no second navigation) and local-document pages for
    /// the rest.
    ///
    /// An engine without the CDP storage domains keeps the MCP
    /// `Runtime.evaluate` fallback: it answers with the `missing storage key`
    /// protocol error the fallback matches (D-035).
    pub async fn restore_state_for_page(
        &self,
        page: &BrowserPage,
        state: &BrowserState,
    ) -> Result<(), BrowserError> {
        self.check_page(page)?;
        let origins = state::prepare_restore(state)?;
        let active = if origins.is_empty() {
            None
        } else if self.storage_domains_supported(page).await? {
            page.storage_context().await.ok()
        } else {
            return Err(BrowserError::Protocol(
                "missing storage key for main frame".into(),
            ));
        };
        self.restore_cookies(state).await?;
        if origins.is_empty() {
            return Ok(());
        }
        self.restore_origins(Some(page), &origins, active.as_ref())
            .await
    }

    async fn restore_cookies(&self, state: &BrowserState) -> Result<(), BrowserError> {
        if state.cookies.len() > MAX_STATE_COOKIES {
            return Err(BrowserError::InvalidArgument(
                "too many cookies in browser state".into(),
            ));
        }
        let mut cookies = Vec::new();
        for value in &state.cookies {
            let mut cookie = serde_json::Map::new();
            for field in [
                "name",
                "value",
                "domain",
                "path",
                "secure",
                "httpOnly",
                "sameSite",
                "expires",
                "priority",
                "sameParty",
                "sourceScheme",
                "sourcePort",
                "partitionKey",
            ] {
                if let Some(field_value) = value.get(field) {
                    cookie.insert(field.to_owned(), field_value.clone());
                }
            }
            // Playwright writes the top-level site as a string; accept both
            // that and the raw CDP object this build used to write.
            if let Some(partition) = cookie.get("partitionKey") {
                let top_level = match partition {
                    Value::String(site) => Some(Value::String(site.clone())),
                    Value::Object(object) => object.get("topLevelSite").cloned(),
                    _ => None,
                };
                let Some(top_level) = top_level else {
                    return Err(BrowserError::InvalidArgument(
                        "invalid cookie partition key in browser state".into(),
                    ));
                };
                cookie.insert(
                    "partitionKey".to_owned(),
                    json!({ "topLevelSite": top_level }),
                );
            }
            if ["name", "value", "domain"]
                .iter()
                .any(|field| !cookie.get(*field).is_some_and(Value::is_string))
            {
                return Err(BrowserError::InvalidArgument(
                    "invalid cookie in browser state".into(),
                ));
            }
            cookies.push(Value::Object(cookie));
        }
        self.connection
            .send("Storage.clearCookies", json!({}), None)
            .await?;
        if !cookies.is_empty() {
            self.connection
                .send("Storage.setCookies", json!({"cookies":cookies}), None)
                .await?;
        }
        Ok(())
    }

    /// Write every prepared origin's storage, reusing `page` for `active`.
    async fn restore_origins(
        &self,
        page: Option<&BrowserPage>,
        origins: &[state::RestoreOrigin],
        active: Option<&StorageContext>,
    ) -> Result<(), BrowserError> {
        let mut deferred: Vec<&state::RestoreOrigin> = Vec::with_capacity(origins.len());
        for origin in origins {
            match (page, active) {
                (Some(page), Some(context)) if context.origin == origin.origin => {
                    page.replace_local_storage(&context.storage_key, &origin.local_storage)
                        .await?;
                    page.restore_indexed_db(&origin.indexed_db).await?;
                }
                _ => deferred.push(origin),
            }
        }
        if deferred.is_empty() {
            return Ok(());
        }
        let scratch = self.storage_page().await?;
        let outcome: Result<(), BrowserError> = async {
            for origin in deferred {
                let key = scratch.visit_origin(&origin.origin).await?;
                scratch
                    .replace_local_storage(&key, &origin.local_storage)
                    .await?;
                scratch.restore_indexed_db(&origin.indexed_db).await?;
            }
            Ok(())
        }
        .await;
        let _ = scratch.close().await;
        outcome
    }

    /// Read localStorage and IndexedDB for origins no frame can reach from a
    /// single document, through one local-document page.
    async fn read_origins(
        &self,
        origins: &[String],
    ) -> Result<Vec<BrowserOriginState>, BrowserError> {
        if origins.is_empty() {
            return Ok(Vec::new());
        }
        let scratch = self.storage_page().await?;
        let outcome: Result<Vec<BrowserOriginState>, BrowserError> = async {
            let mut collected = Vec::with_capacity(origins.len());
            for origin in origins {
                let key = scratch.visit_origin(origin).await?;
                collected.push(BrowserOriginState {
                    origin: origin.clone(),
                    local_storage: scratch.get_local_storage(&key).await?,
                    indexed_db: scratch.collect_indexed_db().await?,
                });
            }
            Ok(collected)
        }
        .await;
        let _ = scratch.close().await;
        outcome
    }

    /// Open a tab whose documents are produced by this process: every request
    /// is paused, the top-level document of the origin being visited is served
    /// from memory and everything else is aborted. A state file can therefore
    /// address an origin no tab shows without one byte leaving the machine
    /// (D-035 keeps `set_storage_state`'s cross-origin writes but not its
    /// network traffic).
    pub(super) async fn storage_page(&self) -> Result<BrowserPage, BrowserError> {
        let page = self.open_page(false).await?;
        if let Err(error) = page.enable_local_documents().await {
            let _ = page.close().await;
            return Err(error);
        }
        Ok(page)
    }

    /// Whether this engine implements the CDP storage domain at all. Chrome
    /// refuses the key of an opaque (`about:blank`) frame, which still proves
    /// the domain exists; Obscura answers `{}` for every frame.
    async fn storage_domains_supported(&self, page: &BrowserPage) -> Result<bool, BrowserError> {
        let frame_id = page.main_frame_id().await?;
        match page
            .raw(
                "Storage.getStorageKeyForFrame",
                json!({"frameId": frame_id}),
            )
            .await
        {
            Ok(value) => Ok(value
                .get("storageKey")
                .and_then(Value::as_str)
                .is_some_and(|key| !key.is_empty())),
            Err(BrowserError::Protocol(message)) if message.contains("opaque origin") => Ok(true),
            Err(error) => Err(error),
        }
    }

    pub async fn save_state_file(&self, path: impl AsRef<Path>) -> Result<(), BrowserError> {
        write_state_file(path.as_ref(), &self.save_state().await?).await
    }

    pub async fn save_state_file_for_page(
        &self,
        page: &BrowserPage,
        path: impl AsRef<Path>,
    ) -> Result<(), BrowserError> {
        write_state_file(path.as_ref(), &self.save_state_for_page(page).await?).await
    }

    pub async fn restore_state_file_for_page(
        &self,
        page: &BrowserPage,
        path: impl AsRef<Path>,
    ) -> Result<(), BrowserError> {
        let state = read_state_file(path.as_ref()).await?;
        self.restore_state_for_page(page, &state).await
    }

    pub async fn restore_state_file(&self, path: impl AsRef<Path>) -> Result<(), BrowserError> {
        let state = read_state_file(path.as_ref()).await?;
        self.restore_state(&state).await
    }

    pub async fn shutdown(mut self) -> Result<(), BrowserError> {
        // The kill and the profile removal are independent: a client that
        // connected to an external endpoint owns no child process but can still
        // own a throwaway profile, and nesting the removal under the child check
        // left those behind.
        if let Some(mut child) = self.owned_child.take() {
            // Lightpanda has no profile either, and nothing to flush.
            if self.owned_profile.is_none() && self.backend != BrowserBackend::Lightpanda {
                // Persistent profiles (Issue #122): request graceful close so
                // Chrome flushes SQLite cookie/storage databases and clears
                // `SingletonLock` before falling back to SIGKILL.
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    self.connection.send("Browser.close", json!({}), None),
                )
                .await;
                if tokio::time::timeout(Duration::from_secs(3), child.wait())
                    .await
                    .is_err()
                {
                    let _ = child.kill().await;
                }
            } else {
                let _ = child.kill().await;
            }
        }
        // After the kill: a tab still being parked then fails at once, while
        // an attached browser's tab is simply released.
        self.default_page.lock().await.take();
        if let Some(profile) = self.owned_profile.take() {
            discard_profile(&profile).await;
        }
        Ok(())
    }
}

impl Drop for BrowserClient {
    fn drop(&mut self) {
        self.origin_tracker.abort();
        if let Some(child) = &mut self.owned_child {
            let _ = child.start_kill();
        }
        // An abandoned client still owns a throwaway profile. Chrome's helper
        // processes release the files shortly after the parent dies, so retry
        // briefly instead of leaking a rustscrapling-cdp-* directory.
        if let Some(profile) = self.owned_profile.take() {
            remove_profile_blocking(&profile);
        }
    }
}
