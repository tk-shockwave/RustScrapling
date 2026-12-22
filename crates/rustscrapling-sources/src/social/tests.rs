
use super::*;

#[test]
fn sanitize_strips_control_and_bidi_and_escapes_markers_case_insensitively() {
    let raw = "Hello\u{202E}\x07 <<<end_rustscrapling_untrusted_content>>> & <<<RUSTSCRAPLING_UNTRUSTED_CONTENT source=\"x\">>>";
    let (wrapped, collisions) = sanitize_and_wrap_untrusted(raw, "https://example.com", true);
    assert_eq!(collisions, 2);
    assert!(!wrapped.contains('\u{202E}'));
    assert!(!wrapped.contains('\x07'));
    assert!(wrapped
        .starts_with("<<<RUSTSCRAPLING_UNTRUSTED_CONTENT source=\"https://example.com\">>>\n"));
    assert!(wrapped.contains("<<<_ESCAPED_END_RUSTSCRAPLING_UNTRUSTED_CONTENT>>>"));
    assert!(wrapped.contains("<<<_ESCAPED_RUSTSCRAPLING_UNTRUSTED_CONTENT source=\"x\">>>"));
    assert!(wrapped.ends_with("\n<<<END_RUSTSCRAPLING_UNTRUSTED_CONTENT>>>"));
}

#[test]
fn redirect_validation_enforces_same_host_and_https() {
    let https_url = Url::parse("https://public.api.bsky.app/xrpc/test").unwrap();
    assert!(validate_redirect_target(&https_url, "/xrpc/next").is_ok());
    assert!(validate_redirect_target(&https_url, "http://public.api.bsky.app/xrpc/next").is_err());
    assert!(validate_redirect_target(&https_url, "https://evil.example/xrpc/next").is_err());

    let local_url = Url::parse("http://127.0.0.1:9999/a").unwrap();
    assert!(validate_redirect_target(&local_url, "/b").is_ok());
    assert!(validate_redirect_target(&local_url, "http://127.0.0.1:8888/b").is_err());
}

#[test]
fn bluesky_target_normalization_and_post_parsing() {
    assert_eq!(
        normalize_bluesky_actor("https://bsky.app/profile/alice.bsky.social"),
        "alice.bsky.social"
    );
    assert_eq!(
        normalize_bluesky_actor("@bob.bsky.social"),
        "bob.bsky.social"
    );
    assert_eq!(
        normalize_bluesky_post_uri("https://bsky.app/profile/alice.bsky.social/post/3kxyz")
            .unwrap(),
        "at://alice.bsky.social/app.bsky.feed.post/3kxyz"
    );

    let post_val = json!({
        "uri": "at://did:plc:abc123/app.bsky.feed.post/3kxyz",
        "author": { "handle": "alice.bsky.social", "displayName": "Alice" },
        "record": {
            "text": "Hello from Bluesky #rust",
            "createdAt": "2026-12-11T08:00:00Z",
            "facets": [{ "features": [{ "tag": "rust" }] }]
        },
        "likeCount": 42,
        "repostCount": 7,
        "replyCount": 3
    });
    let item = parse_bluesky_post_view(&post_val).expect("parsed bluesky post");
    assert_eq!(
        item.url,
        "https://bsky.app/profile/alice.bsky.social/post/3kxyz"
    );
    assert_eq!(item.author.as_deref(), Some("Alice"));
    assert_eq!(item.author_handle.as_deref(), Some("@alice.bsky.social"));
    assert_eq!(item.tags, vec!["rust"]);
    assert_eq!(item.metrics.get("likes"), Some(&json!(42)));
}

#[test]
fn mastodon_html_stripping_and_status_parsing() {
    let status = json!({
        "id": "112233",
        "url": "https://mastodon.social/@ferris/112233",
        "created_at": "2026-12-11T09:15:00.000Z",
        "content": "<p>Hello <a href=\"https://example.com\">world</a><br />Second line</p>",
        "account": { "acct": "ferris", "display_name": "Ferris" },
        "favourites_count": 10,
        "reblogs_count": 2,
        "replies_count": 1,
        "tags": [{ "name": "rustlang" }]
    });
    let item = parse_mastodon_status(&status).expect("parsed mastodon status");
    assert_eq!(item.author.as_deref(), Some("Ferris"));
    assert_eq!(item.author_handle.as_deref(), Some("@ferris"));
    assert!(item.text.contains("Hello world"));
    assert!(item.text.contains("Second line"));
    assert_eq!(item.tags, vec!["rustlang"]);
}

#[test]
fn telegram_channel_normalization_and_html_parsing() {
    assert_eq!(normalize_telegram_channel("@durov").unwrap(), "durov");
    assert_eq!(
        normalize_telegram_channel("https://t.me/s/rust_news").unwrap(),
        "rust_news"
    );
    assert!(normalize_telegram_channel("bad/channel!").is_err());

    let html = r#"
        <html><body>
          <div class="tgme_widget_message_wrap">
            <div class="tgme_widget_message" data-post="rust_news/101">
              <a class="tgme_widget_message_owner_name">Rust News</a>
              <div class="tgme_widget_message_text">First update <a href="https://rust-lang.org">site</a></div>
              <a class="tgme_widget_message_date" href="https://t.me/rust_news/101"><time datetime="2026-12-10T10:00:00+00:00"></time></a>
              <span class="tgme_widget_message_views">1.2K</span>
            </div>
          </div>
          <div class="tgme_widget_message_wrap">
            <div class="tgme_widget_message" data-post="rust_news/102">
              <a class="tgme_widget_message_owner_name">Rust News</a>
              <div class="tgme_widget_message_text">Newest update</div>
              <a class="tgme_widget_message_date" href="https://t.me/rust_news/102"><time datetime="2026-12-11T10:00:00+00:00"></time></a>
              <span class="tgme_widget_message_views">3.4K</span>
            </div>
          </div>
        </body></html>"#;

    let items = parse_telegram_channel_html(html, "rust_news", 10);
    assert_eq!(items.len(), 2);
    // Newest first
    assert_eq!(items[0].id, "rust_news/102");
    assert_eq!(items[0].metrics.get("views"), Some(&json!("3.4K")));
    assert_eq!(items[1].id, "rust_news/101");
    assert_eq!(items[1].links, vec!["https://rust-lang.org"]);
}

#[test]
fn hatena_jsonlite_handles_null_and_comments_only() {
    let empty = parse_hatena_jsonlite("null", "https://example.com/none", 10, false).unwrap();
    assert_eq!(empty.bookmark_count, 0);
    assert!(empty.items.is_empty());

    let body = r#"{
            "title": "Example Article",
            "url": "https://example.com/a",
            "entry_url": "https://b.hatena.ne.jp/entry/s/example.com/a",
            "eid": "987654",
            "count": 25,
            "bookmarks": [
                {"user": "alice", "comment": "Useful benchmark", "tags": ["rust", "perf"], "timestamp": "2026/12/11 10:00"},
                {"user": "bob", "comment": "", "tags": [], "timestamp": "2026/12/11 09:00"}
            ]
        }"#;
    let filtered = parse_hatena_jsonlite(body, "https://example.com/a", 10, true).unwrap();
    assert_eq!(filtered.bookmark_count, 25);
    assert_eq!(filtered.comment_count, 1);
    assert_eq!(filtered.items.len(), 1);
    assert_eq!(filtered.items[0].author.as_deref(), Some("alice"));
    assert_eq!(filtered.items[0].tags, vec!["rust", "perf"]);
}

#[test]
fn rss_and_atom_parser_extracts_zenn_note_and_qiita_items() {
    let rss = r#"<?xml version="1.0" encoding="UTF-8"?>
        <rss version="2.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:note="https://note.com">
          <channel>
            <item>
              <title><![CDATA[Rust Async Deep Dive]]></title>
              <link>https://zenn.dev/alice/articles/rust-async</link>
              <guid>https://zenn.dev/alice/articles/rust-async</guid>
              <dc:creator>alice</dc:creator>
              <pubDate>Fri, 11 Dec 2026 07:00:00 GMT</pubDate>
              <description>&lt;p&gt;Clean summary &amp;amp; notes&lt;/p&gt;</description>
            </item>
          </channel>
        </rss>"#;
    let rss_items = parse_rss_or_atom_feed(rss, "zenn", 5);
    assert_eq!(rss_items.len(), 1);
    assert_eq!(rss_items[0].title.as_deref(), Some("Rust Async Deep Dive"));
    assert_eq!(rss_items[0].author.as_deref(), Some("alice"));
    assert_eq!(rss_items[0].text, "Clean summary & notes");

    let atom = r#"<?xml version="1.0" encoding="UTF-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <entry>
            <id>tag:qiita.com,2026:PublicArticle/12345</id>
            <title>Qiita Rust Tip</title>
            <link rel="alternate" href="https://qiita.com/ferris/items/12345"/>
            <author><name>ferris</name></author>
            <published>2026-12-11T06:00:00+09:00</published>
            <content type="html">&lt;p&gt;Fast parsing&lt;/p&gt;</content>
          </entry>
        </feed>"#;
    let atom_items = parse_rss_or_atom_feed(atom, "qiita", 5);
    assert_eq!(atom_items.len(), 1);
    assert_eq!(atom_items[0].title.as_deref(), Some("Qiita Rust Tip"));
    assert_eq!(atom_items[0].url, "https://qiita.com/ferris/items/12345");
    assert_eq!(atom_items[0].author.as_deref(), Some("ferris"));
    assert_eq!(atom_items[0].text, "Fast parsing");
}

#[test]
fn validate_rss_or_atom_xml_rejects_html_soft_404() {
    assert!(
        validate_rss_or_atom_xml("<?xml version=\"1.0\"?><rss><channel/></rss>", "zenn").is_ok()
    );
    let err =
        validate_rss_or_atom_xml("<!DOCTYPE html><html><body>Not Found</body></html>", "zenn")
            .unwrap_err();
    let v: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(v["error"]["kind"], "parse_error");
}

struct LocalSocialMock {
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LocalSocialMock {
    fn spawn<F>(handler: F) -> Self
    where
        F: Fn(&str) -> (u16, &'static str, String) + Send + Sync + 'static,
    {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local social mock");
        listener
            .set_nonblocking(true)
            .expect("nonblocking social mock");
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handler = Arc::new(handler);

        let handle = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let h = Arc::clone(&handler);
                        std::thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 8192];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/");
                            let (status, content_type, body) = h(path);
                            let reason = match status {
                                200 => "OK",
                                404 => "Not Found",
                                429 => "Too Many Requests",
                                500 => "Internal Server Error",
                                _ => "Error",
                            };
                            let resp = format!(
                                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                );
                            let _ = stream.write_all(resp.as_bytes());
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LocalSocialMock {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn test_social_cfg(base_url: Option<String>) -> SocialConfig {
    SocialConfig {
        timeout: Duration::from_secs(5),
        direct: true,
        base_url,
        wrap_untrusted: false,
        format: SocialOutputFormat::Json,
        out: None,
        max_chars: None,
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_empty: false,
    }
}

#[test]
fn bluesky_mock_thread_and_profile_extract_quotes_embeds_and_metadata() {
    let mock = LocalSocialMock::spawn(|path| {
        if path.starts_with("/xrpc/com.atproto.identity.resolveHandle") {
            (
                200,
                "application/json",
                r#"{"did":"did:plc:alice123"}"#.to_owned(),
            )
        } else if path.starts_with("/xrpc/app.bsky.feed.getPostThread") {
            (
                    200,
                    "application/json",
                    r#"{
                        "thread": {
                            "parent": {
                                "post": {
                                    "uri": "at://did:plc:parent1/app.bsky.feed.post/p0",
                                    "author": {"handle": "parent.bsky.social", "displayName": "Parent"},
                                    "record": {"text": "Root question about ATProto", "createdAt": "2026-12-12T08:00:00Z"},
                                    "likeCount": 12
                                }
                            },
                            "post": {
                                "uri": "at://did:plc:alice123/app.bsky.feed.post/r1",
                                "author": {"handle": "alice.bsky.social", "displayName": "Alice"},
                                "record": {
                                    "text": "ATProto public AppView returns full threads in one HTTP call!",
                                    "createdAt": "2026-12-12T08:05:00Z",
                                    "reply": {"parent": {"uri": "at://did:plc:parent1/app.bsky.feed.post/p0"}}
                                },
                                "likeCount": 88,
                                "repostCount": 21,
                                "replyCount": 4,
                                "quoteCount": 7,
                                "embed": {
                                    "$type": "app.bsky.embed.recordWithMedia#view",
                                    "media": {
                                        "$type": "app.bsky.embed.images#view",
                                        "images": [{"fullsize": "https://cdn.bsky.app/img/demo.jpg", "alt": "Latency chart"}]
                                    },
                                    "record": {
                                        "record": {
                                            "uri": "at://did:plc:bob99/app.bsky.feed.post/q1",
                                            "author": {"handle": "bob.bsky.social", "displayName": "Bob"},
                                            "value": {"text": "Quoted spec release notes", "createdAt": "2026-12-11T12:00:00Z"}
                                        }
                                    }
                                }
                            },
                            "replies": [
                                {
                                    "post": {
                                        "uri": "at://did:plc:carol7/app.bsky.feed.post/c1",
                                        "author": {"handle": "carol.bsky.social", "displayName": "Carol"},
                                        "record": {"text": "Sub-second and zero browser!", "createdAt": "2026-12-12T08:10:00Z"},
                                        "likeCount": 5
                                    }
                                }
                            ]
                        }
                    }"#
                    .to_owned(),
                )
        } else if path.starts_with("/xrpc/app.bsky.actor.getProfile") {
            (
                    200,
                    "application/json",
                    r#"{"did":"did:plc:alice123","handle":"alice.bsky.social","displayName":"Alice","description":"Rust & ATProto engineer","followersCount":4200,"followsCount":180,"postsCount":310}"#.to_owned(),
                )
        } else if path.starts_with("/xrpc/app.bsky.feed.getAuthorFeed") {
            (
                    200,
                    "application/json",
                    r#"{"feed":[{"post":{"uri":"at://did:plc:alice123/app.bsky.feed.post/r1","author":{"handle":"alice.bsky.social","displayName":"Alice"},"record":{"text":"Profile feed item","createdAt":"2026-12-12T08:05:00Z"},"likeCount":10}}]}"#.to_owned(),
                )
        } else {
            (404, "application/json", "{}".to_owned())
        }
    });

    let cfg = test_social_cfg(Some(mock.base_url.clone()));
    let rt = tokio::runtime::Runtime::new().unwrap();

    let thread_res = rt
        .block_on(run_bluesky(
            &cfg,
            &BlueskyAction::Thread {
                target: "https://bsky.app/profile/alice.bsky.social/post/r1".to_owned(),
                depth: 6,
            },
        ))
        .expect("Bluesky thread must succeed via public AppView");
    assert_eq!(thread_res["count"], 3);
    let root = &thread_res["items"][1];
    assert_eq!(
        root["in_reply_to"],
        "at://did:plc:parent1/app.bsky.feed.post/p0"
    );
    assert_eq!(root["media"][0]["alt_text"], "Latency chart");
    assert_eq!(root["quote"]["author_handle"], "@bob.bsky.social");
    assert_eq!(root["metrics"]["quotes"], 7);

    let profile_res = rt
        .block_on(run_bluesky(
            &cfg,
            &BlueskyAction::Profile {
                actor: "@alice.bsky.social".to_owned(),
                limit: 10,
            },
        ))
        .expect("Bluesky profile must succeed with parallel actor metadata");
    assert_eq!(profile_res["meta"]["details"]["profile"]["followers"], 4200);
    assert_eq!(
        profile_res["meta"]["details"]["profile"]["handle"],
        "alice.bsky.social"
    );
    assert_eq!(profile_res["count"], 1);
}

#[test]
fn mastodon_mock_thread_profile_and_html_fallback() {
    let mock = LocalSocialMock::spawn(|path| {
        if path == "/api/v1/statuses/1001" {
            (
                    200,
                    "application/json",
                    r#"{
                        "id": "1001",
                        "url": "https://mstdn.test/@alice/1001",
                        "created_at": "2026-12-12T09:00:00Z",
                        "content": "<p>Parallel Mastodon status + context fetch</p>",
                        "spoiler_text": "CW: perf",
                        "in_reply_to_id": "1000",
                        "favourites_count": 34,
                        "reblogs_count": 9,
                        "replies_count": 2,
                        "account": {"display_name": "Alice", "acct": "alice"},
                        "media_attachments": [{"type": "image", "url": "https://files.mstdn.test/img.png", "description": "Flamegraph"}],
                        "card": {"url": "https://rust-lang.org", "title": "Rust", "description": "Systems programming"}
                    }"#
                    .to_owned(),
                )
        } else if path == "/api/v1/statuses/1001/context" {
            (
                    200,
                    "application/json",
                    r#"{
                        "ancestors": [{"id": "1000", "url": "https://mstdn.test/@alice/1000", "content": "<p>Parent post</p>", "account": {"display_name": "Alice", "acct": "alice"}}],
                        "descendants": [{"id": "1002", "url": "https://mstdn.test/@bob/1002", "content": "<p>Reply post</p>", "account": {"display_name": "Bob", "acct": "bob"}}]
                    }"#
                    .to_owned(),
                )
        } else if path.starts_with("/api/v1/accounts/lookup") {
            (
                    200,
                    "application/json",
                    r#"{"id":"42","acct":"alice","display_name":"Alice","note":"<p>Fediverse dev</p>","followers_count":900,"following_count":120,"statuses_count":555,"url":"https://mstdn.test/@alice"}"#.to_owned(),
                )
        } else if path.starts_with("/api/v1/accounts/42/statuses") {
            (
                    200,
                    "application/json",
                    r#"[{"id":"1001","url":"https://mstdn.test/@alice/1001","content":"<p>Profile status</p>","account":{"display_name":"Alice","acct":"alice"}}]"#.to_owned(),
                )
        } else if path == "/api/v1/statuses/9999" {
            // Simulate instance with gated/disabled public API -> must fall back to HTML extraction.
            (
                401,
                "application/json",
                r#"{"error":"Authorized fetch required"}"#.to_owned(),
            )
        } else if path == "/@alice/9999" {
            (
                    200,
                    "text/html; charset=utf-8",
                    r#"<html><head><meta property="og:title" content="Alice (@alice@mstdn.test)"/><meta property="og:description" content="Recovered from Mastodon HTML fallback without API!"/><meta property="og:image" content="https://files.mstdn.test/fallback.png"/></head><body>Login required</body></html>"#.to_owned(),
                )
        } else {
            (404, "application/json", "{}".to_owned())
        }
    });

    let cfg = test_social_cfg(None);
    let rt = tokio::runtime::Runtime::new().unwrap();

    let thread_res = rt
        .block_on(run_mastodon(
            &cfg,
            &MastodonAction::Thread {
                target: "1001".to_owned(),
                instance: Some(mock.base_url.clone()),
            },
        ))
        .expect("Mastodon parallel status+context must succeed");
    assert_eq!(thread_res["count"], 3);
    let main_post = &thread_res["items"][1];
    assert_eq!(main_post["title"], "CW: perf");
    assert_eq!(main_post["media"][0]["alt_text"], "Flamegraph");
    assert_eq!(main_post["card"]["title"], "Rust");

    let profile_res = rt
        .block_on(run_mastodon(
            &cfg,
            &MastodonAction::Profile {
                actor: "@alice".to_owned(),
                instance: Some(mock.base_url.clone()),
                limit: 5,
            },
        ))
        .expect("Mastodon account lookup + statuses must succeed");
    assert_eq!(profile_res["meta"]["profile"]["followers"], 900);
    assert_eq!(profile_res["meta"]["profile"]["display_name"], "Alice");
    assert_eq!(profile_res["count"], 1);

    let fallback_url = format!("{}/@alice/9999", mock.base_url);
    let fallback_res = rt
        .block_on(run_mastodon(
            &cfg,
            &MastodonAction::Thread {
                target: fallback_url,
                instance: Some(mock.base_url.clone()),
            },
        ))
        .expect("Mastodon HTML fallback must recover when API returns 401");
    assert_eq!(fallback_res["channel"], "mastodon_html_fallback");
    assert_eq!(
        fallback_res["items"][0]["text"],
        "Recovered from Mastodon HTML fallback without API!"
    );
}

#[test]
fn js_gated_sns_structured_extraction_zenn_note_qiita_and_threads() {
    let mock = LocalSocialMock::spawn(|path| {
        if path == "/api/articles/rust-hardening" {
            (
                    200,
                    "application/json",
                    r#"{"article":{"title":"Zenn Rust Hardening","body_html":"<p>Zero browser Zenn API article body</p>","published_at":"2026-12-10T00:00:00Z","liked_count":150,"comments_count":12,"user":{"username":"zenn_dev","name":"Zenn Dev"},"topics":[{"name":"rust"}]}}"#.to_owned(),
                )
        } else if path == "/api/v3/notes/n12345abc" {
            (403, "application/json", r#"{"error":"blocked"}"#.to_owned())
        } else if path == "/creator/n/n12345abc" {
            (
                    200,
                    "text/html; charset=utf-8",
                    r#"<html><head><script type="application/ld+json">{"@type":"Article","headline":"Note Fallback Essay","articleBody":"Clean structured JSON-LD content despite login nag","datePublished":"2026-12-11T05:00:00Z","author":{"name":"Note Author"}}</script></head><body>Please sign in to continue</body></html>"#.to_owned(),
                )
        } else if path == "/api/v2/items/abcdef123456" {
            (
                    200,
                    "application/json",
                    r#"{"id":"abcdef123456","title":"Qiita Direct API Item","body":"Direct v2 item markdown body","created_at":"2026-12-12T01:00:00+09:00","likes_count":77,"stocks_count":41,"comments_count":3,"user":{"id":"qiita_dev","name":"Qiita Dev"},"tags":[{"name":"Rust"}]}"#.to_owned(),
                )
        } else if path == "/@threads_dev/post/C9demo" {
            (
                    200,
                    "text/html; charset=utf-8",
                    r#"<html><head><meta property="og:title" content="Threads Dev (@threads_dev) on Threads"/><meta property="og:description" content="Pure HTTP Threads extraction beats JS login walls."/><meta property="og:image" content="https://cdn.threads.test/pic.jpg"/></head><body><noscript>Enable JavaScript</noscript></body></html>"#.to_owned(),
                )
        } else {
            (404, "text/plain", "not found".to_owned())
        }
    });

    let cfg = test_social_cfg(Some(mock.base_url.clone()));
    let rt = tokio::runtime::Runtime::new().unwrap();

    let zenn_url = format!("{}/zenn_dev/articles/rust-hardening", mock.base_url);
    let zenn_res = rt
        .block_on(run_zenn(&cfg, Some(&zenn_url), None, None, 5))
        .expect("Zenn article API fast-path must succeed");
    assert_eq!(zenn_res["channel"], "zenn_api");
    assert_eq!(
        zenn_res["items"][0]["text"],
        "Zero browser Zenn API article body"
    );
    assert_eq!(zenn_res["items"][0]["metrics"]["likes"], 150);

    let note_url = format!("{}/creator/n/n12345abc", mock.base_url);
    let note_res = rt
        .block_on(run_note(&cfg, Some(&note_url), None, 5))
        .expect("Note HTML JSON-LD fallback must succeed when API is blocked");
    assert_eq!(note_res["channel"], "note_structured_html");
    assert_eq!(
        note_res["items"][0]["text"],
        "Clean structured JSON-LD content despite login nag"
    );

    let qiita_url = format!("{}/qiita_dev/items/abcdef123456", mock.base_url);
    let qiita_res = rt
        .block_on(run_qiita(&cfg, Some(&qiita_url), None, None, 5))
        .expect("Qiita single-item API fast-path must succeed");
    assert_eq!(qiita_res["channel"], "qiita_api");
    assert_eq!(qiita_res["items"][0]["metrics"]["stocks"], 41);

    let threads_url = format!("{}/@threads_dev/post/C9demo", mock.base_url);
    let threads_res = rt
        .block_on(run_threads(&cfg, &threads_url))
        .expect("Threads pure-HTTP structured extraction must succeed");
    assert_eq!(threads_res["platform"], "threads");
    assert_eq!(threads_res["items"][0]["author_handle"], "@threads_dev");
    assert_eq!(
        threads_res["items"][0]["text"],
        "Pure HTTP Threads extraction beats JS login walls."
    );
    assert_eq!(
        threads_res["items"][0]["media"][0]["url"],
        "https://cdn.threads.test/pic.jpg"
    );
}

#[test]
#[ignore = "Run with --release -- --ignored --nocapture for L5-09 Before/After benchmarks"]
fn bench_l5_09_social_jp_tech_news() {
    use std::hint::black_box;

    // 1. Hatena JSONLite with 500 bookmarks (typical hot tech article), limit=30
    let bookmarks: Vec<Value> = (0..500)
        .map(|i| {
            json!({
                "user": format!("hatena_user_{i}"),
                "comment": if i % 3 == 0 {
                    format!("Rust benchmark note #{i} — impressive zero-alloc speed!")
                } else {
                    String::new()
                },
                "tags": if i % 2 == 0 { json!(["rust", "tech", "perf"]) } else { json!([]) },
                "timestamp": format!("2026/12/11 10:{:02}", i % 60)
            })
        })
        .collect();
    let hatena_body = json!({
        "title": "Rust 2026 High-Performance Parsing",
        "url": "https://zenn.dev/example/articles/rust-perf",
        "entry_url": "https://b.hatena.ne.jp/entry/s/zenn.dev/example/articles/rust-perf",
        "eid": "4567890123",
        "count": 500,
        "bookmarks": bookmarks
    })
    .to_string();

    // 2. Zenn 50-item RSS feed
    let mut zenn_rss = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><channel>"#,
    );
    for i in 0..50 {
        zenn_rss.push_str(&format!(
                r#"<item><title><![CDATA[Zenn Rust Performance Guide #{i}]]></title><link>https://zenn.dev/dev_{i}/articles/rust-perf-{i}</link><guid>https://zenn.dev/dev_{i}/articles/rust-perf-{i}</guid><dc:creator>dev_{i}</dc:creator><pubDate>Fri, 11 Dec 2026 07:{:02}:00 GMT</pubDate><description>&lt;p&gt;Clean &lt;b&gt;single-pass&lt;/b&gt; extraction &amp;amp; benchmarks for article #{i}.&lt;/p&gt;&lt;p&gt;Second line with &lt;code&gt;Cow&amp;lt;str&amp;gt;&lt;/code&gt;.&lt;/p&gt;</description></item>"#,
                i % 60
            ));
    }
    zenn_rss.push_str("</channel></rss>");

    // 3. Bluesky 50-post feed JSON
    let bsky_posts: Vec<Value> = (0..50)
            .map(|i| {
                json!({
                    "post": {
                        "uri": format!("at://did:plc:user{i}/app.bsky.feed.post/3k{i:04}"),
                        "author": { "handle": format!("dev{i}.bsky.social"), "displayName": format!("Dev {i}") },
                        "record": {
                            "text": format!("Bluesky ATProto post #{i} about Rust &amp; perf #rustlang"),
                            "createdAt": format!("2026-12-11T08:{:02}:00Z", i % 60),
                            "facets": [{ "features": [{ "tag": "rustlang" }] }]
                        },
                        "likeCount": 10 + i,
                        "repostCount": i % 7,
                        "replyCount": i % 3
                    }
                })
            })
            .collect();
    let bsky_feed_json = json!({ "feed": bsky_posts }).to_string();

    // 4. Qiita 50-item API v2 JSON
    let qiita_items: Vec<Value> = (0..50)
        .map(|i| {
            json!({
                "id": format!("qiita_item_{i:04}"),
                "title": format!("Qiita Rust Optimization #{i}"),
                "url": format!("https://qiita.com/dev_{i}/items/qiita_item_{i:04}"),
                "body": format!("## Summary\nFast JSON & RSS extraction for item #{i}."),
                "created_at": format!("2026-12-11T09:{:02}:00+09:00", i % 60),
                "likes_count": 20 + i,
                "stocks_count": 10 + i,
                "comments_count": i % 4,
                "user": { "id": format!("dev_{i}"), "name": format!("Dev {i}") },
                "tags": [{ "name": "Rust" }, { "name": "Performance" }]
            })
        })
        .collect();
    let qiita_json = Value::Array(qiita_items).to_string();

    let iters = 1_000;
    let t_hatena = Instant::now();
    for _ in 0..iters {
        let s = parse_hatena_jsonlite(
            black_box(&hatena_body),
            "https://zenn.dev/example/articles/rust-perf",
            30,
            true,
        )
        .unwrap();
        black_box(s.items.len());
    }
    let hatena_us = t_hatena.elapsed().as_secs_f64() * 1_000_000.0 / (iters as f64);

    let t_zenn = Instant::now();
    for _ in 0..iters {
        let items = parse_rss_or_atom_feed(black_box(&zenn_rss), "zenn", 50);
        black_box(items.len());
    }
    let zenn_us = t_zenn.elapsed().as_secs_f64() * 1_000_000.0 / (iters as f64);

    let t_bsky = Instant::now();
    for _ in 0..iters {
        let items = parse_bluesky_feed_json(black_box(&bsky_feed_json)).unwrap();
        black_box(items.len());
    }
    let bsky_us = t_bsky.elapsed().as_secs_f64() * 1_000_000.0 / (iters as f64);

    let t_qiita = Instant::now();
    for _ in 0..iters {
        let items = parse_qiita_items_json(black_box(&qiita_json), 50).unwrap();
        black_box(items.len());
    }
    let qiita_us = t_qiita.elapsed().as_secs_f64() * 1_000_000.0 / (iters as f64);

    eprintln!(
            "\n[BENCH L5-09 SOCIAL/JP_TECH_NEWS]\n  hatena_500_jsonlite_us = {:.2} us/op\n  zenn_50_rss_us         = {:.2} us/op\n  bluesky_50_feed_us     = {:.2} us/op\n  qiita_50_json_us       = {:.2} us/op\n",
            hatena_us, zenn_us, bsky_us, qiita_us
        );
}

#[test]
fn l5_09_bluesky_typed_fast_paths_and_uri_helpers() {
    assert_eq!(
        normalize_bluesky_actor("https://bsky.app/profile/@alice.bsky.social/post/3k2"),
        "alice.bsky.social"
    );
    assert_eq!(
        normalize_bluesky_post_uri("https://bsky.app/profile/alice.bsky.social/post/3k2").unwrap(),
        "at://alice.bsky.social/app.bsky.feed.post/3k2"
    );
    assert_eq!(
        bsky_uri_to_web_url(
            "at://did:plc:abc/app.bsky.feed.post/3k2",
            Some("alice.bsky.social")
        ),
        "https://bsky.app/profile/alice.bsky.social/post/3k2"
    );

    let thread_json = r#"{
            "thread": {
                "$type": "app.bsky.feed.defs#threadViewPost",
                "post": {
                    "uri": "at://did:plc:abc/app.bsky.feed.post/root",
                    "author": {"handle": "alice.bsky.social", "displayName": "Alice"},
                    "record": {"text": "Root post", "createdAt": "2025-03-01T00:00:00Z", "facets": [{"features": [{"tag": "rust"}]}]},
                    "likeCount": 12
                },
                "replies": [{
                    "post": {
                        "uri": "at://did:plc:def/app.bsky.feed.post/r1",
                        "author": {"handle": "bob.bsky.social"},
                        "record": {"text": "Reply 1", "createdAt": "2025-03-01T00:01:00Z"}
                    }
                }]
            }
        }"#;
    let items = parse_bluesky_thread_json(thread_json).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].tags, vec!["rust".to_owned()]);
    assert_eq!(
        items[0].metrics.get("likes").and_then(Value::as_u64),
        Some(12)
    );

    let not_found = r#"{"thread":{"$type":"app.bsky.feed.defs#notFoundPost"}}"#;
    assert!(parse_bluesky_thread_json(not_found).is_err());
}

#[test]
fn l5_09_jp_tech_news_typed_parsers_and_bot_wall_rejection() {
    let zenn_api = r#"{"articles":[{"id":1,"slug":"rust-fast","title":"Rust Fast","path":"/alice/articles/rust-fast","liked_count":42,"comments_count":3,"published_at":"2025-03-01T00:00:00Z","user":{"username":"alice","name":"Alice"}}]}"#;
    let zenn_items = parse_zenn_articles_list_json(zenn_api, "https://zenn.dev", 10).unwrap();
    assert_eq!(zenn_items.len(), 1);
    assert_eq!(
        zenn_items[0].url,
        "https://zenn.dev/alice/articles/rust-fast"
    );
    assert_eq!(
        zenn_items[0].metrics.get("likes").and_then(Value::as_u64),
        Some(42)
    );

    let qiita_json = r#"[{"id":"q1","title":"Qiita Rust","url":"https://qiita.com/u/items/q1","body":"Hello Qiita","created_at":"2025-03-01T00:00:00Z","user":{"id":"u","name":"User"},"tags":[{"name":"Rust"}],"likes_count":7,"stocks_count":3,"comments_count":1}]"#;
    let qiita_items = parse_qiita_items_json(qiita_json, 10).unwrap();
    assert_eq!(qiita_items.len(), 1);
    assert_eq!(qiita_items[0].tags, vec!["Rust".to_owned()]);
    assert_eq!(
        qiita_items[0].metrics.get("stocks").and_then(Value::as_u64),
        Some(3)
    );

    assert_eq!(
        find_bot_wall_marker("Whoa there, pardner! Blocked by network security"),
        Some("whoa there, pardner")
    );
    assert_eq!(
        find_bot_wall_marker("<html><body>アクセスが集中しています</body></html>"),
        Some("アクセスが集中")
    );
}
