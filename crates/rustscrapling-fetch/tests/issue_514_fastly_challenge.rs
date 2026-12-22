//! Issue #514: PyPI's Fastly Client Challenge page (HTTP 200, 3 KB,
//! `_fs_ch_st_*` cookie) must not pass the HTTP tier as content. `auto`
//! escalates to the browser, and a browser that still sees the challenge
//! returns a typed `blocked` error.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rustscrapling_fetch::{
    challenge_detected, BrowserBackend, BrowserFuture, ContentInput, FetchErrorKind, FetchOptions,
    FetchResponse, FetchTier, Fetcher,
};
use rustscrapling_http::{HttpClient, HttpOptions, HttpRequest};

/// Body served by pypi.org on 2026-12-22 (Set-Cookie values are not kept).
const FASTLY_CHALLENGE: &[u8] = include_bytes!("fixtures/fastly_client_challenge.html");

fn html_headers() -> Vec<(String, String)> {
    vec![("content-type".into(), "text/html; charset=utf-8".into())]
}

fn http_client() -> HttpClient {
    HttpClient::new(HttpOptions {
        direct: true,
        retries: 0,
        timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
        ..HttpOptions::default()
    })
    .expect("http client")
}

fn serve_challenge_once() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: private, no-store\r\nSet-Cookie: _fs_ch_st_test=dummy; Max-Age=10; HttpOnly; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                FASTLY_CHALLENGE.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(FASTLY_CHALLENGE);
        }
    });
    format!("http://{addr}/project/smartdownsample/")
}

struct FixedBrowser {
    calls: Arc<AtomicUsize>,
    body: Vec<u8>,
}

impl BrowserBackend for FixedBrowser {
    fn fetch<'a>(&'a self, url: &'a str, _headed: bool) -> BrowserFuture<'a> {
        let calls = Arc::clone(&self.calls);
        let body = self.body.clone();
        let final_url = url.to_owned();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(
                FetchResponse::new(200, final_url, html_headers(), body, FetchTier::Browser)
                    .with_protocol("CDP"),
            )
        })
    }
}

#[test]
fn fastly_client_challenge_is_a_challenge_not_content() {
    let headers = html_headers();
    assert!(challenge_detected(&headers, FASTLY_CHALLENGE));
    let defect = ContentInput::new(
        200,
        &headers,
        FASTLY_CHALLENGE,
        FetchTier::Http,
        "https://pypi.org/project/smartdownsample/",
    )
    .defect()
    .expect("challenge page must not validate as content");
    assert_eq!(defect.kind, FetchErrorKind::Blocked, "{defect:?}");
}

#[test]
fn an_article_about_the_fastly_challenge_is_content() {
    let headers = html_headers();
    let article = format!(
        "<html><head><title>How Fastly's Client Challenge works</title></head><body><article><h1>Client Challenge</h1><p>{}</p><p>The page loads <code>/_fs-ch-abc/script.js</code> and shows \"A required part of this site couldn't load\" when it fails.</p></article></body></html>",
        "Fastly serves a small interstitial that runs a script, sets a cookie and reloads the page. ".repeat(40)
    );
    assert!(!challenge_detected(&headers, article.as_bytes()));
    assert!(ContentInput::new(
        200,
        &headers,
        article.as_bytes(),
        FetchTier::Http,
        "https://blog.example/fastly"
    )
    .defect()
    .is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_escalates_the_challenge_to_the_browser() {
    let url = serve_challenge_once();
    let page = format!(
        "<html><head><title>smartdownsample · PyPI</title></head><body><main><h1>smartdownsample 0.1.0</h1><p>{}</p></main></body></html>",
        "Smart downsampling of time series for plotting. ".repeat(20)
    )
    .into_bytes();
    let calls = Arc::new(AtomicUsize::new(0));
    let fetcher =
        Fetcher::new(http_client(), FetchOptions::default()).with_browser(Arc::new(FixedBrowser {
            calls: Arc::clone(&calls),
            body: page.clone(),
        }));

    let resp = fetcher
        .fetch(HttpRequest::get(url), FetchTier::Auto)
        .await
        .expect("browser tier serves the page");

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(resp.tier, FetchTier::Browser);
    assert_eq!(resp.body, page);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_challenge_the_browser_cannot_clear_is_blocked() {
    let url = serve_challenge_once();
    let calls = Arc::new(AtomicUsize::new(0));
    let fetcher =
        Fetcher::new(http_client(), FetchOptions::default()).with_browser(Arc::new(FixedBrowser {
            calls: Arc::clone(&calls),
            body: FASTLY_CHALLENGE.to_vec(),
        }));

    let err = fetcher
        .fetch(HttpRequest::get(url), FetchTier::Auto)
        .await
        .expect_err("a challenge page is never a success");

    assert!(calls.load(Ordering::SeqCst) >= 1);
    assert_eq!(err.kind, FetchErrorKind::Blocked, "{err:?}");
}
