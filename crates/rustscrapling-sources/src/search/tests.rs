use super::*;
use rustscrapling_http::HttpOptions;
use std::sync::Arc;

/// A reply delay past `OUT_OF_REACH`.
const STALL: std::time::Duration = std::time::Duration::from_secs(60);
/// For the timers that a test expects not to fire. If one does, the outcome of
/// the attempt changes, so these tests need no clock of their own.
const OUT_OF_REACH: std::time::Duration = std::time::Duration::from_secs(30);

fn spawn_mock_search_server(routes: Vec<(String, String, String)>) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                    break;
                }
            }
            let path = line.split_whitespace().nth(1).unwrap_or("/");
            let (status, body) = routes
                .iter()
                .find(|(prefix, _, _)| path.starts_with(prefix.as_str()))
                .map(|(_, s, b)| (s.as_str(), b.as_str()))
                .unwrap_or(("404 Not Found", "not found"));
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.read(&mut [0u8; 1]);
        }
    });
    format!("http://{addr}")
}

fn spawn_delayed_mock_search_server(
    routes: Vec<(String, std::time::Duration, String, String)>,
) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let routes = Arc::new(routes);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let routes = Arc::clone(&routes);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/");
                let (delay, status, body) = routes
                    .iter()
                    .find(|(prefix, _, _, _)| path.starts_with(prefix.as_str()))
                    .map(|(_, d, s, b)| (*d, s.as_str(), b.as_str()))
                    .unwrap_or((std::time::Duration::ZERO, "404 Not Found", "not found"));
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.read(&mut [0u8; 1]);
            });
        }
    });
    format!("http://{addr}")
}

#[test]
fn builds_rustxng_search_url_with_format_categories_and_language() {
    let url = build_search_endpoint_url(
        "http://127.0.0.1:8080/search",
        "rust async",
        Some("it,science"),
        Some("ja-JP"),
    )
    .unwrap();
    assert!(url.contains("q=rust+async"));
    assert!(url.contains("format=json"));
    assert!(url.contains("categories=it%2Cscience"));
    assert!(url.contains("language=ja-JP"));
}

#[test]
fn the_query_is_one_argument_and_never_shell_text() {
    let templated = CommandSearchProvider {
        cmd_template: "search-tool --json --q={query}".into(),
    };
    let hostile = "x; touch /tmp/pwned $(id) `id`";
    assert_eq!(
        templated.argv(hostile).unwrap(),
        vec!["search-tool", "--json", &format!("--q={hostile}")]
    );
    let bare = CommandSearchProvider {
        cmd_template: "search-tool --json".into(),
    };
    assert_eq!(
        bare.argv(hostile).unwrap(),
        vec!["search-tool", "--json", hostile]
    );
    let empty = CommandSearchProvider {
        cmd_template: "  ".into(),
    };
    assert!(empty.argv("q").is_err());
}

#[cfg(unix)]
#[test]
fn a_hostile_query_is_not_executed_by_the_provider_command() {
    let marker = std::env::temp_dir().join(format!(
        "rustscrapling-research-pwned-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&marker);
    // `echo` prints its arguments; the old `sh -c` path would have run `touch`.
    let provider = CommandSearchProvider {
        cmd_template: "echo {query}".into(),
    };
    let query = format!("[]; touch {}", marker.display());
    let error = provider.search(&query, 5).unwrap_err();
    assert!(error.contains("invalid search provider JSON"), "{error}");
    assert!(!marker.exists());
}

#[test]
fn extracts_ddg_html_results_and_unwraps_redirects() {
    let html = r#"
    <html><body>
      <div class="results">
        <div class="result result--ad">
          <a class="result__a" href="https://duckduckgo.com/y.js?ad_domain=example.com">Sponsored</a>
          <a class="result__snippet">Ad snippet</a>
        </div>
        <div class="result results_links web-result">
          <h2 class="result__title">
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Ftokio%2Flatest%3Fq%3D1&amp;rut=abc">Tokio   Docs</a>
          </h2>
          <a class="result__snippet">Async runtime for   Rust.</a>
        </div>
        <div class="result results_links web-result">
          <h2 class="result__title">
            <a class="result__a" href="/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2F">Rust Programming Language</a>
          </h2>
          <div class="result__snippet">Systems language empowering everyone.</div>
        </div>
      </div>
    </body></html>
    "#;

    let hits = parse_builtin_search_html(BuiltinSearchEngine::Ddg, html, 10).unwrap();
    assert_eq!(
        hits,
        vec![
            SearchHit {
                url: "https://docs.rs/tokio/latest?q=1".to_string(),
                title: "Tokio Docs".to_string(),
                snippet: "Async runtime for Rust.".to_string(),
            },
            SearchHit {
                url: "https://www.rust-lang.org/".to_string(),
                title: "Rust Programming Language".to_string(),
                snippet: "Systems language empowering everyone.".to_string(),
            },
        ]
    );
}

#[test]
fn extracts_mojeek_html_results() {
    let html = r#"
    <html><body>
      <ul class="results-standard">
        <li>
          <a class="title" href="https://example.org/rust">Rust Guide</a>
          <p class="s">Independent search result snippet.</p>
        </li>
        <li>
          <a class="title" href="https://example.net/async">Async Patterns</a>
          <p class="s">Structured concurrency in Rust.</p>
        </li>
      </ul>
    </body></html>
    "#;

    let hits = parse_builtin_search_html(BuiltinSearchEngine::Mojeek, html, 10).unwrap();
    assert_eq!(
        hits,
        vec![
            SearchHit {
                url: "https://example.org/rust".to_string(),
                title: "Rust Guide".to_string(),
                snippet: "Independent search result snippet.".to_string(),
            },
            SearchHit {
                url: "https://example.net/async".to_string(),
                title: "Async Patterns".to_string(),
                snippet: "Structured concurrency in Rust.".to_string(),
            },
        ]
    );
}

#[test]
fn extracts_bing_html_results_and_unwraps_ck_a_base64url() {
    // "https://example.com/path?x=1&y=2" -> base64url: "aHR0cHM6Ly9leGFtcGxlLmNvbS9wYXRoP3g9MSZ5PTI"
    let html = r#"
    <html><body>
      <ol id="b_results">
        <li class="b_algo">
          <h2><a href="https://www.bing.com/ck/a?!&amp;&amp;p=abc&amp;u=a1aHR0cHM6Ly9leGFtcGxlLmNvbS9wYXRoP3g9MSZ5PTI&amp;ntb=1">Example Bing Hit</a></h2>
          <div class="b_caption"><p>Decoded from Bing redirect.</p></div>
        </li>
        <li class="b_algo">
          <h2><a href="https://rustscrapling.dev/docs">Direct Bing Hit</a></h2>
          <div class="b_caption"><p>Direct link without wrapper.</p></div>
        </li>
      </ol>
    </body></html>
    "#;

    let hits = parse_builtin_search_html(BuiltinSearchEngine::Bing, html, 10).unwrap();
    assert_eq!(
        hits,
        vec![
            SearchHit {
                url: "https://example.com/path?x=1&y=2".to_string(),
                title: "Example Bing Hit".to_string(),
                snippet: "Decoded from Bing redirect.".to_string(),
            },
            SearchHit {
                url: "https://rustscrapling.dev/docs".to_string(),
                title: "Direct Bing Hit".to_string(),
                snippet: "Direct link without wrapper.".to_string(),
            },
        ]
    );
}

#[test]
fn sequential_fallback_recovers_from_blocked_engine_to_next_engine() {
    let base = spawn_mock_search_server(vec![
        (
            "/ddg".to_string(),
            "403 Forbidden".to_string(),
            "<html><body>Access Denied</body></html>".to_string(),
        ),
        (
            "/mojeek".to_string(),
            "200 OK".to_string(),
            r#"<html><body><ul class="results-standard"><li><a class="title" href="https://example.org/fallback">Fallback Hit</a><p class="s">Served by Mojeek.</p></li></ul></body></html>"#.to_string(),
        ),
    ]);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let http = HttpClient::new(HttpOptions {
        direct: true,
        ..HttpOptions::default()
    })
    .unwrap();
    let specs = vec![
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Ddg,
            endpoint: format!("{base}/ddg"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Mojeek,
            endpoint: format!("{base}/mojeek"),
        },
    ];

    let res = rt
        .block_on(search_builtin_engines(&http, &specs, "rust", None, 5))
        .unwrap();
    assert_eq!(res.engine, BuiltinSearchEngine::Mojeek);
    assert_eq!(res.hits.len(), 1);
    assert_eq!(res.hits[0].url, "https://example.org/fallback");
    assert_eq!(res.attempts.len(), 2);
    assert_eq!(res.attempts[0].engine, "ddg");
    assert_eq!(res.attempts[0].outcome, SearchAttemptOutcome::Blocked);
    assert_eq!(res.attempts[0].status, Some(403));
    assert_eq!(res.attempts[1].engine, "mojeek");
    assert_eq!(res.attempts[1].outcome, SearchAttemptOutcome::Ok);
    assert_eq!(res.attempts[1].hits, 1);
}

#[test]
fn all_engines_failing_returns_typed_error_with_per_engine_reasons() {
    let base = spawn_mock_search_server(vec![
        (
            "/ddg".to_string(),
            "202 Accepted".to_string(),
            "<html><body>Bots use DuckDuckGo too, please complete the following challenge</body></html>".to_string(),
        ),
        (
            "/mojeek".to_string(),
            "503 Service Unavailable".to_string(),
            "<html><body>overloaded</body></html>".to_string(),
        ),
        (
            "/bing".to_string(),
            "200 OK".to_string(),
            "<html><body><ol id=\"b_results\"></ol></body></html>".to_string(),
        ),
    ]);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let http = HttpClient::new(HttpOptions {
        direct: true,
        ..HttpOptions::default()
    })
    .unwrap();
    let specs = vec![
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Ddg,
            endpoint: format!("{base}/ddg"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Mojeek,
            endpoint: format!("{base}/mojeek"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Bing,
            endpoint: format!("{base}/bing"),
        },
    ];

    let err = rt
        .block_on(search_builtin_engines(&http, &specs, "rust", None, 5))
        .unwrap_err();
    assert_eq!(err.attempts.len(), 3);
    assert_eq!(err.attempts[0].engine, "ddg");
    assert_eq!(err.attempts[0].outcome, SearchAttemptOutcome::Blocked);
    assert_eq!(err.attempts[1].engine, "mojeek");
    assert_eq!(err.attempts[1].outcome, SearchAttemptOutcome::HttpStatus);
    assert_eq!(err.attempts[2].engine, "bing");
    assert_eq!(err.attempts[2].outcome, SearchAttemptOutcome::EmptyResults);

    let msg = err.to_string();
    assert!(msg.contains("ddg (blocked:"), "{msg}");
    assert!(msg.contains("mojeek (http_status: HTTP 503)"), "{msg}");
    assert!(msg.contains("bing (empty_results:"), "{msg}");
}

#[test]
fn quorum_early_completion_cancels_stalled_providers_and_preserves_quality() {
    use std::time::Duration;

    let mojeek_html = r#"<html><body><ul class="results-standard">
        <li><a class="title" href="https://alpha.example/one">Alpha One</a><p class="s">First quality hit.</p></li>
        <li><a class="title" href="https://beta.example/two">Beta Two</a><p class="s">Second quality hit.</p></li>
        <li><a class="title" href="https://gamma.example/three">Gamma Three</a><p class="s">Third quality hit.</p></li>
        <li><a class="title" href="https://delta.example/four">Delta Four</a><p class="s">Fourth quality hit.</p></li>
    </ul></body></html>"#;

    let base = spawn_delayed_mock_search_server(vec![
        (
            "/ddg".to_string(),
            STALL,
            "200 OK".to_string(),
            "<html><body></body></html>".to_string(),
        ),
        (
            "/mojeek".to_string(),
            Duration::from_millis(10),
            "200 OK".to_string(),
            mojeek_html.to_string(),
        ),
        (
            "/bing".to_string(),
            STALL,
            "200 OK".to_string(),
            "<html><body></body></html>".to_string(),
        ),
    ]);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let http = HttpClient::new(HttpOptions {
        direct: true,
        timeout: OUT_OF_REACH,
        ..HttpOptions::default()
    })
    .unwrap();
    let specs = vec![
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Ddg,
            endpoint: format!("{base}/ddg"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Mojeek,
            endpoint: format!("{base}/mojeek"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Bing,
            endpoint: format!("{base}/bing"),
        },
    ];
    let policy = SearchQuorumPolicy {
        min_unique_hits: 3,
        quorum_grace: Duration::from_millis(60),
        provider_timeout: OUT_OF_REACH,
        hedge_delay: Duration::from_millis(40),
    };

    let res = rt
        .block_on(search_builtin_engines_with_policy(
            &http, &specs, "rust", None, 6, policy,
        ))
        .expect("fast hedged provider should satisfy quorum");
    assert_eq!(res.engine, BuiltinSearchEngine::Mojeek);
    assert_eq!(res.hits.len(), 4);
    assert_eq!(res.hits[0].url, "https://alpha.example/one");
    assert_eq!(res.hits[3].url, "https://delta.example/four");

    let cancelled_count = res
        .attempts
        .iter()
        .filter(|a| a.outcome == SearchAttemptOutcome::CancelledQuorum)
        .count();
    assert_eq!(cancelled_count, 2, "attempts: {:?}", res.attempts);
    let meta = SearchMetadata {
        engine: Some(res.engine.as_str().to_string()),
        attempts: res.attempts,
    };
    assert!(meta.quorum_early_exit());
    assert_eq!(meta.to_json()["quorum_early_exit"], true);
}

#[test]
fn fast_empty_and_blocked_providers_still_await_slower_healthy_provider() {
    use std::time::Duration;

    let bing_html = r#"<html><body><ol id="b_results">
        <li class="b_algo"><h2><a href="https://healthy.example/a">Healthy A</a></h2><div class="b_caption"><p>Good result A.</p></div></li>
        <li class="b_algo"><h2><a href="https://healthy.example/b">Healthy B</a></h2><div class="b_caption"><p>Good result B.</p></div></li>
    </ol></body></html>"#;

    let base = spawn_delayed_mock_search_server(vec![
        (
            "/ddg".to_string(),
            Duration::from_millis(5),
            "403 Forbidden".to_string(),
            "<html><body>Access Denied</body></html>".to_string(),
        ),
        (
            "/mojeek".to_string(),
            Duration::from_millis(10),
            "200 OK".to_string(),
            "<html><body><ul class=\"results-standard\"></ul></body></html>".to_string(),
        ),
        (
            "/bing".to_string(),
            Duration::from_millis(180),
            "200 OK".to_string(),
            bing_html.to_string(),
        ),
    ]);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let http = HttpClient::new(HttpOptions {
        direct: true,
        timeout: OUT_OF_REACH,
        ..HttpOptions::default()
    })
    .unwrap();
    let specs = vec![
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Ddg,
            endpoint: format!("{base}/ddg"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Mojeek,
            endpoint: format!("{base}/mojeek"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Bing,
            endpoint: format!("{base}/bing"),
        },
    ];
    let policy = SearchQuorumPolicy {
        min_unique_hits: 2,
        quorum_grace: Duration::from_millis(40),
        provider_timeout: OUT_OF_REACH,
        hedge_delay: Duration::from_millis(50),
    };

    let res = rt
        .block_on(search_builtin_engines_with_policy(
            &http, &specs, "rust", None, 5, policy,
        ))
        .expect("must await slower healthy provider when fast ones fail/empty");
    assert_eq!(res.engine, BuiltinSearchEngine::Bing);
    assert_eq!(res.hits.len(), 2);
    assert_eq!(res.hits[0].url, "https://healthy.example/a");
    assert_eq!(res.hits[1].url, "https://healthy.example/b");
    assert_eq!(res.attempts.len(), 3);
    assert_eq!(res.attempts[0].outcome, SearchAttemptOutcome::Blocked);
    assert_eq!(res.attempts[1].outcome, SearchAttemptOutcome::EmptyResults);
    assert_eq!(res.attempts[2].outcome, SearchAttemptOutcome::Ok);
}

#[test]
fn fast_primary_meeting_quorum_skips_secondary_fanout() {
    use std::time::Duration;

    let ddg_html = r#"<html><body>
        <div class="result"><a class="result__a" href="https://p1.example/">P1</a><a class="result__snippet">S1</a></div>
        <div class="result"><a class="result__a" href="https://p2.example/">P2</a><a class="result__snippet">S2</a></div>
        <div class="result"><a class="result__a" href="https://p3.example/">P3</a><a class="result__snippet">S3</a></div>
    </body></html>"#;

    let base = spawn_delayed_mock_search_server(vec![
        (
            "/ddg".to_string(),
            Duration::from_millis(5),
            "200 OK".to_string(),
            ddg_html.to_string(),
        ),
        (
            "/mojeek".to_string(),
            STALL,
            "200 OK".to_string(),
            "<html><body></body></html>".to_string(),
        ),
    ]);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let http = HttpClient::new(HttpOptions {
        direct: true,
        timeout: OUT_OF_REACH,
        ..HttpOptions::default()
    })
    .unwrap();
    let specs = vec![
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Ddg,
            endpoint: format!("{base}/ddg"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Mojeek,
            endpoint: format!("{base}/mojeek"),
        },
    ];
    let policy = SearchQuorumPolicy {
        min_unique_hits: 3,
        quorum_grace: Duration::from_millis(50),
        provider_timeout: OUT_OF_REACH,
        hedge_delay: OUT_OF_REACH,
    };

    let res = rt
        .block_on(search_builtin_engines_with_policy(
            &http, &specs, "rust", None, 5, policy,
        ))
        .expect("primary should meet quorum alone");
    assert_eq!(res.engine, BuiltinSearchEngine::Ddg);
    assert_eq!(res.hits.len(), 3);
    assert_eq!(res.attempts.len(), 1);
    assert_eq!(res.attempts[0].engine, "ddg");
}

#[test]
fn per_provider_timeout_bounds_all_stalling_providers() {
    use std::time::Duration;

    let base = spawn_delayed_mock_search_server(vec![
        (
            "/ddg".to_string(),
            STALL,
            "200 OK".to_string(),
            "<html><body></body></html>".to_string(),
        ),
        (
            "/mojeek".to_string(),
            STALL,
            "200 OK".to_string(),
            "<html><body></body></html>".to_string(),
        ),
    ]);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let http = HttpClient::new(HttpOptions {
        direct: true,
        timeout: OUT_OF_REACH,
        ..HttpOptions::default()
    })
    .unwrap();
    let specs = vec![
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Ddg,
            endpoint: format!("{base}/ddg"),
        },
        BuiltinEngineSpec {
            engine: BuiltinSearchEngine::Mojeek,
            endpoint: format!("{base}/mojeek"),
        },
    ];
    let policy = SearchQuorumPolicy {
        min_unique_hits: 2,
        quorum_grace: Duration::from_millis(40),
        provider_timeout: Duration::from_millis(120),
        hedge_delay: Duration::from_millis(30),
    };

    let err = rt
        .block_on(search_builtin_engines_with_policy(
            &http, &specs, "rust", None, 5, policy,
        ))
        .unwrap_err();
    assert_eq!(err.attempts.len(), 2);
    assert_eq!(err.attempts[0].outcome, SearchAttemptOutcome::Timeout);
    assert_eq!(err.attempts[1].outcome, SearchAttemptOutcome::Timeout);
}

#[test]
fn parses_arxiv_atom_xml_and_normalizes_https() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <feed xmlns="http://www.w3.org/2005/Atom">
      <entry>
        <id>http://arxiv.org/abs/2501.12345v1</id>
        <title>Progressive Context Compression &amp; Swarm Retrieval</title>
        <summary>  We propose a 3-layer progressive context compression architecture for AI agents.  </summary>
      </entry>
      <entry>
        <id>https://arxiv.org/abs/2501.67890v2</id>
        <title>BM25 + SimHash Evidence Cards</title>
        <summary>Zero-hallucination verbatim evidence extraction.</summary>
      </entry>
    </feed>"#;
    let hits = parse_arxiv_atom_xml(xml, 10).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].url, "https://arxiv.org/abs/2501.12345v1");
    assert_eq!(
        hits[0].title,
        "Progressive Context Compression & Swarm Retrieval"
    );
    assert!(hits[0].snippet.contains("3-layer progressive"));
}

#[test]
fn parses_openalex_and_crossref_works_json() {
    let openalex = r#"{
      "results": [
        {
          "id": "https://openalex.org/W123",
          "doi": "https://doi.org/10.1000/test1",
          "title": "Large-Scale Research OS",
          "publication_year": 2026,
          "open_access": { "oa_url": "https://arxiv.org/pdf/2601.00001.pdf" },
          "abstract_inverted_index": { "Multi-engine": [0], "swarm": [1], "retrieval": [2] }
        }
      ]
    }"#;
    let oa_hits = parse_openalex_works_json(openalex, 5).unwrap();
    assert_eq!(oa_hits.len(), 1);
    assert_eq!(oa_hits[0].url, "https://arxiv.org/pdf/2601.00001.pdf");
    assert_eq!(oa_hits[0].snippet, "Multi-engine swarm retrieval");

    let crossref = r#"{
      "message": {
        "items": [
          {
            "DOI": "10.1145/1234567",
            "title": ["Zero-Copy Web Extraction"],
            "abstract": "<jats:p>Fast deterministic extraction in Rust.</jats:p>",
            "container-title": ["SIGIR"]
          }
        ]
      }
    }"#;
    let cr_hits = parse_crossref_works_json(crossref, 5).unwrap();
    assert_eq!(cr_hits.len(), 1);
    assert_eq!(cr_hits[0].url, "https://doi.org/10.1145/1234567");
    assert_eq!(cr_hits[0].title, "Zero-Copy Web Extraction");
    assert_eq!(cr_hits[0].snippet, "Fast deterministic extraction in Rust.");
}

#[test]
fn parses_wikipedia_opensearch_rest_and_hn_algolia_json() {
    let wiki_os = r#"["Rust", ["Rust (programming language)"], ["Systems language"], ["https://en.wikipedia.org/wiki/Rust_(programming_language)"]]"#;
    let w_hits = parse_wikipedia_search_json(wiki_os, 5).unwrap();
    assert_eq!(w_hits.len(), 1);
    assert_eq!(
        w_hits[0].url,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );

    let wiki_rest =
        r#"{"pages":[{"key":"Okapi_BM25","title":"Okapi BM25","description":"Ranking function"}]}"#;
    let r_hits = parse_wikipedia_search_json(wiki_rest, 5).unwrap();
    assert_eq!(r_hits.len(), 1);
    assert_eq!(r_hits[0].url, "https://en.wikipedia.org/wiki/Okapi_BM25");

    let hn = r#"{
      "hits": [
        {
          "title": "Show HN: RustScrapling 3-Layer Compression",
          "url": "https://github.com/iiinno/RustScrapling",
          "objectID": "99999",
          "points": 342,
          "num_comments": 88
        },
        {
          "title": "Ask HN: Best local search engines?",
          "url": null,
          "objectID": "88888",
          "points": 120,
          "num_comments": 55
        }
      ]
    }"#;
    let hn_hits = parse_hn_algolia_json(hn, 5).unwrap();
    assert_eq!(hn_hits.len(), 2);
    assert_eq!(hn_hits[0].url, "https://github.com/iiinno/RustScrapling");
    assert!(hn_hits[0].snippet.contains("342 points"));
    assert_eq!(hn_hits[1].url, "https://news.ycombinator.com/item?id=88888");
}

#[test]
fn build_swarm_leg_url_routes_wikipedia_by_language() {
    let ja_url = build_swarm_leg_url(
        BuiltinSearchEngine::Wikipedia,
        BuiltinSearchEngine::Wikipedia.default_endpoint(),
        "量子計算",
        Some("ja-JP,ja;q=0.9"),
        5,
    )
    .unwrap();
    assert!(ja_url.starts_with("https://ja.wikipedia.org/w/api.php?"));
    assert!(ja_url.contains("action=opensearch"));
}

#[test]
fn swarm_streaming_early_return_cancels_slow_straggler_leg() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let fast_arxiv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fast_arxiv_addr = fast_arxiv.local_addr().unwrap();
        let fast_hn = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fast_hn_addr = fast_hn.local_addr().unwrap();
        let slow_wiki = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_wiki_addr = slow_wiki.local_addr().unwrap();

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = fast_arxiv.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let body = r#"<feed><entry><id>https://arxiv.org/abs/2501.11111</id><title>Paper 1</title><summary>Abstract 1</summary></entry><entry><id>https://arxiv.org/abs/2501.22222</id><title>Paper 2</title><summary>Abstract 2</summary></entry></feed>"#;
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/atom+xml\r\nContent-Length: {}\r\n\r\n{}", body.len(), body);
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = fast_hn.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"hits":[{"title":"Repo 1","url":"https://github.com/org/repo1","objectID":"1","points":100,"num_comments":20},{"title":"Docs 1","url":"https://docs.rs/crate1","objectID":"2","points":80,"num_comments":10}]}"#;
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}", body.len(), body);
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = slow_wiki.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                tokio::time::sleep(STALL).await;
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]").await;
            }
        });

        let http = HttpClient::new(HttpOptions {
            direct: true,
            block_internal_destinations: false,
            timeout: OUT_OF_REACH,
            ..HttpOptions::default()
        })
        .unwrap();

        let specs = vec![
            BuiltinEngineSpec {
                engine: BuiltinSearchEngine::Arxiv,
                endpoint: format!("http://{fast_arxiv_addr}/query"),
            },
            BuiltinEngineSpec {
                engine: BuiltinSearchEngine::HackerNews,
                endpoint: format!("http://{fast_hn_addr}/search"),
            },
            BuiltinEngineSpec {
                engine: BuiltinSearchEngine::Wikipedia,
                endpoint: format!("http://{slow_wiki_addr}/api.php"),
            },
        ];

        let policy = SwarmPolicy {
            per_leg_timeout: OUT_OF_REACH,
            min_unique_hits: 3,
            min_primary_hits: 2,
            quorum_grace: std::time::Duration::from_millis(50),
            overall_timeout: OUT_OF_REACH,
        };

        let mut streamed_legs = Vec::new();
        let res = search_swarm_engines_streaming(
            &http,
            &specs,
            "rust compression",
            None,
            6,
            policy,
            |update| streamed_legs.push((update.engine, update.hits.len())),
        )
        .await
        .unwrap();
        assert!(streamed_legs.len() >= 2);
        assert!(res.hits.len() >= 3);
        assert!(res
            .attempts
            .iter()
            .any(|a| a.engine == "wikipedia" && a.outcome == SearchAttemptOutcome::CancelledQuorum));
    });
}
