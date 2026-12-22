//! Saving a crawl and picking it up again.

use super::*;

/// The current checkpoint identity format. Checkpoints without this marker are
/// read as the pre-fingerprint format; see [`legacy_checkpoint_hash`].
const FINGERPRINT_FORMAT: &str = "request-v1";

/// Largest `crawl-state.json` this build will parse. A resumed frontier is
/// bounded by `max_pages`, so a larger file is either corrupt or hostile.
const MAX_CHECKPOINT_BYTES: u64 = 64 * 1024 * 1024;

/// Why a checkpoint cannot be resumed. Every variant carries a message the
/// crawl reports verbatim instead of silently starting over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckpointError {
    /// The crawldir, state file or backup is not a plain directory/file.
    Unsafe(String),
    /// The state is unreadable, oversized, not JSON, or has the wrong shape.
    Corrupt(String),
    /// The state names a checkpoint format this build does not know.
    UnsupportedFormat(String),
    /// The state belongs to another crawl specification.
    Foreign(String),
    /// A queued request or stored hash is invalid.
    InvalidEntry(String),
}

impl std::fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsafe(message)
            | Self::Corrupt(message)
            | Self::UnsupportedFormat(message)
            | Self::Foreign(message)
            | Self::InvalidEntry(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for CheckpointError {}

/// The URL-only hash older RustScrapling checkpoints stored in
/// `visited_hashes`. Exposed so a legacy checkpoint fixture can be built
/// without duplicating the hash, and so callers can migrate their own state.
pub fn legacy_checkpoint_hash(url: &str) -> String {
    blake3::hash(url.as_bytes()).to_hex().to_string()
}

fn is_checkpoint_hash(value: &str) -> bool {
    if value.len() != 64 {
        return false;
    }
    for byte in value.bytes() {
        if !byte.is_ascii_hexdigit() || byte.is_ascii_uppercase() {
            return false;
        }
    }
    true
}

/// The old JSON checkpoint queue is an array of [url, depth] pairs. Rich
/// entries are JSON objects; GET-only checkpoints keep their exact shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum StoredRequest {
    Legacy((String, usize)),
    Rich {
        /// Boxed so a queue entry stays close to the legacy pair in size.
        request: Box<SpiderRequest>,
        depth: usize,
    },
}

#[derive(Clone, Debug)]
pub(super) struct QueuedRequest {
    pub(super) request: SpiderRequest,
    pub(super) depth: usize,
}

impl From<StoredRequest> for QueuedRequest {
    fn from(value: StoredRequest) -> Self {
        match value {
            StoredRequest::Legacy((url, depth)) => Self {
                request: SpiderRequest::new(url),
                depth,
            },
            StoredRequest::Rich { request, depth } => Self {
                request: *request,
                depth,
            },
        }
    }
}

impl From<QueuedRequest> for StoredRequest {
    fn from(value: QueuedRequest) -> Self {
        if value.request.is_legacy_shape() {
            StoredRequest::Legacy((value.request.url, value.depth))
        } else {
            StoredRequest::Rich {
                request: Box::new(value.request),
                depth: value.depth,
            }
        }
    }
}

pub(super) fn state_path(spec: &CrawlSpec) -> Option<PathBuf> {
    spec.crawldir
        .as_ref()
        .map(|dir| dir.join("crawl-state.json"))
}

pub(super) fn spec_hash(spec: &CrawlSpec) -> Result<String, String> {
    let bytes = serde_json::to_vec(spec).map_err(|e| format!("encoding crawl spec: {e}"))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

pub(super) fn restore(spec: &CrawlSpec) -> Result<Option<Progress>, CheckpointError> {
    let Some(path) = state_path(spec) else {
        return Ok(None);
    };
    if let Some(parent) = path.parent() {
        match std::fs::symlink_metadata(parent) {
            Ok(metadata) if !metadata.file_type().is_dir() => {
                let message = "crawldir must be a real directory, not a symlink";
                return Err(CheckpointError::Unsafe(message.into()));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                let message = format!("checking crawldir: {error}");
                return Err(CheckpointError::Corrupt(message));
            }
        }
    }
    // Recover the last intact checkpoint if Windows had to move the
    // previous file aside before an interrupted replacement.
    let backup = path.with_extension("json.bak");
    let mut last_error = None;
    for candidate in [&path, &backup] {
        let metadata = match std::fs::symlink_metadata(candidate) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                let message = format!("checking crawl state: {error}");
                return Err(CheckpointError::Corrupt(message));
            }
        };
        // Check symlink_metadata rather than following a malicious state-file
        // symlink. This also prevents accidentally reading unrelated files.
        if !metadata.file_type().is_file() {
            let message = "crawl state must be a regular file (not a symlink)";
            return Err(CheckpointError::Unsafe(message.into()));
        }
        if metadata.len() > MAX_CHECKPOINT_BYTES {
            let message = "crawl state exceeds the 64 MiB checkpoint limit";
            return Err(CheckpointError::Corrupt(message.into()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Migrate older state files written with a permissive umask before
            // reading URLs that can contain access tokens in their query.
            if metadata.permissions().mode() & 0o077 != 0 {
                let protect = std::fs::Permissions::from_mode(0o600);
                if let Err(error) = std::fs::set_permissions(candidate, protect) {
                    let message = format!("protecting crawl state: {error}");
                    return Err(CheckpointError::Corrupt(message));
                }
            }
        }
        let bytes = match std::fs::read(candidate) {
            Ok(bytes) => bytes,
            Err(error) => {
                last_error = Some(format!("reading crawl state: {error}"));
                continue;
            }
        };
        let progress = match serde_json::from_slice::<Progress>(&bytes) {
            Ok(progress) => progress,
            Err(error) => {
                last_error = Some(error.to_string());
                continue;
            }
        };
        match migrate(spec, progress) {
            Ok(progress) => return Ok(Some(progress)),
            // A state file that another specification (or a newer build)
            // owns must never be rewritten or ignored.
            Err(error @ CheckpointError::Foreign(_))
            | Err(error @ CheckpointError::UnsupportedFormat(_)) => return Err(error),
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    match last_error {
        Some(reason) => {
            let message = format!("invalid crawl state and backup: {reason}");
            Err(CheckpointError::Corrupt(message))
        }
        None => Ok(None),
    }
}

/// Validate a parsed checkpoint and migrate it to the current identity format.
fn migrate(spec: &CrawlSpec, mut progress: Progress) -> Result<Progress, CheckpointError> {
    if !progress.spec_hash.is_empty() {
        let expected = spec_hash(spec).map_err(CheckpointError::Corrupt)?;
        if progress.spec_hash != expected {
            let message = "checkpoint belongs to a different crawl specification";
            return Err(CheckpointError::Foreign(message.into()));
        }
    }
    validate_hashes(&progress.visited_hashes)?;
    validate_hashes(&progress.legacy_visited_hashes)?;
    if progress.queue.len() > spec.max_pages {
        let message = "crawl state queue exceeds max_pages";
        return Err(CheckpointError::InvalidEntry(message.into()));
    }
    for entry in &progress.queue {
        let depth = match entry {
            StoredRequest::Legacy((url, depth)) => {
                validate_checkpoint_url(spec, url)?;
                *depth
            }
            StoredRequest::Rich { request, depth } => {
                validate_checkpoint_url(spec, &request.url)?;
                *depth
            }
        };
        if depth > spec.max_depth {
            let message = "crawl state holds a request deeper than max_depth";
            return Err(CheckpointError::InvalidEntry(message.into()));
        }
    }
    match progress.fingerprint_format.as_str() {
        "" => {
            // Written before the format marker existed: try both readings. A
            // URL-only hash keeps filtering its page, and a request
            // fingerprint (written by an unmarked build) keeps doing so too.
            let mut legacy = std::mem::take(&mut progress.visited_hashes);
            legacy.append(&mut progress.legacy_visited_hashes);
            progress.legacy_visited_hashes = legacy;
        }
        FINGERPRINT_FORMAT => {}
        other => {
            let message = format!("unsupported crawl state fingerprint format: {other}");
            return Err(CheckpointError::UnsupportedFormat(message));
        }
    }
    Ok(progress)
}

fn validate_hashes(hashes: &[String]) -> Result<(), CheckpointError> {
    for hash in hashes {
        if is_checkpoint_hash(hash) {
            continue;
        }
        let message = "crawl state holds a malformed visited hash";
        return Err(CheckpointError::InvalidEntry(message.into()));
    }
    Ok(())
}

fn validate_checkpoint_url(spec: &CrawlSpec, raw: &str) -> Result<(), CheckpointError> {
    let url = match valid_url(raw) {
        Ok(url) => url,
        Err(_) => {
            let message = "crawl state holds a request with an invalid URL";
            return Err(CheckpointError::InvalidEntry(message.into()));
        }
    };
    if !host_allowed(spec, &url) {
        let message = "crawl state holds a request outside the allowed domains";
        return Err(CheckpointError::InvalidEntry(message.into()));
    }
    Ok(())
}

pub(super) fn persist(spec: &CrawlSpec, progress: &Progress) -> Result<(), String> {
    let Some(path) = state_path(spec) else {
        return Ok(());
    };
    for entry in &progress.queue {
        if let StoredRequest::Rich { request, .. } = entry {
            request
                .ensure_checkpoint_privacy(spec)
                .map_err(|err| err.to_string())?;
        }
    }
    let parent = path.parent().ok_or("state has no parent directory")?;
    let parent_existed = parent.exists();
    std::fs::create_dir_all(parent).map_err(|e| format!("creating crawldir: {e}"))?;
    if !std::fs::symlink_metadata(parent)
        .map_err(|e| format!("checking crawldir: {e}"))?
        .file_type()
        .is_dir()
    {
        return Err("crawldir must be a real directory, not a symlink".into());
    }
    #[cfg(unix)]
    if !parent_existed {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("protecting crawldir: {e}"))?;
    }
    // A unique, exclusively created temporary file cannot overwrite an
    // attacker-supplied symlink or a stale temp file from a prior crash.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pending = path.with_extension(format!("json.{}.{nonce}.tmp", std::process::id()));
    let mut data = progress.clone();
    data.spec_hash = spec_hash(spec)?;
    data.fingerprint_format = FINGERPRINT_FORMAT.to_string();
    let bytes = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&pending)
        .map_err(|e| format!("creating state: {e}"))?;
    let write_result = (|| -> Result<(), String> {
        file.write_all(&bytes)
            .map_err(|e| format!("writing state: {e}"))?;
        file.sync_all().map_err(|e| format!("syncing state: {e}"))
    })();
    drop(file);
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&pending);
        return Err(error);
    }
    #[cfg(windows)]
    {
        let backup = path.with_extension("json.bak");
        if path.exists() {
            if backup.exists() {
                std::fs::remove_file(&backup).map_err(|e| format!("removing old backup: {e}"))?;
            }
            std::fs::rename(&path, &backup).map_err(|e| format!("backing up state: {e}"))?;
        }
        if let Err(err) = std::fs::rename(&pending, &path) {
            if !path.exists() && backup.exists() {
                let _ = std::fs::rename(&backup, &path);
            }
            return Err(format!("saving state: {err}"));
        }
        if backup.exists() {
            std::fs::remove_file(backup).map_err(|e| format!("cleaning state backup: {e}"))?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(pending, path).map_err(|e| format!("saving state: {e}"))
    }
}

/// Upstream `CrawlerEngine._is_checkpoint_time`: the periodic save needs a
/// crawldir, an interval above zero, and an interval that has elapsed.
pub(super) fn checkpoint_due(spec: &CrawlSpec, since_last: Duration) -> bool {
    if spec.crawldir.is_none() || spec.checkpoint_interval_secs == 0.0 {
        return false;
    }
    since_last.as_secs_f64() >= spec.checkpoint_interval_secs
}

/// Write the current frontier so a paused or interrupted crawl can resume.
/// `visited` holds completed requests only; the scheduler snapshot keeps every
/// dispatched-but-unfinished request in the queue, so the next run fetches
/// those again instead of dropping them (upstream at-least-once, D-019).
pub(super) fn persist_progress(
    spec: &CrawlSpec,
    visited: &HashSet<String>,
    legacy_visited: &HashSet<String>,
    scheduler: &Scheduler,
) -> Result<(), String> {
    let mut fingerprints: Vec<String> = visited.iter().cloned().collect();
    fingerprints.sort();
    let mut legacy: Vec<String> = legacy_visited.iter().cloned().collect();
    legacy.sort();
    let snapshot = scheduler.snapshot();
    let mut queue = Vec::with_capacity(snapshot.entries.len());
    for entry in snapshot.entries {
        let queued = QueuedRequest {
            request: entry.request,
            depth: entry.depth,
        };
        queue.push(StoredRequest::from(queued));
    }
    persist(
        spec,
        &Progress {
            spec_hash: spec_hash(spec)?,
            fingerprint_format: FINGERPRINT_FORMAT.to_string(),
            visited_hashes: fingerprints,
            legacy_visited_hashes: legacy,
            queue,
        },
    )
}
