//! `rustscrapling install` (Plan C-05): install Chrome for Testing with version
//! and SHA-256 verification.
//!
//! Upstream `scrapling install` runs `playwright install chromium` and
//! `playwright install-deps chromium` (the latter uses the system package
//! manager and usually root). This command only writes into a per-user
//! directory: it downloads the Chrome for Testing archive over verified TLS,
//! checks its SHA-256 against a pinned manifest (or a user-supplied digest),
//! extracts it through a staging directory, smoke-runs `--version` (except on
//! Windows) and records the result in `current.json`. It never installs system packages; missing
//! shared libraries are reported with a hint instead. Every failure removes
//! the partial download and staging directory.

mod auto_install;
pub(crate) mod auto_update;
mod tar_gz;

use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, ValueEnum};
use futures_util::StreamExt;
use rustscrapling_browser::installed::{browsers_dir, read_record, InstallRecord, CHROME_RECORD};
use rustscrapling_http::{HttpClient, HttpOptions, HttpRequest};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const STREAM_BUF_BYTES: usize = 64 * 1024;

const MANIFEST: &str = include_str!("chrome_for_testing.json");
const KNOWN_GOOD: &str =
    "https://googlechromelabs.github.io/chrome-for-testing/known-good-versions-with-downloads.json";
const LAST_KNOWN_GOOD: &str =
    "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
/// Upper bound on what an archive may unpack to.
const MAX_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const STORAGE: &str = "https://storage.googleapis.com/chrome-for-testing-public";
const LISTING: &str = "https://googlechromelabs.github.io/chrome-for-testing";

/// `RUSTSCRAPLING_CFT_MIRROR` replaces both official hosts (for corporate
/// mirrors). Checksums are still enforced, so a mirror cannot alter builds.
fn mirrored(url: &str) -> String {
    match std::env::var("RUSTSCRAPLING_CFT_MIRROR") {
        Ok(mirror) if !mirror.is_empty() => {
            let mirror = mirror.trim_end_matches('/');
            url.replacen(STORAGE, mirror, 1)
                .replacen(LISTING, mirror, 1)
        }
        _ => url.to_owned(),
    }
}

// No doc comments on the variants: clap would switch `--help` to its long
// layout, which `scripts/check_docs_cli_schema.py` does not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Product {
    #[value(alias = "all")]
    Chrome,
}

#[derive(Args)]
pub struct InstallArgs {
    /// Browser to install: Chrome for Testing.
    #[arg(value_enum, default_value = "chrome")]
    product: Product,
    /// Chrome for Testing version: exact (e.g. 156.0.8078.80), "pinned"
    /// (the default, verified by this release) or "stable" (latest).
    #[arg(long, default_value = "pinned")]
    version: String,
    /// Expected SHA-256 of the archive (required for versions that are not
    /// pinned, unless --allow-unpinned).
    #[arg(long)]
    sha256: Option<String>,
    /// Accept an unpinned archive verified only by HTTPS (recorded as such).
    #[arg(long)]
    allow_unpinned: bool,
    /// Installation root (default: RUSTSCRAPLING_BROWSERS_PATH or the
    /// per-user data directory).
    #[arg(long)]
    dir: Option<PathBuf>,
    /// Reinstall even when this version is already installed.
    #[arg(short, long)]
    force: bool,
    /// Print what would be done (URL, checksum, paths, side effects) and exit.
    #[arg(long)]
    dry_run: bool,
    /// Override the platform: linux64, linux-arm64, mac-arm64, mac-x64, win64
    /// or win32.
    #[arg(long)]
    platform: Option<String>,
    /// Check installed browser status, missing libraries, and Chrome sandbox
    /// availability without downloading or installing anything.
    #[arg(long)]
    check: bool,
}

#[derive(Debug)]
pub(super) struct Failure {
    pub(super) kind: &'static str,
    pub(super) message: String,
    pub(super) hint: &'static str,
}

fn fail(kind: &'static str, message: impl Into<String>, hint: &'static str) -> Failure {
    Failure {
        kind,
        message: message.into(),
        hint,
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> String {
        json!({"schema_version":1,"error":{"kind":failure.kind,"message":failure.message,"hint":failure.hint}})
            .to_string()
    }
}

fn host_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("windows", "x86_64") => Some("win64"),
        ("windows", "x86") => Some("win32"),
        _ => None,
    }
}

fn require_host_platform() -> Result<&'static str, Failure> {
    host_platform().ok_or_else(|| {
        fail(
            "unsupported",
            format!(
                "Chrome for Testing has no build for {}/{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            "Install Chromium from your OS and set RUSTSCRAPLING_CHROME_PATH",
        )
    })
}

fn no_pinned_build(platform: &str) -> Failure {
    fail(
        "unsupported",
        format!("no pinned Chrome for Testing build for platform {platform}"),
        "Pass --version with --sha256, or install Chrome yourself and set RUSTSCRAPLING_CHROME_PATH",
    )
}

/// Executable inside the extracted archive, relative to the install directory.
fn executable_relative(platform: &str) -> PathBuf {
    match platform {
        "win64" | "win32" => PathBuf::from(format!("chrome-{platform}")).join("chrome.exe"),
        "mac-arm64" | "mac-x64" => PathBuf::from(format!("chrome-{platform}"))
            .join("Google Chrome for Testing.app")
            .join("Contents")
            .join("MacOS")
            .join("Google Chrome for Testing"),
        _ => PathBuf::from(format!("chrome-{platform}")).join("chrome"),
    }
}

struct Resolved {
    version: String,
    url: String,
    sha256: Option<String>,
    checksum_source: &'static str,
    size: Option<u64>,
}

fn pinned(platform: &str, version: Option<&str>) -> Option<Resolved> {
    let manifest: Value = serde_json::from_str(MANIFEST).ok()?;
    let entry = manifest["versions"].as_array()?.iter().find(|entry| {
        version.is_none_or(|v| entry["version"] == v) && entry["downloads"][platform].is_object()
    })?;
    let download = &entry["downloads"][platform];
    Some(Resolved {
        version: entry["version"].as_str()?.to_owned(),
        url: download["url"].as_str()?.to_owned(),
        sha256: Some(download["sha256"].as_str()?.to_owned()),
        checksum_source: "pinned",
        size: download["size"].as_u64(),
    })
}

fn client(timeout: Duration, max_body: usize) -> Result<HttpClient, Failure> {
    HttpClient::new(HttpOptions {
        impersonate: None,
        stealthy_headers: false,
        timeout,
        read_timeout: timeout,
        max_body_bytes: max_body,
        retry_on_status: true,
        ..HttpOptions::default()
    })
    .map_err(|e| {
        fail(
            "transport",
            e.message,
            "Check network access and proxy settings",
        )
    })
}

async fn fetch(url: &str, timeout: Duration, max_body: usize) -> Result<Vec<u8>, Failure> {
    let response = client(timeout, max_body)?
        .request(HttpRequest::get(url))
        .await
        .map_err(|e| {
            fail(
                e.kind.as_str(),
                format!("{url}: {}", e.message),
                "Check network access and proxy settings",
            )
        })?;
    if response.status != 200 {
        return Err(fail(
            "http_status",
            format!("{url}: HTTP {}", response.status),
            "The version or platform may not exist; check --version and --platform",
        ));
    }
    Ok(response.body)
}

/// Stream a large archive directly to `dest` while computing its SHA-256 digest
/// and enforcing `max_body` without buffering the full archive in memory.
async fn fetch_to_file(
    url: &str,
    dest: &Path,
    timeout: Duration,
    max_body: usize,
) -> Result<(String, u64), Failure> {
    let mut builder = wreq::Client::builder()
        .redirect(wreq::redirect::Policy::limited(10))
        .timeout(timeout)
        .read_timeout(timeout);
    if let Some(store) = rustscrapling_http::default_tls_cert_store().map_err(|e| {
        fail(
            e.kind.as_str(),
            e.message,
            "Check system trusted root certificates",
        )
    })? {
        builder = builder.tls_cert_store(store);
    }
    let client = builder.build().map_err(|e| {
        fail(
            "transport",
            e.to_string(),
            "Check network access and proxy settings",
        )
    })?;

    let mut attempt = 0u32;
    let response = loop {
        let resp = client.get(url).send().await.map_err(|e| {
            fail(
                "transport",
                format!("{url}: {e}"),
                "Check network access and proxy settings",
            )
        })?;
        let status = resp.status().as_u16();
        if status == 200 {
            break resp;
        }
        if matches!(status, 429 | 500 | 502 | 503 | 504) && attempt < 2 {
            attempt += 1;
            tokio::time::sleep(Duration::from_millis(200 * u64::from(attempt))).await;
            continue;
        }
        return Err(fail(
            "http_status",
            format!("{url}: HTTP {status}"),
            "The version or platform may not exist; check --version and --platform",
        ));
    };

    let file = std::fs::File::create(dest).map_err(io_failure)?;
    let mut writer = BufWriter::with_capacity(STREAM_BUF_BYTES, file);
    let mut hasher = Sha256::new();
    let mut total_bytes: u64 = 0;
    let max_bytes = max_body as u64;
    let mut stream = response.bytes_stream();

    let stream_result: Result<(), Failure> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| {
                fail(
                    "transport",
                    format!("{url}: {e}"),
                    "Check network access and proxy settings",
                )
            })?;
            total_bytes = total_bytes.saturating_add(chunk.len() as u64);
            if total_bytes > max_bytes {
                return Err(fail(
                    "body_too_large",
                    format!("{url}: response exceeded {max_body} bytes"),
                    "Refusing to download an oversized archive",
                ));
            }
            hasher.update(&chunk);
            writer.write_all(&chunk).map_err(io_failure)?;
        }
        writer.flush().map_err(io_failure)?;
        Ok(())
    }
    .await;

    if let Err(err) = stream_result {
        drop(writer);
        let _ = std::fs::remove_file(dest);
        return Err(err);
    }

    Ok((hex(&hasher.finalize()), total_bytes))
}

/// `--sha256`, lowercased and checked for shape.
fn user_digest(args: &InstallArgs) -> Result<Option<String>, Failure> {
    let digest = args.sha256.as_ref().map(|d| d.to_ascii_lowercase());
    if let Some(digest) = &digest {
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(fail(
                "invalid_arguments",
                "--sha256 must be 64 hexadecimal characters",
                "Pass the archive's SHA-256 digest",
            ));
        }
    }
    Ok(digest)
}

async fn resolve(args: &InstallArgs, platform: &str) -> Result<Resolved, Failure> {
    let user_digest = user_digest(args)?;
    let requested = match args.version.as_str() {
        "pinned" => None,
        other => Some(other),
    };
    if requested != Some("stable") {
        if let Some(mut resolved) = pinned(platform, requested) {
            if let Some(digest) = user_digest {
                if Some(&digest) != resolved.sha256.as_ref() {
                    return Err(fail(
                        "checksum",
                        format!(
                            "--sha256 differs from the pinned digest for {}",
                            resolved.version
                        ),
                        "Remove --sha256 or check the digest you were given",
                    ));
                }
            }
            resolved.checksum_source = "pinned";
            return Ok(resolved);
        }
        if requested.is_none() {
            return Err(no_pinned_build(platform));
        }
    }
    // Resolve the download URL from the Chrome for Testing JSON endpoints.
    let (endpoint, version) = match requested {
        Some("stable") => (LAST_KNOWN_GOOD, None),
        other => (KNOWN_GOOD, other),
    };
    let listing: Value = serde_json::from_slice(
        &fetch(&mirrored(endpoint), Duration::from_secs(60), 64 << 20).await?,
    )
    .map_err(|e| {
        fail(
            "parse",
            format!("Chrome for Testing listing: {e}"),
            "Retry later",
        )
    })?;
    let entry = match version {
        None => listing["channels"]["Stable"].clone(),
        Some(version) => listing["versions"]
            .as_array()
            .and_then(|all| all.iter().find(|entry| entry["version"] == version))
            .cloned()
            .ok_or_else(|| {
                fail(
                    "not_found",
                    format!("Chrome for Testing has no version {version}"),
                    "See the known-good versions list",
                )
            })?,
    };
    let version = entry["version"].as_str().unwrap_or_default().to_owned();
    let url = entry["downloads"]["chrome"]
        .as_array()
        .and_then(|downloads| downloads.iter().find(|d| d["platform"] == platform))
        .and_then(|d| d["url"].as_str())
        .ok_or_else(|| {
            fail(
                "not_found",
                format!("Chrome for Testing {version} has no {platform} build"),
                "Choose another version or platform",
            )
        })?
        .to_owned();
    if let Some(pinned) = pinned(platform, Some(&version)) {
        return Ok(pinned);
    }
    let (sha256, checksum_source) = match user_digest {
        Some(digest) => (Some(digest), "user"),
        None if args.allow_unpinned => (None, "unpinned"),
        None => {
            return Err(fail(
                "unverified",
                format!(
                "Chrome for Testing {version} ({platform}) has no pinned SHA-256 in this release"
            ),
                "Pass --sha256 DIGEST, or --allow-unpinned to rely on HTTPS only",
            ))
        }
    };
    Ok(Resolved {
        version,
        url,
        sha256,
        checksum_source,
        size: None,
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Validate a precomputed SHA-256 digest and byte size against expected values.
fn verify_digest_and_size(
    digest: &str,
    actual_size: u64,
    sha256: Option<&str>,
    size: Option<u64>,
) -> Result<String, Failure> {
    if let Some(expected) = sha256 {
        if digest != expected {
            return Err(fail(
                "checksum",
                format!("SHA-256 mismatch: expected {expected}, got {digest}"),
                "The download was altered or the pin is wrong; nothing was installed",
            ));
        }
    }
    if let Some(size) = size {
        if actual_size != size {
            return Err(fail(
                "checksum",
                format!("size mismatch: expected {size}, got {actual_size}"),
                "The download was altered; nothing was installed",
            ));
        }
    }
    Ok(digest.to_owned())
}

/// Stream-hash a file on disk and verify its SHA-256 and byte size.
#[allow(dead_code)]
fn verify_file(path: &Path, sha256: Option<&str>, size: Option<u64>) -> Result<String, Failure> {
    let mut reader = BufReader::with_capacity(
        STREAM_BUF_BYTES,
        std::fs::File::open(path).map_err(io_failure)?,
    );
    let mut hasher = Sha256::new();
    let mut buf = [0u8; STREAM_BUF_BYTES];
    let mut total: u64 = 0;
    loop {
        let n = reader.read(&mut buf).map_err(io_failure)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    let digest = hex(&hasher.finalize());
    verify_digest_and_size(&digest, total, sha256, size)
}

fn io_failure(error: std::io::Error) -> Failure {
    fail(
        "io",
        error.to_string(),
        "Check disk space and permissions of the install directory",
    )
}

/// Copy one archive member, spending from the shared unpacked-size budget.
fn copy_within(
    source: &mut impl Read,
    output: &mut std::fs::File,
    budget: &mut u64,
) -> Result<(), Failure> {
    let written =
        std::io::copy(&mut source.take(budget.saturating_add(1)), output).map_err(io_failure)?;
    *budget = budget.checked_sub(written).ok_or_else(|| {
        fail(
            "archive",
            "archive unpacks to more than the size limit",
            "Refusing to extract an oversized archive",
        )
    })?;
    Ok(())
}

/// Unpack a zip archive from any seekable reader into `destination`, writing at most `limit` bytes.
fn extract_reader<R: Read + Seek>(
    reader: R,
    destination: &Path,
    limit: u64,
) -> Result<u64, Failure> {
    let io = io_failure;
    let mut budget = limit;
    let mut zip = zip::ZipArchive::new(reader).map_err(|e| {
        fail(
            "archive",
            e.to_string(),
            "The download is not a valid zip archive",
        )
    })?;
    let mut files = 0;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| fail("archive", e.to_string(), "The archive is damaged"))?;
        // `enclosed_name` rejects absolute paths and `..` traversal.
        let relative = entry.enclosed_name().ok_or_else(|| {
            fail(
                "archive",
                format!(
                    "unsafe path in archive: {}",
                    entry.name().unwrap_or_default()
                ),
                "Refusing to extract outside the install directory",
            )
        })?;
        let target = destination.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(io)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        #[cfg(unix)]
        if entry.is_symlink() {
            // Symlink targets are short paths; never trust the declared size.
            let mut link = String::new();
            (&mut entry)
                .take(4096)
                .read_to_string(&mut link)
                .map_err(io)?;
            let resolved = target.parent().unwrap_or(destination).join(&link);
            if Path::new(&link).is_absolute()
                || !normalize(&resolved).starts_with(normalize(destination))
            {
                return Err(fail(
                    "archive",
                    format!(
                        "unsafe symlink in archive: {} -> {link}",
                        entry.name().unwrap_or_default()
                    ),
                    "Refusing to extract outside the install directory",
                ));
            }
            std::os::unix::fs::symlink(&link, &target).map_err(io)?;
            continue;
        }
        let mut output = std::fs::File::create(&target).map_err(io)?;
        copy_within(&mut entry, &mut output, &mut budget)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o755))
                .map_err(io)?;
        }
        files += 1;
    }
    Ok(files)
}

/// Unpack a zip archive from disk via a buffered file reader (zero full-archive RAM buffering).
fn extract_file(path: &Path, destination: &Path, limit: u64) -> Result<u64, Failure> {
    let file = std::fs::File::open(path).map_err(io_failure)?;
    extract_reader(
        BufReader::with_capacity(STREAM_BUF_BYTES, file),
        destination,
        limit,
    )
}

/// Unpack an in-memory zip archive into `destination`, writing at most `limit` bytes.
#[cfg(test)]
fn extract(archive: &[u8], destination: &Path, limit: u64) -> Result<u64, Failure> {
    extract_reader(std::io::Cursor::new(archive), destination, limit)
}

/// Lexical normalization (no filesystem access) for symlink containment.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn missing_libraries(executable: &Path) -> Vec<String> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    std::process::Command::new("ldd")
        .arg(executable)
        .output()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| line.contains("not found"))
                .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn side_effects(directory: &Path, root: &Path) -> Value {
    json!({
        "writes": [directory.to_string_lossy(), root.join("current.json").to_string_lossy()],
        "temporary": [root.join(".rustscrapling-install-*").to_string_lossy()],
        "network": ["googlechromelabs.github.io (version listing, only for unpinned versions)",
                    "storage.googleapis.com (archive download)"],
        "permissions": "current user only; no root, no system packages, no PATH or registry changes",
        "cleanup_on_failure": "partial download and staging directory are removed",
        "uninstall": format!("delete {}", directory.to_string_lossy()),
    })
}

/// `--dir`, else the per-user browsers directory.
fn install_root(args: &InstallArgs) -> Result<PathBuf, Failure> {
    args.dir.clone().or_else(browsers_dir).ok_or_else(|| {
        fail(
            "invalid_arguments",
            "cannot determine the per-user data directory",
            "Pass --dir or set RUSTSCRAPLING_BROWSERS_PATH",
        )
    })
}

fn runtime() -> Result<tokio::runtime::Runtime, Failure> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| fail("runtime", e.to_string(), "Retry"))
}

/// Make `record` the active installation under `root`, atomically.
fn write_record(root: &Path, file: &str, record: &InstallRecord) -> Result<(), Failure> {
    let temporary = root.join(format!(".{file}.tmp"));
    std::fs::write(
        &temporary,
        serde_json::to_vec_pretty(record).unwrap_or_default(),
    )
    .and_then(|()| std::fs::rename(&temporary, root.join(file)))
    .map_err(io_failure)
}

static CLI_NO_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record the process-wide `--no-input` flag for on-demand browser auto-install checks.
pub(crate) fn set_no_input(no_input: bool) {
    CLI_NO_INPUT.store(no_input, std::sync::atomic::Ordering::Relaxed);
}

/// Whether `--no-input` was passed to the CLI.
pub(crate) fn is_no_input() -> bool {
    CLI_NO_INPUT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether Chrome may be installed on demand in the current environment.
pub(crate) fn auto_install_allowed() -> bool {
    auto_install::AutoInstallPolicy::from_env(is_no_input()).is_allowed()
}

/// Install the pinned Chrome on demand and return its executable.
pub(crate) async fn auto_install_chrome() -> Result<PathBuf, (String, &'static str)> {
    auto_install::chrome()
        .await
        .map_err(|f| (f.message, f.hint))
}

/// Run the throttled startup auto-update check (zero network calls when opted out or throttled).
pub(crate) fn maybe_run_startup_auto_update(no_input: bool, no_auto_update: bool) {
    auto_update::maybe_run_startup_auto_update(no_input, no_auto_update);
}

pub fn run(args: InstallArgs) -> Result<(), String> {
    if args.check {
        run_check();
        return Ok(());
    }
    match args.product {
        Product::Chrome => run_chrome(args).map_err(String::from),
    }
}

fn run_check() {
    let sandbox = rustscrapling_browser::check_sandbox_availability();
    let no_sandbox_env = rustscrapling_browser::chrome_no_sandbox_from_env();
    let executable = rustscrapling_browser::installed::discover_chrome();
    let missing = executable
        .as_deref()
        .map(missing_libraries)
        .unwrap_or_default();
    let mut report = json!({
        "schema_version": 1,
        "status": "check",
        "product": "chrome-for-testing",
        "installed": executable.is_some(),
        "executable": executable.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "missing_libraries": missing,
        "chrome_sandbox": sandbox,
        "chrome_no_sandbox_env": no_sandbox_env,
    });
    if no_sandbox_env {
        report["warnings"] = json!([rustscrapling_browser::CHROME_SANDBOX_DISABLED_WARNING]);
    }
    println!("{report}");
}

/// `rustscrapling doctor`: report installed browser binaries, missing shared
/// libraries, and Chrome sandbox readiness (Issue #148).
pub fn run_doctor() -> Result<(), String> {
    let chrome = rustscrapling_browser::installed::discover_chrome();
    let chrome_missing = chrome.as_deref().map(missing_libraries).unwrap_or_default();
    let sandbox = rustscrapling_browser::check_sandbox_availability();
    let no_sandbox_env = rustscrapling_browser::chrome_no_sandbox_from_env();
    let probe_x = rustscrapling_sources::x::doctor::doctor_probe_x_env_enabled();
    let x_backends =
        rustscrapling_sources::x::doctor::collect_or_probe_x_backends_for_doctor(probe_x);
    let ok = chrome.is_some() && chrome_missing.is_empty() && (sandbox.usable || no_sandbox_env);
    let mut report = json!({
        "schema_version": 1,
        "ok": ok,
        "chrome": {
            "installed": chrome.is_some(),
            "executable": chrome.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "missing_libraries": chrome_missing,
        },
        "chrome_sandbox": sandbox,
        "chrome_no_sandbox_env": no_sandbox_env,
        "x_backends": x_backends.to_json(),
    });
    if no_sandbox_env {
        report["warnings"] = json!([rustscrapling_browser::CHROME_SANDBOX_DISABLED_WARNING]);
    }
    println!("{report}");
    Ok(())
}

/// One Chrome build and where it is installed.
struct Target {
    platform: String,
    resolved: Resolved,
    root: PathBuf,
    directory: PathBuf,
    executable: PathBuf,
}

/// What one installation did.
struct Installed {
    sha256: String,
    files: u64,
    missing_libraries: Vec<String>,
    /// `--version` output; empty on Windows and when the build cannot run on
    /// this host.
    reported_version: String,
}

impl Target {
    /// `root` becomes absolute: the installation record is read from other
    /// working directories.
    fn new(root: &Path, platform: &str, resolved: Resolved) -> Result<Self, Failure> {
        let root = std::path::absolute(root).map_err(io_failure)?;
        let directory = root.join(format!("chrome-{}-{platform}", resolved.version));
        Ok(Self {
            platform: platform.to_owned(),
            executable: directory.join(executable_relative(platform)),
            resolved,
            root,
            directory,
        })
    }

    fn is_active(&self) -> bool {
        self.executable.is_file()
            && read_record(&self.root).is_some_and(|record| record.executable == self.executable)
    }
}

/// Download, verify and activate `target`. `None` when it already is the
/// active installation and `force` is off. A failure leaves nothing behind.
async fn install(target: &Target, force: bool) -> Result<Option<Installed>, Failure> {
    if !force && target.is_active() {
        return Ok(None);
    }
    std::fs::create_dir_all(&target.root).map_err(io_failure)?;
    let staging = target
        .root
        .join(format!(".rustscrapling-install-{}", std::process::id()));
    let archive = target
        .root
        .join(format!(".rustscrapling-archive-{}.zip", std::process::id()));
    let result = install_through(target, force, &archive, &staging).await;
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&staging);
    result
}

async fn install_through(
    target: &Target,
    force: bool,
    archive: &Path,
    staging: &Path,
) -> Result<Option<Installed>, Failure> {
    let resolved = &target.resolved;
    let url = mirrored(&resolved.url);
    let _ = std::fs::remove_file(archive);
    eprintln!("Downloading {url}");
    let (digest, size) =
        fetch_to_file(&url, archive, Duration::from_secs(900), MAX_ARCHIVE_BYTES).await?;
    let sha256 = verify_digest_and_size(&digest, size, resolved.sha256.as_deref(), resolved.size)?;
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging).map_err(io_failure)?;
    let files = extract_file(archive, staging, MAX_EXTRACTED_BYTES)?;
    let relative = executable_relative(&target.platform);
    if !staging.join(&relative).is_file() {
        return Err(fail(
            "archive",
            format!("archive does not contain {}", relative.display()),
            "Choose another version or platform",
        ));
    }
    // Another process may have installed it meanwhile and be running it.
    if !force && target.is_active() {
        return Ok(None);
    }
    if target.directory.exists() {
        std::fs::remove_dir_all(&target.directory).map_err(io_failure)?;
    }
    std::fs::rename(staging, &target.directory).map_err(io_failure)?;
    let missing_libraries = missing_libraries(&target.executable);
    // Chrome on Windows does not print its version: `--version` opens a browser
    // window and the process stays.
    let runs_here = !cfg!(windows) && host_platform() == Some(target.platform.as_str());
    let reported_version = if runs_here && missing_libraries.is_empty() {
        reported_version(&target.executable)
    } else {
        String::new()
    };
    write_record(
        &target.root,
        CHROME_RECORD,
        &InstallRecord {
            product: "chrome-for-testing".into(),
            version: resolved.version.clone(),
            platform: target.platform.clone(),
            url: resolved.url.clone(),
            sha256: sha256.clone(),
            checksum_source: resolved.checksum_source.into(),
            directory: target.directory.clone(),
            executable: target.executable.clone(),
        },
    )?;
    Ok(Some(Installed {
        sha256,
        files,
        missing_libraries,
        reported_version,
    }))
}

/// How long [`reported_version`] keeps retrying an executable that is busy.
const BUSY_WAIT: Duration = Duration::from_secs(5);

/// `--version` of an executable this process has just written; empty when it
/// does not run.
///
/// Another thread that spawns a child at that moment can carry the write
/// descriptor into the child until its `exec`, and Linux refuses to run a file
/// open for writing (`ETXTBSY`). That state ends by itself, so it is waited
/// out here, before the browser is launched for real.
fn reported_version(executable: &Path) -> String {
    let started = std::time::Instant::now();
    loop {
        match std::process::Command::new(executable)
            .arg("--version")
            .output()
        {
            Err(e)
                if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && started.elapsed() < BUSY_WAIT =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(output) if output.status.success() => {
                return String::from_utf8_lossy(&output.stdout).trim().to_owned();
            }
            _ => return String::new(),
        }
    }
}

fn run_chrome(args: InstallArgs) -> Result<(), Failure> {
    let platform = match args.platform.as_deref() {
        Some(platform) => platform,
        None => require_host_platform()?,
    };
    if ![
        "linux64",
        "linux-arm64",
        "mac-arm64",
        "mac-x64",
        "win64",
        "win32",
    ]
    .contains(&platform)
    {
        return Err(fail(
            "invalid_arguments",
            format!("unknown platform {platform}"),
            "Use linux64, linux-arm64, mac-arm64, mac-x64, win64 or win32",
        ));
    }
    let root = install_root(&args)?;
    let runtime = runtime()?;
    let resolved = runtime.block_on(resolve(&args, platform))?;
    let target = Target::new(&root, platform, resolved)?;
    let resolved = &target.resolved;
    if args.dry_run {
        println!(
            "{}",
            json!({
                "schema_version": 1,
                "dry_run": true,
                "product": "chrome-for-testing",
                "version": resolved.version,
                "platform": platform,
                "url": resolved.url,
                "sha256": resolved.sha256,
                "checksum_source": resolved.checksum_source,
                "size": resolved.size,
                "directory": target.directory.to_string_lossy(),
                "executable": target.executable.to_string_lossy(),
                "side_effects": side_effects(&target.directory, &target.root),
            })
        );
        return Ok(());
    }
    let Some(installed) = runtime.block_on(install(&target, args.force))? else {
        println!(
            "{}",
            json!({"schema_version":1,"status":"already_installed","version":resolved.version,
                "executable":target.executable.to_string_lossy(),
                "chrome_sandbox": rustscrapling_browser::check_sandbox_availability(),
                "hint":"Pass --force to reinstall"})
        );
        return Ok(());
    };
    println!(
        "{}",
        json!({"schema_version":1,"status":"installed","version":resolved.version,"platform":platform,
            "sha256":installed.sha256,"checksum_source":resolved.checksum_source,"files":installed.files,
            "executable":target.executable.to_string_lossy(),"reported_version":installed.reported_version,
            "missing_libraries":installed.missing_libraries,
            "chrome_sandbox": rustscrapling_browser::check_sandbox_availability(),
            "hint": if installed.missing_libraries.is_empty() { Value::Null } else {
                json!("Install the listed shared libraries with your OS package manager (upstream runs `playwright install-deps`, which needs root)")
            },
            "side_effects": side_effects(&target.directory, &target.root)})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut buffer);
        for (name, data) in entries {
            zip.start_file(
                *name,
                zip::write::SimpleFileOptions::default().unix_permissions(0o755),
            )
            .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        buffer.into_inner()
    }

    #[test]
    fn manifest_has_pinned_builds_with_digests() {
        for platform in ["linux64", "linux-arm64", "mac-arm64", "mac-x64", "win64"] {
            let resolved = pinned(platform, None).expect(platform);
            assert_eq!(resolved.sha256.as_ref().unwrap().len(), 64);
            assert!(resolved
                .url
                .starts_with("https://storage.googleapis.com/chrome-for-testing-public/"));
            assert!(
                resolved.url.contains(&resolved.version)
                    && resolved.url.ends_with(&format!("chrome-{platform}.zip"))
            );
        }
    }

    #[test]
    fn extraction_rejects_traversal_and_keeps_modes() {
        let dir = std::env::temp_dir().join(format!("rs-install-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ok = archive(&[("chrome-linux64/chrome", b"#!/bin/sh\necho x\n")]);
        assert_eq!(extract(&ok, &dir, MAX_EXTRACTED_BYTES).ok(), Some(1));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("chrome-linux64/chrome"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        let bad = archive(&[("../escape", b"x")]);
        let error = extract(&bad, &dir, MAX_EXTRACTED_BYTES).err().unwrap();
        assert_eq!(error.kind, "archive");
        assert!(!dir.parent().unwrap().join("escape").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Linux refuses to run a file that is still open for writing (`ETXTBSY`).
    #[cfg(target_os = "linux")]
    #[test]
    fn the_version_check_waits_for_a_writer_to_close_the_executable() {
        use std::os::unix::fs::OpenOptionsExt;
        let executable =
            std::env::temp_dir().join(format!("rs-install-busy-{}", std::process::id()));
        let _ = std::fs::remove_file(&executable);
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&executable)
            .unwrap();
        writer
            .write_all(b"#!/bin/sh\necho 'chrome 1.0.0'\n")
            .unwrap();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(writer);
        });
        let reported = reported_version(&executable);
        closer.join().unwrap();
        std::fs::remove_file(&executable).unwrap();
        assert_eq!(reported, "chrome 1.0.0");
    }

    #[test]
    fn extraction_stops_at_the_size_limit() {
        let dir = std::env::temp_dir().join(format!("rs-install-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let two = archive(&[("a", b"1234"), ("b", b"5678")]);
        assert_eq!(extract(&two, &dir, 8).ok(), Some(2));
        let error = extract(&two, &dir, 7).err().unwrap();
        assert_eq!(error.kind, "archive");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn streaming_file_verify_and_extract_enforce_digest_and_limits() {
        let dir = std::env::temp_dir().join(format!("rs-install-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let zip_bytes = archive(&[("chrome-linux64/chrome", b"#!/bin/sh\necho ok\n")]);
        let zip_path = dir.join("archive.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();

        let expected = hex(&Sha256::digest(&zip_bytes));
        let verified = verify_file(&zip_path, Some(&expected), Some(zip_bytes.len() as u64))
            .expect("verify_file should succeed on matching digest and size");
        assert_eq!(verified, expected);

        let bad_digest = verify_file(&zip_path, Some(&"0".repeat(64)), None)
            .err()
            .unwrap();
        assert_eq!(bad_digest.kind, "checksum");

        let out_dir = dir.join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        assert_eq!(
            extract_file(&zip_path, &out_dir, MAX_EXTRACTED_BYTES).ok(),
            Some(1)
        );
        assert!(out_dir.join("chrome-linux64/chrome").is_file());

        let too_small = extract_file(&zip_path, &out_dir, 4).err().unwrap();
        assert_eq!(too_small.kind, "archive");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
