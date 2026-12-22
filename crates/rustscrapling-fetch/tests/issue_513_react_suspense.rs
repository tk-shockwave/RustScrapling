//! Issue #513: a Next.js page streams its article as a hidden segment and an
//! inline `$RC` call moves it into place. `auto` must return the article from
//! the HTTP tier, and must not return the `Loading...` fallback as the page.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rustscrapling_fetch::{
    BrowserBackend, BrowserFuture, ContentInput, FetchErrorKind, FetchOptions, FetchResponse,
    FetchTier, Fetcher,
};
use rustscrapling_http::{HttpClient, HttpOptions, HttpRequest};

const STREAMED: &str =
    include_str!("../../rustscrapling-extract/tests/fixtures/react_suspense_stream.html");
const RENDERED: &str = "<html><body><main><h1>Rendered</h1><p>The browser ran the scripts and the page shows its whole article, which is long enough to be read as an article and not as a placeholder. It goes on for a second sentence, and for a third one.</p></main></body></html>";

fn serve_once(body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read(&mut [0u8; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://{addr}/blog/style-dataset")
}

fn fetcher() -> Fetcher {
    let client = HttpClient::new(HttpOptions {
        direct: true,
        retries: 0,
        timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
        ..HttpOptions::default()
    })
    .expect("http client");
    Fetcher::new(client, FetchOptions::default())
}

struct CountingBrowser(Arc<AtomicUsize>);

impl BrowserBackend for CountingBrowser {
    fn fetch<'a>(&'a self, url: &'a str, _headed: bool) -> BrowserFuture<'a> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(FetchResponse::new(
                200,
                url.to_owned(),
                vec![("content-type".into(), "text/html; charset=utf-8".into())],
                RENDERED.as_bytes().to_vec(),
                FetchTier::Browser,
            )
            .with_protocol("CDP"))
        })
    }
}

/// Pages whose article never takes the place of the fallback.
fn unfinished_pages() -> [String; 2] {
    let hidden = STREAMED.find("<div hidden id=\"S:0\">").unwrap();
    [
        // The segment came, but the server gave up on the boundary.
        STREAMED.replace("$RC(\"B:0\",\"S:0\")", "$RX(\"B:0\",\"1\")"),
        // The stream ended before the segment.
        format!("{}</body></html>", &STREAMED[..hidden]),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_reads_the_streamed_article_without_a_browser() {
    let calls = Arc::new(AtomicUsize::new(0));
    let response = fetcher()
        .with_browser(Arc::new(CountingBrowser(Arc::clone(&calls))))
        .fetch(
            HttpRequest::get(serve_once(STREAMED.to_owned())),
            FetchTier::Auto,
        )
        .await
        .expect("the HTTP tier has the whole article");

    assert_eq!(response.tier, FetchTier::Http);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let markdown = ContentInput::new(
        response.status,
        &response.headers,
        &response.body,
        response.tier,
        &response.final_url,
    )
    .extract(None)
    .expect("usable page")
    .extracted
    .expect("extracted page")
    .markdown;
    assert!(markdown.contains("The last paragraph"), "{markdown}");
    assert!(!markdown.contains("Loading"), "{markdown}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_renders_a_page_that_stays_on_its_fallback() {
    for page in unfinished_pages() {
        let calls = Arc::new(AtomicUsize::new(0));
        let response = fetcher()
            .with_browser(Arc::new(CountingBrowser(Arc::clone(&calls))))
            .fetch(HttpRequest::get(serve_once(page)), FetchTier::Auto)
            .await
            .expect("the browser serves the page");
        assert_eq!(response.tier, FetchTier::Browser);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn the_fallback_alone_is_a_typed_failure() {
    let headers = [("content-type".to_owned(), "text/html".to_owned())];
    for page in unfinished_pages() {
        let input = ContentInput::new(
            200,
            &headers,
            page.as_bytes(),
            FetchTier::Http,
            "https://blog.example/style-dataset",
        );
        for error in [input.defect(), input.extract(None).err()] {
            assert_eq!(
                error.map(|error| error.kind),
                Some(FetchErrorKind::NeedsRendering)
            );
        }
    }
}

#[test]
fn a_short_page_without_a_pending_boundary_stays_a_page() {
    let headers = [("content-type".to_owned(), "text/html".to_owned())];
    let page = "<html><body><main><h1>Closed</h1><p>The office is closed on Monday.</p></main><script src=\"/a.js\"></script></body></html>";
    let input = ContentInput::new(
        200,
        &headers,
        page.as_bytes(),
        FetchTier::Http,
        "https://office.example/",
    );
    assert!(input.defect().is_none());
}
