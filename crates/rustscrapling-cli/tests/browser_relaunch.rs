//! A long-lived daemon relaunches a browser that died under it.
#![cfg(target_os = "linux")]
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn serve_pages() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.read(&mut [0u8; 2048]);
            let body =
                "<html><body><main><h1>relaunch fixture</h1><p>served</p></main></body></html>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    address
}

fn cli(args: &[&str], state: &Path, chrome: &std::ffi::OsStr) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rustscrapling"))
        .args(args)
        .env("RUSTSCRAPLING_DAEMON_STATE_FILE", state)
        .env("RUSTSCRAPLING_CHROME_PATH", chrome)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .output()
        .unwrap()
}

/// The kernel lists a child under the thread that spawned it.
fn browser_children(daemon_pid: &str) -> Vec<String> {
    std::fs::read_dir(format!("/proc/{daemon_pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|thread| std::fs::read_to_string(thread.path().join("children")).ok())
        .flat_map(|children| {
            children
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_daemon_relaunches_a_browser_that_was_killed() {
    let Some(chrome) = std::env::var_os("RUSTSCRAPLING_CHROME_PATH") else {
        eprintln!("skipped: RUSTSCRAPLING_CHROME_PATH is not set");
        return;
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rustscrapling-relaunch-{}-{stamp}",
        std::process::id()
    ));
    let state = root.join("private").join("daemon.json");
    let page = format!("http://{}/page", serve_pages());

    let started = cli(&["daemon", "start", "--direct"], &state, &chrome);
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let started: Value = serde_json::from_slice(&started.stdout).unwrap();
    let daemon_pid = started["daemon"]["status"]["pid"].to_string();

    let first = cli(
        &["auto", "--tier", "browser", &page, "--format", "json"],
        &state,
        &chrome,
    );
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let browsers = browser_children(&daemon_pid);
    assert!(!browsers.is_empty(), "the daemon owns a browser process");
    for pid in &browsers {
        let _ = Command::new("kill").args(["-KILL", pid]).status();
    }
    std::thread::sleep(Duration::from_millis(300));

    // The request that finds the dead browser may still fail; the daemon must
    // not stay broken after it.
    let mut recovered = None;
    for _ in 0..2 {
        let again = cli(
            &["auto", "--tier", "browser", &page, "--format", "json"],
            &state,
            &chrome,
        );
        if again.status.success() {
            recovered = Some(again);
            break;
        }
    }
    let stop = cli(&["daemon", "stop"], &state, &chrome);
    let recovered = recovered.expect("a later browser request succeeds after the browser died");
    let document: Value = serde_json::from_slice(&recovered.stdout).unwrap();
    assert_eq!(document["tier"], "browser", "{document}");
    assert!(document["content"]["text"]
        .as_str()
        .unwrap()
        .contains("relaunch fixture"));
    assert!(stop.status.success());
    let _ = std::fs::remove_dir_all(root);
}
