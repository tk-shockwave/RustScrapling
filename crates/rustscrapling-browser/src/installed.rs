//! Location of browsers installed by `rustscrapling install` (Plan C-05).
//!
//! The installer writes `<browsers_dir>/current.json`; every component that
//! looks for a browser (CLI fetch tiers, daemon, MCP, shell) consults it after
//! explicit configuration and before system-wide installations.

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Record file of the active Chrome installation.
pub const CHROME_RECORD: &str = "current.json";

/// Record of the active installation (`current.json`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallRecord {
    pub product: String,
    pub version: String,
    pub platform: String,
    pub url: String,
    pub sha256: String,
    /// How the checksum was established: `pinned`, `user` or `unpinned`.
    pub checksum_source: String,
    pub directory: PathBuf,
    pub executable: PathBuf,
}

/// `RUSTSCRAPLING_BROWSERS_PATH`, else the per-user data directory.
pub fn browsers_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RUSTSCRAPLING_BROWSERS_PATH").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let home = || {
        std::env::var_os("HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library").join("Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| home().map(|h| h.join(".local").join("share")))
    }?;
    Some(base.join("rustscrapling").join("browsers"))
}

pub fn read_record(dir: &Path) -> Option<InstallRecord> {
    let text = std::fs::read_to_string(dir.join(CHROME_RECORD)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Executable of the active Chrome installation, when it still exists.
pub fn installed_chrome() -> Option<PathBuf> {
    let record = read_record(&browsers_dir()?)?;
    record.executable.is_file().then_some(record.executable)
}

/// Opt-in discovery for an external Lightpanda 1.0 binary.
///
/// Lightpanda is AGPL-3.0 and is **never** bundled, linked, or downloaded by
/// `rustscrapling install`. Discovery is strictly opt-in:
/// 1. Explicit `--lightpanda-path` (`explicit_path`), if provided and pointing to a file.
/// 2. `RUSTSCRAPLING_LIGHTPANDA_PATH` environment variable, if set and pointing to a file.
/// 3. `lightpanda` on `PATH` **only** when `allow_path_lookup` is `true`
///    (i.e. when the caller explicitly requested the Lightpanda backend).
pub fn discover_lightpanda_binary(
    explicit_path: Option<&Path>,
    allow_path_lookup: bool,
) -> Option<PathBuf> {
    let env_path = std::env::var_os(crate::backend::LIGHTPANDA_PATH_ENV);
    let search_path = allow_path_lookup
        .then(|| std::env::var_os("PATH"))
        .flatten();
    find_lightpanda_binary(explicit_path, env_path, allow_path_lookup, search_path)
}

/// Pure opt-in Lightpanda binary resolver (testable without mutating process env).
pub fn find_lightpanda_binary(
    explicit_path: Option<&Path>,
    env_path: Option<OsString>,
    allow_path_lookup: bool,
    search_path: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(path) = explicit_path {
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    if let Some(path) = env_path
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(path);
    }
    if !allow_path_lookup {
        return None;
    }
    let name = if cfg!(windows) {
        "lightpanda.exe"
    } else {
        "lightpanda"
    };
    std::env::split_paths(&search_path?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lightpanda_discovery_is_strictly_opt_in_and_respects_precedence() {
        let root = std::env::temp_dir().join(format!("rs-find-lightpanda-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let on_path = root.join("bin");
        std::fs::create_dir_all(&on_path).unwrap();
        let name = if cfg!(windows) {
            "lightpanda.exe"
        } else {
            "lightpanda"
        };
        let explicit = root.join("explicit-lp");
        let env_bin = root.join("env-lp");
        let listed = on_path.join(name);
        for file in [&explicit, &env_bin, &listed] {
            std::fs::write(file, b"x").unwrap();
        }

        // Without explicit path, env var, or allow_path_lookup: never scans PATH.
        assert_eq!(
            find_lightpanda_binary(None, None, false, Some(on_path.as_os_str().to_owned())),
            None
        );

        // With allow_path_lookup = true: discovers binary on PATH.
        assert_eq!(
            find_lightpanda_binary(None, None, true, Some(on_path.as_os_str().to_owned())),
            Some(listed.clone())
        );

        // RUSTSCRAPLING_LIGHTPANDA_PATH wins over PATH even when allow_path_lookup = false.
        assert_eq!(
            find_lightpanda_binary(
                None,
                Some(env_bin.as_os_str().to_owned()),
                false,
                Some(on_path.as_os_str().to_owned()),
            ),
            Some(env_bin.clone())
        );

        // Explicit --lightpanda-path wins over env var and PATH.
        assert_eq!(
            find_lightpanda_binary(
                Some(&explicit),
                Some(env_bin.as_os_str().to_owned()),
                true,
                Some(on_path.as_os_str().to_owned()),
            ),
            Some(explicit.clone())
        );

        // Missing explicit path falls through to env var, then PATH (only if opted in).
        assert_eq!(
            find_lightpanda_binary(
                Some(&root.join("missing")),
                Some(env_bin.as_os_str().to_owned()),
                false,
                Some(on_path.as_os_str().to_owned()),
            ),
            Some(env_bin.clone())
        );
        assert_eq!(
            find_lightpanda_binary(
                Some(&root.join("missing")),
                None,
                false,
                Some(on_path.as_os_str().to_owned()),
            ),
            None
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}
