//! Installing Chrome for Testing the first time a page needs a browser (#379).

use std::path::PathBuf;

use rustscrapling_browser::installed::browsers_dir;

use super::auto_update::{is_falsy, is_truthy};
use super::{fail, install, no_pinned_build, pinned, require_host_platform, Failure, Target};

/// What may forbid the installation. Read from the environment once, so the
/// rules are testable without touching it.
#[derive(Clone, Debug, Default)]
pub(super) struct AutoInstallPolicy {
    pub no_input_flag: bool,
    pub ci_env: Option<String>,
    pub no_auto_install_env: Option<String>,
    pub auto_install_env: Option<String>,
}

impl AutoInstallPolicy {
    pub(super) fn from_env(no_input_flag: bool) -> Self {
        Self {
            no_input_flag,
            ci_env: std::env::var("CI").ok(),
            no_auto_install_env: std::env::var("RUSTSCRAPLING_NO_AUTO_INSTALL").ok(),
            auto_install_env: std::env::var("RUSTSCRAPLING_AUTO_INSTALL").ok(),
        }
    }

    pub(super) fn is_allowed(&self) -> bool {
        !(self.no_input_flag
            || self.ci_env.as_deref().is_some_and(is_truthy)
            || self.no_auto_install_env.as_deref().is_some_and(is_truthy)
            || self.auto_install_env.as_deref().is_some_and(is_falsy))
    }
}

/// Install the pinned Chrome for this host and return its executable.
pub(super) async fn chrome() -> Result<PathBuf, Failure> {
    let platform = require_host_platform()?;
    let resolved = pinned(platform, None).ok_or_else(|| no_pinned_build(platform))?;
    let root = browsers_dir().ok_or_else(|| {
        fail(
            "invalid_arguments",
            "cannot determine the per-user browsers directory",
            "Set RUSTSCRAPLING_BROWSERS_PATH or run `rustscrapling install --dir <DIR>`",
        )
    })?;
    install_and_announce(&Target::new(&root, platform, resolved)?).await
}

async fn install_and_announce(target: &Target) -> Result<PathBuf, Failure> {
    eprintln!(
        "No browser found; installing Chrome for Testing {} once{} (RUSTSCRAPLING_NO_AUTO_INSTALL=1 disables this)",
        target.resolved.version,
        target
            .resolved
            .size
            .map(|bytes| format!(", a {} MB download", bytes / 1_000_000))
            .unwrap_or_default(),
    );
    if let Some(installed) = install(target, false).await? {
        eprintln!("Installed {}", target.executable.display());
        if !installed.missing_libraries.is_empty() {
            eprintln!(
                "Chrome needs shared libraries this system lacks: {}",
                installed.missing_libraries.join(", ")
            );
        }
    }
    Ok(target.executable.clone())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::install::{executable_relative, hex, host_platform, Resolved};
    use rustscrapling_browser::installed::read_record;
    use sha2::{Digest, Sha256};
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn every_opt_out_forbids_the_installation() {
        assert!(AutoInstallPolicy::default().is_allowed());
        for refused in [
            AutoInstallPolicy {
                no_input_flag: true,
                ..Default::default()
            },
            AutoInstallPolicy {
                ci_env: Some("true".into()),
                ..Default::default()
            },
            AutoInstallPolicy {
                no_auto_install_env: Some("1".into()),
                ..Default::default()
            },
            AutoInstallPolicy {
                auto_install_env: Some("0".into()),
                ..Default::default()
            },
        ] {
            assert!(!refused.is_allowed(), "{refused:?}");
        }
    }

    /// Serve `archive` for every request, counting them.
    async fn archive_server(archive: Vec<u8>) -> (String, Arc<AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/chrome.zip", listener.local_addr().unwrap());
        let downloads = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&downloads);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                let _ = stream.read(&mut [0u8; 4096]).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    archive.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&archive).await;
            }
        });
        (url, downloads)
    }

    fn chrome_archive(platform: &str) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(
            executable_relative(platform).to_string_lossy(),
            zip::write::SimpleFileOptions::default().unix_permissions(0o755),
        )
        .unwrap();
        zip.write_all(b"#!/bin/sh\necho 'Google Chrome for Testing 1.2.3.4'\n")
            .unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[tokio::test]
    async fn chrome_is_downloaded_once_and_recorded_as_the_installed_browser() {
        let platform = host_platform().expect("a supported test host");
        let root = std::env::temp_dir().join(format!("rs-auto-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let archive = chrome_archive(platform);
        let sha256 = hex(&Sha256::digest(&archive));
        let (url, downloads) = archive_server(archive).await;
        let target = |sha256: &str| {
            Target::new(
                &root,
                platform,
                Resolved {
                    version: "1.2.3.4".into(),
                    url: url.clone(),
                    sha256: Some(sha256.into()),
                    checksum_source: "pinned",
                    size: None,
                },
            )
            .unwrap_or_else(|e| panic!("{}", e.message))
        };

        let error = install_and_announce(&target(&"0".repeat(64)))
            .await
            .expect_err("a tampered archive is refused");
        assert_eq!(error.kind, "checksum");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

        for _ in 0..2 {
            let executable = install_and_announce(&target(&sha256))
                .await
                .unwrap_or_else(|e| panic!("{}", e.message));
            let record = read_record(&root).expect("the installation is recorded");
            assert_eq!(record.executable, executable);
            assert!(executable.is_file());
        }
        assert_eq!(
            downloads.load(Ordering::SeqCst),
            2,
            "refused once, installed once"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
