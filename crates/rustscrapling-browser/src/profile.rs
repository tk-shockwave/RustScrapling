//! Throwaway profile directories and their removal.

use super::*;

/// Removes a throwaway profile if a launch future is cancelled before
/// `BrowserClient` takes ownership (e.g. a daemon stopping mid-warmup).
pub(super) struct ProfileCleanupGuard(pub(super) Option<PathBuf>);

impl ProfileCleanupGuard {
    pub(super) fn take(&mut self) -> Option<PathBuf> {
        self.0.take()
    }
}

impl Drop for ProfileCleanupGuard {
    fn drop(&mut self) {
        if let Some(profile) = self.0.take() {
            std::thread::spawn(move || remove_profile_blocking(&profile));
        }
    }
}

/// A launch that never produced a client has no owner, so it cannot rely on
/// `Drop`; it deletes the profile with the same patience and then renames what
/// is left, which is what stopped failed launches from accumulating.
pub(super) async fn discard_profile(profile: &Path) {
    for attempt in 0..30 {
        match tokio::fs::remove_dir_all(profile).await {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt < 29 => sleep(Duration::from_millis(100)).await,
            Err(_) => break,
        }
    }
    let _ = tokio::fs::rename(profile, abandoned_name(profile)).await;
}

/// Chrome's renderer and utility processes release profile files well after
/// the browser process is reaped, so a short fixed budget left roughly a
/// quarter of one-shot clients behind. Three seconds of 100 ms attempts covers
/// the observed latency; anything still stuck is renamed so the daemon sweep
/// can collect it later instead of being mistaken for a live profile.
pub(super) fn remove_profile_blocking(profile: &Path) {
    for attempt in 0..30 {
        match std::fs::remove_dir_all(profile) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt < 29 => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = std::fs::rename(profile, abandoned_name(profile));
}

/// Marks a profile that outlived its owner, so the sweep can remove it without
/// waiting for the six-hour staleness window.
fn abandoned_name(profile: &Path) -> std::path::PathBuf {
    let mut name = profile.file_name().unwrap_or_default().to_os_string();
    name.push(".abandoned");
    profile.with_file_name(name)
}
