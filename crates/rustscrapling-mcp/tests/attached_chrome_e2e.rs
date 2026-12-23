//! An operator-managed Chrome attached with `cdp_url`, through the MCP executor.
//!
//! These tests run only when `RUSTSCRAPLING_CHROME_PATH` names a Chrome
//! executable (set by the CI `linux` job). Without it they print a skip note.
use rustscrapling_browser::{BrowserClient, LaunchOptions};
use rustscrapling_mcp::RustScraplingMcp;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
mod common;

use common::text;

const PAGE: &str = r#"<!doctype html><html><body><main>
<h1 id="title">Attached Chrome</h1><p id="js"></p>
<script>document.getElementById('js').textContent = 'rendered-by-js';</script>
</main></body></html>"#;

fn chrome_path() -> Option<std::path::PathBuf> {
    let path = std::path::PathBuf::from(std::env::var_os("RUSTSCRAPLING_CHROME_PATH")?);
    // A configured path that is not a usable file is a misconfiguration, not a
    // reason to skip silently.
    assert!(
        path.is_file(),
        "RUSTSCRAPLING_CHROME_PATH={} is not a file",
        path.display()
    );
    Some(path)
}

/// Serve one fixed page on loopback; returns the port.
async fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 8192];
                let size = stream.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..size]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let body = if path.starts_with("/favicon") {
                    String::new()
                } else {
                    PAGE.to_owned()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    port
}

async fn call(server: &RustScraplingMcp, tool: &str, args: Value) -> rmcp::model::CallToolResult {
    server
        .execute_tool(tool, args.as_object().unwrap().clone())
        .await
        .unwrap()
}

/// Launch the browser under test; the MCP server attaches to its CDP endpoint.
async fn start_chrome(path: std::path::PathBuf) -> BrowserClient {
    BrowserClient::launch(LaunchOptions::new(path))
        .await
        .expect("Chrome must start")
}

fn skip(test: &str) {
    eprintln!("{test}: skipped (set RUSTSCRAPLING_CHROME_PATH to a Chrome executable)");
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_once_renders_javascript() {
    let Some(path) = chrome_path() else {
        return skip("fetch_once_renders_javascript");
    };
    let port = serve().await;
    let browser = start_chrome(path).await;
    let handler = RustScraplingMcp::default();
    let fetched = call(
        &handler,
        "browser_fetch_once",
        json!({
            "url": format!("http://127.0.0.1:{port}/"),
            "cdp_url": browser.cdp_endpoint(),
            "extraction_type": "text",
        }),
    )
    .await;
    assert_eq!(fetched.is_error, Some(false), "{fetched:?}");
    let result = fetched.structured_content.unwrap();
    let content = result["content"][0].as_str().unwrap_or_default().to_owned();
    assert!(content.contains("Attached Chrome"), "{content}");
    // Only a browser that executed the inline script can see this text.
    assert!(content.contains("rendered-by-js"), "{content}");
    assert_eq!(result["status"], json!(200));
    browser.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn session_open_fetch_extract_and_screenshot() {
    let Some(path) = chrome_path() else {
        return skip("session_open_fetch_extract_and_screenshot");
    };
    let port = serve().await;
    let browser = start_chrome(path).await;
    let handler = RustScraplingMcp::default();
    let opened = call(
        &handler,
        "browser_open",
        json!({"session_id": "attached", "cdp_url": browser.cdp_endpoint()}),
    )
    .await;
    assert_eq!(opened.is_error, Some(false), "{opened:?}");

    let fetched = call(
        &handler,
        "browser_fetch",
        json!({
            "session_id": "attached",
            "url": format!("http://127.0.0.1:{port}/"),
            "extraction_type": "text",
            "main_content_only": false,
        }),
    )
    .await;
    assert_eq!(fetched.is_error, Some(false), "{fetched:?}");
    let fetched = fetched.structured_content.unwrap();
    assert_eq!(fetched["status"], json!(200), "{fetched}");
    let content = fetched["content"][0]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(content.contains("rendered-by-js"), "{content}");

    // The ARIA snapshot is the upstream `extract` default and runs in the
    // isolated utility world, so it also proves the JS bridge works.
    let extracted = call(
        &handler,
        "browser_extract",
        json!({"session_id": "attached", "extraction_type": "snapshot"}),
    )
    .await;
    assert_eq!(extracted.is_error, Some(false), "{extracted:?}");
    let snapshot = text(&extracted);
    assert!(snapshot.contains("Attached Chrome"), "{snapshot}");

    let shot = call(
        &handler,
        "browser_screenshot",
        json!({"session_id": "attached"}),
    )
    .await;
    assert_eq!(shot.is_error, Some(false), "{shot:?}");
    let blocks = serde_json::to_value(&shot.content).unwrap();
    let images = blocks
        .as_array()
        .expect("content array")
        .iter()
        .filter(|block| block["type"] == "image")
        .count();
    assert_eq!(images, 1, "{shot:?}");

    let closed = call(&handler, "close_session", json!({"session_id": "attached"})).await;
    assert_eq!(closed.is_error, Some(false), "{closed:?}");
    browser.shutdown().await.unwrap();
}
