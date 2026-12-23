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

/// The Chrome every entry point uses when the caller names none, taken from the
/// first of:
///
/// 1. `RUSTSCRAPLING_CHROME_PATH`
/// 2. the installation recorded by `rustscrapling install chrome`
/// 3. Chrome, Chromium, Brave or (on Windows) Edge on `PATH`
/// 4. the usual system locations of the same browsers
/// 5. the Playwright browser cache
pub fn discover_chrome() -> Option<PathBuf> {
    find_chrome(
        std::env::var_os("RUSTSCRAPLING_CHROME_PATH"),
        installed_chrome(),
        std::env::var_os("PATH"),
        SYSTEM_CHROMES,
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

#[cfg(windows)]
const CHROME_NAMES: &[&str] = &["chrome.exe", "brave.exe", "msedge.exe"];
#[cfg(not(windows))]
const CHROME_NAMES: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave",
    "brave-browser",
];

#[cfg(windows)]
const SYSTEM_CHROMES: &[&str] = &[
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
];
#[cfg(target_os = "macos")]
const SYSTEM_CHROMES: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
];
#[cfg(not(any(windows, target_os = "macos")))]
const SYSTEM_CHROMES: &[&str] = &[
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/opt/google/chrome/chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/usr/bin/brave-browser",
    "/opt/brave-bin/brave",
];

fn find_chrome(
    env_path: Option<OsString>,
    installed: Option<PathBuf>,
    search_path: Option<OsString>,
    system: &[&str],
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = search_path
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let on_path = CHROME_NAMES
        .iter()
        .flat_map(|name| dirs.iter().map(move |dir| dir.join(name)));
    env_path
        .map(PathBuf::from)
        .into_iter()
        .chain(installed)
        .chain(on_path)
        .chain(system.iter().map(PathBuf::from))
        .find(|path| path.is_file())
        .or_else(|| find_playwright_chrome(&home?.join(".cache").join("ms-playwright")))
}

fn find_playwright_chrome(playwright_dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(playwright_dir).ok()?;
    let mut full_chrome: Vec<PathBuf> = Vec::new();
    let mut headless_shell: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let dir = entry.path();
        if name_str.starts_with("chromium-") {
            let linux_bin = dir.join("chrome-linux").join("chrome");
            if linux_bin.is_file() {
                full_chrome.push(linux_bin);
            }
        } else if name_str.starts_with("chromium_headless_shell-") {
            if let Ok(sub_entries) = std::fs::read_dir(&dir) {
                for sub in sub_entries.flatten() {
                    let sub_name = sub.file_name();
                    if sub_name
                        .to_str()
                        .is_some_and(|s| s.starts_with("chrome-headless-shell-"))
                    {
                        let bin = sub.path().join("chrome-headless-shell");
                        if bin.is_file() {
                            headless_shell.push(bin);
                        }
                    }
                }
            }
        }
    }
    full_chrome.sort();
    if let Some(newest) = full_chrome.pop() {
        return Some(newest);
    }
    headless_shell.sort();
    headless_shell.pop()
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
    fn chrome_is_taken_from_the_first_place_that_has_one() {
        let root = std::env::temp_dir().join(format!("rs-find-chrome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = root.join("home/.cache/ms-playwright");
        let file = |path: PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
            path
        };
        let env = file(root.join("env-chrome"));
        let installed = file(root.join("installed-chrome"));
        let brave = if cfg!(windows) { "brave.exe" } else { "brave" };
        let on_path = file(root.join("bin").join(brave));
        let system = file(root.join("system-chrome"));
        let full = file(cache.join("chromium-1259/chrome-linux/chrome"));
        let shell = file(cache.join(
            "chromium_headless_shell-1259/chrome-headless-shell-linux64/chrome-headless-shell",
        ));

        let find = || {
            find_chrome(
                Some(env.clone().into_os_string()),
                Some(installed.clone()),
                Some(root.join("bin").into_os_string()),
                &[system.to_str().unwrap()],
                Some(root.join("home")),
            )
        };
        // Each place is used once the ones before it are gone.
        for expected in [&env, &installed, &on_path, &system, &full, &shell] {
            assert_eq!(find().as_ref(), Some(expected));
            std::fs::remove_file(expected).unwrap();
        }
        assert_eq!(find(), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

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
