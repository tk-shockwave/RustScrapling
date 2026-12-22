//! Starting a browser process and finding its endpoint.

use super::*;

/// The `--window-size` switch every launch starts with. Chrome reports the
/// window, not the emulated viewport, through `window.outerWidth`/
/// `outerHeight`, so a window smaller than the 1920x1080 `screen` upstream
/// fixes is a contradiction a detector can read. Each page still resizes it to
/// its own viewport (`BrowserPage::align_window_with_screen`).
pub(super) fn window_size_switch() -> String {
    format!(
        "--window-size={},{}",
        UPSTREAM_VIEWPORT.0, UPSTREAM_VIEWPORT.1
    )
}

/// A launched browser (Chrome, or Obscura and, on Linux, its workers) must not
/// outlive the process that owns it. `kill_on_drop` only runs when this
/// process unwinds normally; a caller's timeout (SIGTERM), a crash or a test
/// binary that exits with the client still alive would leave the browser
/// running, so on Linux the kernel kills it when the spawning thread exits.
/// The thread that launches a browser is the runtime thread that owns the
/// client, which lives as long as the client.
pub(super) fn die_with_parent(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        const PR_SET_PDEATHSIG: std::os::raw::c_int = 1;
        const SIGKILL: std::os::raw::c_ulong = 9;
        let parent = std::process::id() as std::os::raw::c_int;
        // SAFETY: between fork and exec only async-signal-safe calls happen
        // (prctl, getppid, _exit).
        unsafe {
            cmd.pre_exec(move || {
                if prctl(PR_SET_PDEATHSIG, SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The parent may have died before prctl took effect.
                if getppid() != parent {
                    _exit(1);
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cmd;
    }
}

// Declared directly instead of through the `libc` crate: adding a dependency
// would change Cargo.lock for three functions that are already linked by std.
#[cfg(target_os = "linux")]
extern "C" {
    fn prctl(option: std::os::raw::c_int, ...) -> std::os::raw::c_int;
    fn getppid() -> std::os::raw::c_int;
    fn _exit(status: std::os::raw::c_int) -> !;
}

/// The `--proxy-server` value itself must be credential-free: it is a command
/// line, readable by every process of this user. Credentials travel separately
/// ([`LaunchOptions::proxy_auth`]) and are answered over CDP.
pub(super) fn validate_proxy(proxy: Option<&str>) -> Result<(), BrowserError> {
    if proxy.is_some_and(|proxy| {
        proxy.contains('@')
            || proxy
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
    }) {
        return Err(BrowserError::InvalidArgument(
            "proxy must be a host:port or proxy URL without credentials; pass them as username/password".into(),
        ));
    }
    Ok(())
}

/// Start the D-027 egress guard for a launch.
///
/// A caller-supplied proxy is refused in combination with the guard: the proxy
/// resolves the destination itself, so the checked addresses would not be the
/// ones dialled (D-024). The launched browsers use the guard's peer-owner gate:
/// Chrome's `--proxy-server` cannot carry credentials, and the pinned Obscura
/// build does not send `Proxy-Authorization` for plain-http requests (see
/// `docs/DECISIONS.md` D-027). [`NetGuard::with_proxy_token`] stays available
/// for callers whose client can send proxy credentials.
pub(super) async fn start_net_guard(
    guard: &Option<NetGuard>,
    proxy: Option<&str>,
) -> Result<Option<RunningNetGuard>, BrowserError> {
    match guard {
        None => Ok(None),
        Some(_) if proxy.is_some() => Err(BrowserError::InvalidArgument(
            "a destination guard cannot be combined with a proxy: the proxy would resolve the destination itself".into(),
        )),
        Some(guard) => Ok(Some(guard.clone().start().await?)),
    }
}

/// Switches that would replace the guard's proxy in a Chrome launch.
///
/// `--no-proxy-server`, a PAC URL and auto-detect win over `--proxy-server` by
/// Chrome's own precedence rules, so appending the guard's switches later
/// cannot neutralise them; the rest are refused as well because no caller needs
/// them behind a guard. WebRTC switches are *not* here: upstream's
/// `block_webrtc` legitimately passes them, and the guard appends its own
/// values afterwards, which is the one Chrome keeps.
const GUARD_OVERRIDING_SWITCHES: &[&str] = &[
    "--proxy-server",
    "--proxy-bypass-list",
    "--proxy-pac-url",
    "--no-proxy-server",
    "--proxy-auto-detect",
    "--enable-quic",
];

/// The first `extra_args` switch that would override the destination guard.
///
/// Chrome keeps the last occurrence of a switch, so silently appending the
/// guard's flags is not enough: a caller that passes `--proxy-server` would
/// otherwise disable the guard without an error.
pub(super) fn guard_overriding_switch(args: &[String]) -> Option<&str> {
    args.iter().find_map(|arg| {
        let name = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
        GUARD_OVERRIDING_SWITCHES
            .iter()
            .any(|switch| name.eq_ignore_ascii_case(switch))
            .then_some(name)
    })
}

pub(super) async fn private_temp_dir() -> Result<PathBuf, BrowserError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let base = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..16 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("rustscrapling-cdp-{pid}-{nanos}-{seq}"));
        match tokio::fs::create_dir(&dir).await {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(BrowserError::Io(error.to_string())),
        }
    }
    Err(BrowserError::Io(
        "failed to create a unique temporary browser profile directory".into(),
    ))
}

/// `obscura serve --ready-file` atomically writes
/// `{"pid":..,"host":"127.0.0.1","port":N,"websocket_path":"/devtools/browser"}`
/// once V8 is initialized and the port is bound.
/// Startup polling backoff shared by the Obscura / Chrome ready waits:
/// start at 5 ms and double up to the 100 ms cadence (5, 10, 20, 40, 80, 100 ms)
/// so a ready `DevToolsActivePort` / `ready.json` is detected faster on cold
/// launch without busy-spinning for the whole wait.
pub(super) fn startup_poll_interval(attempt: usize) -> Duration {
    let shift = attempt.min(5) as u32;
    Duration::from_millis((5u64 << shift).min(100))
}

pub(super) async fn read_obscura_ready_file(
    path: &Path,
    child: &mut Child,
) -> Result<String, BrowserError> {
    for attempt in 0..160 {
        if let Ok(contents) = tokio::fs::read_to_string(path).await {
            if let Some(endpoint) = parse_obscura_ready(&contents) {
                return Ok(endpoint);
            }
        }
        if child
            .try_wait()
            .map_err(|e| BrowserError::Io(e.to_string()))?
            .is_some()
        {
            return Err(BrowserError::Io(
                "Obscura exited before opening a CDP port".into(),
            ));
        }
        sleep(startup_poll_interval(attempt)).await;
    }
    Err(BrowserError::Timeout("Obscura ready file".into()))
}

/// Lightpanda names the port it bound in its `server running` log line. The
/// rest of its stderr is discarded, so a chatty page cannot fill the pipe.
pub(super) async fn read_lightpanda_endpoint(child: &mut Child) -> Result<String, BrowserError> {
    use tokio::io::AsyncBufReadExt;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| BrowserError::Io("Lightpanda stderr is not captured".into()))?;
    let mut lines = tokio::io::BufReader::new(stderr).lines();
    let mut last = String::new();
    let endpoint = tokio::time::timeout(LIGHTPANDA_STARTUP_TIMEOUT, async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(endpoint) = parse_lightpanda_ready(&line) {
                return Some(endpoint);
            }
            last = line;
        }
        None
    })
    .await
    .map_err(|_| BrowserError::Timeout("Lightpanda startup".into()))?
    .ok_or_else(|| {
        BrowserError::Io(format!(
            "Lightpanda exited before opening a CDP port: {last}"
        ))
    })?;
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut lines.into_inner(), &mut tokio::io::sink()).await;
    });
    Ok(endpoint)
}

const LIGHTPANDA_STARTUP_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn parse_lightpanda_ready(line: &str) -> Option<String> {
    if !line.contains("server running") {
        return None;
    }
    let address = line
        .split_whitespace()
        .find_map(|field| field.strip_prefix("address="))?;
    let address: std::net::SocketAddr = address.parse().ok()?;
    (address.port() != 0).then(|| format!("ws://{address}/"))
}

pub(super) fn parse_obscura_ready(contents: &str) -> Option<String> {
    let ready: Value = serde_json::from_str(contents).ok()?;
    let port = u16::try_from(ready.get("port")?.as_u64()?).ok()?;
    let path = ready
        .get("websocket_path")
        .and_then(Value::as_str)
        .unwrap_or("/devtools/browser");
    if port == 0 || !path.starts_with("/devtools/browser") {
        return None;
    }
    // Always connect over loopback; the server was told to bind there.
    Some(format!("ws://127.0.0.1:{port}{path}"))
}

/// The last bytes Chrome wrote to stderr, kept so a launch that never opens
/// its CDP port says why (sandbox, D-Bus, missing library) instead of only
/// "timeout". The pipe is drained for the whole life of the process: an
/// unread pipe would block Chrome once the kernel buffer fills.
pub(super) struct StderrTail(pub(super) Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>);

impl StderrTail {
    const LIMIT: usize = 4096;

    pub(super) fn drain(stderr: Option<tokio::process::ChildStderr>) -> Self {
        let tail = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        if let Some(mut stderr) = stderr {
            let sink = Arc::clone(&tail);
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut buf = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut tail = sink.lock().unwrap_or_else(|e| e.into_inner());
                    tail.extend(&buf[..n]);
                    let excess = tail.len().saturating_sub(Self::LIMIT);
                    tail.drain(..excess);
                }
            });
        }
        Self(tail)
    }

    /// Append the captured stderr to a launch error. Waits briefly so output
    /// written just before a crash is not lost to the reader task.
    pub(super) async fn annotate(&self, error: BrowserError) -> BrowserError {
        sleep(Duration::from_millis(100)).await;
        let bytes: Vec<u8> = {
            let tail = self.0.lock().unwrap_or_else(|e| e.into_inner());
            tail.iter().copied().collect()
        };
        let text = String::from_utf8_lossy(&bytes);
        classify_launch_stderr(error, &text)
    }
}

/// Annotate a Chrome launch error with captured stderr, upgrading sandbox
/// refusal diagnostics (`Running as root without --no-sandbox` / `No usable
/// sandbox`) into [`BrowserError::SandboxUnavailable`] (Issue #148).
pub fn classify_launch_stderr(error: BrowserError, stderr: &str) -> BrowserError {
    let text = stderr.trim();
    if text.is_empty() {
        return error;
    }
    let with = |message: String| {
        format!(
            "{message}; Chrome stderr (last {} bytes): {text}",
            stderr.len()
        )
    };
    if is_sandbox_launch_failure(text) {
        let base = match error {
            BrowserError::Timeout(message)
            | BrowserError::Io(message)
            | BrowserError::SandboxUnavailable(message) => message,
            other => other.to_string(),
        };
        return BrowserError::SandboxUnavailable(with(base));
    }
    match error {
        BrowserError::Timeout(message) => BrowserError::Timeout(with(message)),
        BrowserError::Io(message) => BrowserError::Io(with(message)),
        other => other,
    }
}

pub(super) async fn read_debugging_endpoint(
    profile: &Path,
    child: &mut Child,
) -> Result<String, BrowserError> {
    let path = profile.join("DevToolsActivePort");
    let started = std::time::Instant::now();
    for attempt in 0.. {
        if let Ok(contents) = tokio::fs::read_to_string(&path).await {
            let mut lines = contents.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                if port.parse::<u16>().is_ok() && path.starts_with("/devtools/browser/") {
                    return Ok(format!("ws://127.0.0.1:{port}{path}"));
                }
            }
        }
        if child
            .try_wait()
            .map_err(|e| BrowserError::Io(e.to_string()))?
            .is_some()
        {
            return Err(BrowserError::Io(
                "Chrome exited before opening a CDP port".into(),
            ));
        }
        if started.elapsed() >= CHROME_STARTUP_TIMEOUT {
            break;
        }
        sleep(startup_poll_interval(attempt)).await;
    }
    Err(BrowserError::Timeout(format!(
        "Chrome DevToolsActivePort after {:.1} s",
        started.elapsed().as_secs_f64()
    )))
}

/// How long a launched Chrome may take to write `DevToolsActivePort`:
/// Playwright's launch `timeout` default, 30 s. The former budget of 130 polls
/// (about 12.75 s) was shorter, and on a cold CI runner Chrome was still
/// starting — logging to stderr — when it ran out (issue #49).
const CHROME_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
