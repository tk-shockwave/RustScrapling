//! Login-free emerging SNS & collective-intelligence source adapters (Issue #306).
//!
//! Pure-HTTP, no-auth adapters for public protocols and feeds:
//! - `bluesky` (`bsky`): AT Protocol public AppView API (`public.api.bsky.app`)
//!   for post search, author profiles, and post threads.
//! - `mastodon` (`fedi`): Fediverse / Mastodon public REST API for hashtag
//!   timelines, public timelines, status search, and status threads.
//! - `telegram` (`tg`): Public channel lightweight HTML preview (`t.me/s/<channel>`).
//! - `hatena` (`hatebu`): Hatena Bookmark Entry JSONLite API for collective-intelligence
//!   bookmark counts and comments on any URL.
//! - `zenn`: Public Zenn RSS feeds (trending, topic, or user).
//! - `note`: Public note.com RSS feeds (creator or hashtag).
//! - `qiita`: Public Qiita API v2 (search) and Atom feeds (tag or user).
//! - `substack`: Public Substack publication RSS feeds.
//!
//! Cross-cutting guarantees:
//! - Untrusted content wrapping (`<<<RUSTSCRAPLING_UNTRUSTED_CONTENT ...>>>`) with
//!   case-insensitive marker collision escaping and control/bidi-character stripping.
//! - Same-host HTTPS redirect enforcement (loopback HTTP allowed for local mocks)
//!   and 4 MiB response body cap.
//! - Explicit endpoint override via `--base-url` or per-platform environment variables
//!   (`RUSTSCRAPLING_BLUESKY_BASE_URL`, `RUSTSCRAPLING_MASTODON_BASE_URL`,
//!   `RUSTSCRAPLING_TELEGRAM_BASE_URL`, `RUSTSCRAPLING_HATENA_BASE_URL`,
//!   `RUSTSCRAPLING_ZENN_BASE_URL`, `RUSTSCRAPLING_NOTE_BASE_URL`,
//!   `RUSTSCRAPLING_QIITA_BASE_URL`, `RUSTSCRAPLING_SUBSTACK_BASE_URL`).
//! - Unified `schema_version: 1` JSON, Markdown (`--format md` / `--md`), and Text outputs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand, ValueEnum};
use rustscrapling_http::{HttpClient, HttpOptions, HttpRequest, HttpResponse};
use serde_json::{json, Map, Value};
use url::Url;

use crate::common::{
    classify_status_kind, decode_response_text, decode_xml_entities, decode_xml_entities_cow,
    decode_xml_entity_char, env_non_empty, extract_structured_page_post, extract_xml_attr_raw,
    extract_xml_blocks_limit, extract_xml_tag, find_ascii_ci, is_loopback_host, resolve_base_url,
    response_header, sanitize_untrusted_in_place, strip_cdata, typed_error,
    validate_redirect_target as common_validate_redirect_target, SourceErrorKind,
};
#[allow(unused_imports)]
pub use crate::common::{
    escape_untrusted_markers, sanitize_and_wrap_untrusted, strip_control_chars,
};
use rustscrapling_request::policy;

mod bluesky;
mod feed;
mod fetch;
mod hatena;
mod mastodon;
mod render;
mod tech_blogs;
mod telegram;

pub use bluesky::*;
pub use feed::*;
pub use fetch::*;
pub use hatena::*;
pub use mastodon::*;
pub use render::*;
pub use tech_blogs::*;
pub use telegram::*;

#[cfg(test)]
mod tests;

const DEFAULT_BLUESKY_BASE: &str = "https://public.api.bsky.app";
const DEFAULT_MASTODON_BASE: &str = "https://mastodon.social";
const DEFAULT_TELEGRAM_BASE: &str = "https://t.me";
const DEFAULT_HATENA_BASE: &str = "https://b.hatena.ne.jp";
const DEFAULT_ZENN_BASE: &str = "https://zenn.dev";
const DEFAULT_NOTE_BASE: &str = "https://note.com";
const DEFAULT_QIITA_BASE: &str = "https://qiita.com";

pub const BLUESKY_BASE_ENV: &str = "RUSTSCRAPLING_BLUESKY_BASE_URL";
pub const MASTODON_BASE_ENV: &str = "RUSTSCRAPLING_MASTODON_BASE_URL";
pub const TELEGRAM_BASE_ENV: &str = "RUSTSCRAPLING_TELEGRAM_BASE_URL";
pub const HATENA_BASE_ENV: &str = "RUSTSCRAPLING_HATENA_BASE_URL";
pub const ZENN_BASE_ENV: &str = "RUSTSCRAPLING_ZENN_BASE_URL";
pub const NOTE_BASE_ENV: &str = "RUSTSCRAPLING_NOTE_BASE_URL";
pub const QIITA_BASE_ENV: &str = "RUSTSCRAPLING_QIITA_BASE_URL";
pub const SUBSTACK_BASE_ENV: &str = "RUSTSCRAPLING_SUBSTACK_BASE_URL";

const DEFAULT_MAX_BODY_BYTES: usize = 4 * 1024 * 1024; // 4 MiB
const MAX_REDIRECTS: usize = 5;
const SOCIAL_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36 RustScrapling/0.1";

const BOT_WALL_MARKERS: &[&str] = &[
    "just a moment...",
    "cf-browser-verification",
    "/cdn-cgi/challenge-platform/",
    "challenges.cloudflare.com/turnstile",
    "anubis_challenge",
    "techaro.lol/anubis",
    "verify you are human",
    "please verify you are a human",
    "enable javascript and cookies",
    "checking your browser",
    "access denied",
    "ddos-guard",
    "incapsula",
    "whoa there, pardner",
    "blocked by network security",
    "アクセスが集中",
    "ロボットによるアクセス",
];

// ---------------------------------------------------------------------------
// CLI Arguments
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SocialOutputFormat {
    Json,
    Md,
    Text,
}

#[derive(Clone, Debug, Args)]
pub struct SocialCommonArgs {
    /// Output format (JSON is the default for agents; `--md` shorthand supported).
    #[arg(long, value_enum, global = true, default_value_t = SocialOutputFormat::Json)]
    pub format: SocialOutputFormat,
    /// Save full output to a file and print a compact JSON receipt to stdout.
    #[arg(long, global = true, value_name = "PATH")]
    pub out: Option<PathBuf>,
    /// Maximum Unicode characters printed to stdout (excluding file output).
    #[arg(long, global = true)]
    pub max_chars: Option<usize>,
    /// Per-request HTTP timeout in seconds.
    #[arg(long, global = true, default_value_t = 15)]
    pub timeout: u64,
    /// Direct HTTP without environment proxies.
    #[arg(long, global = true)]
    pub direct: bool,
    /// Override target platform base URL (useful for mirrors or deterministic tests).
    #[arg(long, global = true, value_name = "URL")]
    pub base_url: Option<String>,
    /// Disable untrusted-content boundary markers (control/bidi chars are still stripped).
    #[arg(long, global = true)]
    pub no_wrap_untrusted: bool,
    /// Allow returning exit 0 when 0 items are returned.
    #[arg(long, global = true)]
    pub allow_empty: bool,
}

#[derive(Clone, Debug, Args)]
pub struct SocialArgs {
    #[command(flatten)]
    pub common: SocialCommonArgs,
    #[command(subcommand)]
    pub platform: SocialPlatform,
}

#[derive(Clone, Debug, Subcommand)]
pub enum SocialPlatform {
    /// Query Bluesky via the login-free AT Protocol public AppView API.
    #[command(alias = "bsky")]
    Bluesky {
        #[command(subcommand)]
        action: BlueskyAction,
    },
    /// Query Mastodon / Fediverse instances via the public REST API.
    #[command(alias = "fedi", alias = "fediverse")]
    Mastodon {
        #[command(subcommand)]
        action: MastodonAction,
    },
    /// Fetch posts from a public Telegram channel via lightweight `t.me/s/<channel>` HTML.
    #[command(alias = "tg")]
    Telegram {
        /// Channel handle (`channel`, `@channel`, `https://t.me/channel`, or `https://t.me/s/channel`).
        channel: String,
        /// Maximum number of messages to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Optional message ID cursor (`?before=<ID>`) for older posts.
        #[arg(long)]
        before: Option<u64>,
    },
    /// Fetch Hatena Bookmark entry metadata and collective-intelligence comments for a URL.
    #[command(alias = "hatebu", alias = "hb")]
    Hatena {
        /// Target article URL to look up on Hatena Bookmark.
        url: String,
        /// Maximum number of bookmark comments to return.
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Include only bookmarks that have a non-empty comment.
        #[arg(long)]
        comments_only: bool,
    },
    /// Fetch Zenn public RSS feeds (trending, topic, or user).
    Zenn {
        /// Optional target: Zenn URL, `@username`, or `topic:<slug>` (defaults to trending feed).
        target: Option<String>,
        /// Fetch a topic feed (`/topics/<slug>/feed`).
        #[arg(long)]
        topic: Option<String>,
        /// Fetch a user feed (`/<username>/feed`).
        #[arg(long)]
        user: Option<String>,
        /// Maximum number of articles to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Fetch note.com public RSS feeds (creator or hashtag).
    Note {
        /// Creator username (`user` / `@user`), `#hashtag`, or full `https://note.com/...` URL.
        target: Option<String>,
        /// Fetch a hashtag feed (`/hashtag/<tag>/rss`).
        #[arg(long)]
        hashtag: Option<String>,
        /// Maximum number of notes to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Fetch Qiita public items (JSON API v2 search or Atom feeds for tags/users).
    Qiita {
        /// Search query (uses `/api/v2/items?query=...`), or omit when using `--tag` / `--user`.
        query: Option<String>,
        /// Fetch tag Atom feed (`/tags/<tag>/feed`).
        #[arg(long)]
        tag: Option<String>,
        /// Fetch user Atom feed (`/<user>/feed`).
        #[arg(long)]
        user: Option<String>,
        /// Maximum number of items to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Fetch Substack publication RSS feed (`https://<pub>.substack.com/feed` or custom URL).
    Substack {
        /// Publication subdomain (`stratechery`), or full publication/feed URL.
        publication: String,
        /// Maximum number of posts to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Extract structured post content from Threads / OGP-heavy JS-gated SNS URLs via pure HTTP.
    #[command(alias = "ogp", alias = "ig")]
    Threads {
        /// Target post or profile URL (e.g. `https://www.threads.net/@user/post/...`).
        url: String,
    },
}

#[derive(Clone, Debug, Subcommand)]
pub enum BlueskyAction {
    /// Search public Bluesky posts (`app.bsky.feed.searchPosts`).
    Search {
        /// Search query string.
        query: String,
        /// Maximum number of posts to return (1..=100).
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Sort order (`latest` or `top`).
        #[arg(long, default_value = "latest")]
        sort: String,
    },
    /// Fetch a Bluesky author's recent feed (`app.bsky.feed.getAuthorFeed`).
    #[command(alias = "user", alias = "timeline")]
    Profile {
        /// Bluesky handle (`@alice.bsky.social`, `alice.bsky.social`), DID, or profile URL.
        actor: String,
        /// Maximum number of posts to return (1..=100).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Fetch a Bluesky post and its conversation thread (`app.bsky.feed.getPostThread`).
    #[command(alias = "post", alias = "read")]
    Thread {
        /// AT URI (`at://did:.../app.bsky.feed.post/...`) or `https://bsky.app/profile/<actor>/post/<rkey>`.
        target: String,
        /// Reply tree traversal depth.
        #[arg(long, default_value_t = 6)]
        depth: usize,
    },
}

#[derive(Clone, Debug, Subcommand)]
pub enum MastodonAction {
    /// Fetch a public hashtag timeline (`/api/v1/timelines/tag/<tag>`).
    #[command(alias = "hashtag")]
    Tag {
        /// Hashtag name (with or without leading `#`).
        tag: String,
        /// Mastodon instance base URL (default: `https://mastodon.social`).
        #[arg(long, value_name = "URL")]
        instance: Option<String>,
        /// Maximum number of statuses to return (1..=40).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Fetch a public timeline (`/api/v1/timelines/public`).
    Timeline {
        /// Mastodon instance base URL (default: `https://mastodon.social`).
        #[arg(long, value_name = "URL")]
        instance: Option<String>,
        /// Only include local instance statuses (`local=true`).
        #[arg(long)]
        local: bool,
        /// Maximum number of statuses to return (1..=40).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Search public statuses (`/api/v2/search?type=statuses`).
    Search {
        /// Search query string.
        query: String,
        /// Mastodon instance base URL (default: `https://mastodon.social`).
        #[arg(long, value_name = "URL")]
        instance: Option<String>,
        /// Maximum number of statuses to return (1..=40).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Fetch a status and its ancestor/descendant thread context.
    #[command(alias = "post", alias = "read")]
    Thread {
        /// Status URL (`https://instance/@user/12345`) or numeric status ID.
        target: String,
        /// Mastodon instance base URL (inferred from URL when omitted).
        #[arg(long, value_name = "URL")]
        instance: Option<String>,
    },
    /// Look up a Mastodon account (`/api/v1/accounts/lookup`) and fetch recent statuses.
    #[command(alias = "user", alias = "account")]
    Profile {
        /// Account handle (`@user`, `user@instance.tld`, or `https://instance/@user`).
        actor: String,
        /// Mastodon instance base URL (inferred from URL/handle when omitted).
        #[arg(long, value_name = "URL")]
        instance: Option<String>,
        /// Maximum number of statuses to return (1..=40).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

// ---------------------------------------------------------------------------
// Core Data Model & Errors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SocialMediaItem {
    pub url: String,
    pub kind: Option<String>,
    pub alt_text: Option<String>,
}

impl SocialMediaItem {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("url".to_owned(), json!(self.url));
        if let Some(k) = &self.kind {
            map.insert("kind".to_owned(), json!(k));
        }
        if let Some(alt) = &self.alt_text {
            map.insert("alt_text".to_owned(), json!(alt));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SocialCard {
    pub title: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub image_url: Option<String>,
}

impl SocialCard {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        if let Some(t) = &self.title {
            map.insert("title".to_owned(), json!(t));
        }
        if let Some(d) = &self.description {
            map.insert("description".to_owned(), json!(d));
        }
        if let Some(u) = &self.url {
            map.insert("url".to_owned(), json!(u));
        }
        if let Some(i) = &self.image_url {
            map.insert("image_url".to_owned(), json!(i));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SocialItem {
    pub id: String,
    pub platform: String,
    pub url: String,
    pub author: Option<String>,
    pub author_handle: Option<String>,
    pub title: Option<String>,
    pub text: String,
    pub created_at: Option<String>,
    pub tags: Vec<String>,
    pub metrics: BTreeMap<String, Value>,
    pub links: Vec<String>,
    pub media: Vec<SocialMediaItem>,
    pub card: Option<SocialCard>,
    pub quote: Option<Box<SocialItem>>,
    pub in_reply_to: Option<String>,
}

impl SocialItem {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_owned(), json!(self.id));
        map.insert("platform".to_owned(), json!(self.platform));
        map.insert("url".to_owned(), json!(self.url));
        if let Some(author) = &self.author {
            map.insert("author".to_owned(), json!(author));
        }
        if let Some(handle) = &self.author_handle {
            map.insert("author_handle".to_owned(), json!(handle));
        }
        if let Some(title) = &self.title {
            map.insert("title".to_owned(), json!(title));
        }
        map.insert("text".to_owned(), json!(self.text));
        if let Some(ts) = &self.created_at {
            map.insert("created_at".to_owned(), json!(ts));
        }
        if let Some(parent) = &self.in_reply_to {
            map.insert("in_reply_to".to_owned(), json!(parent));
        }
        if !self.tags.is_empty() {
            map.insert("tags".to_owned(), json!(self.tags));
        }
        if !self.metrics.is_empty() {
            map.insert("metrics".to_owned(), json!(self.metrics));
        }
        if !self.links.is_empty() {
            map.insert("links".to_owned(), json!(self.links));
        }
        if !self.media.is_empty() {
            map.insert(
                "media".to_owned(),
                Value::Array(self.media.iter().map(SocialMediaItem::to_json).collect()),
            );
        }
        if let Some(card) = &self.card {
            map.insert("card".to_owned(), card.to_json());
        }
        if let Some(quote) = &self.quote {
            map.insert("quote".to_owned(), quote.to_json());
        }
        Value::Object(map)
    }
}

struct SocialConfig {
    timeout: Duration,
    direct: bool,
    base_url: Option<String>,
    wrap_untrusted: bool,
    format: SocialOutputFormat,
    out: Option<PathBuf>,
    max_chars: Option<usize>,
    max_body_bytes: usize,
    allow_empty: bool,
}

fn sanitize_single_item(item: &mut SocialItem, wrap: bool) -> usize {
    let mut collisions = 0usize;
    if wrap {
        let source = if item.url.is_empty() {
            item.platform.as_str()
        } else {
            item.url.as_str()
        };
        let (wrapped_text, c1) = sanitize_and_wrap_untrusted(&item.text, source, true);
        item.text = wrapped_text;
        collisions += c1;

        if let Some(title) = item.title.take() {
            let (wrapped_title, c2) = sanitize_and_wrap_untrusted(&title, source, true);
            item.title = Some(wrapped_title);
            collisions += c2;
        }
    } else {
        collisions += sanitize_untrusted_in_place(&mut item.text);
        if let Some(title) = item.title.as_mut() {
            collisions += sanitize_untrusted_in_place(title);
        }
    }
    if let Some(author) = item.author.as_mut() {
        collisions += sanitize_untrusted_in_place(author);
    }
    if let Some(handle) = item.author_handle.as_mut() {
        collisions += sanitize_untrusted_in_place(handle);
    }
    for tag in &mut item.tags {
        collisions += sanitize_untrusted_in_place(tag);
    }
    for media in &mut item.media {
        if let Some(alt) = media.alt_text.as_mut() {
            collisions += sanitize_untrusted_in_place(alt);
        }
    }
    if let Some(card) = item.card.as_mut() {
        if let Some(t) = card.title.as_mut() {
            collisions += sanitize_untrusted_in_place(t);
        }
        if let Some(d) = card.description.as_mut() {
            collisions += sanitize_untrusted_in_place(d);
        }
    }
    if let Some(quote) = item.quote.as_deref_mut() {
        collisions += sanitize_single_item(quote, wrap);
    }
    collisions
}

fn sanitize_items(items: &mut [SocialItem], wrap: bool) -> usize {
    let mut collisions = 0usize;
    for item in items {
        collisions += sanitize_single_item(item, wrap);
    }
    collisions
}

fn freshest_timestamp(items: &[SocialItem]) -> Option<String> {
    items
        .iter()
        .filter_map(|i| i.created_at.as_deref())
        .filter(|s| !s.is_empty())
        .max()
        .map(str::to_owned)
}

// ---------------------------------------------------------------------------
// Entry Point
// ---------------------------------------------------------------------------

async fn run_threads(cfg: &SocialConfig, url_raw: &str) -> Result<Value, String> {
    let started = Instant::now();
    let trimmed = url_raw.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(typed_error(
            "invalid_request",
            format!("Threads/OGP target must be an HTTP(S) URL: '{url_raw}'"),
            "Pass a full post URL like https://www.threads.net/@user/post/...",
        ));
    }
    let client = build_http_client(cfg.timeout, cfg.direct)?;
    let (final_url, html) = fetch_checked(
        &client,
        trimmed,
        "text/html,application/xhtml+xml",
        cfg.max_body_bytes,
    )
    .await?;

    let mut items = Vec::new();
    let mut source_kind = "none".to_owned();
    if let Some((item, src)) = parse_structured_social_html(&html, &final_url, "threads") {
        source_kind = src;
        items.push(item);
    }
    ensure_non_empty(
        &items,
        cfg.allow_empty,
        "Threads / structured SNS page",
        "No JSON-LD, __NEXT_DATA__, or OGP metadata was found on the page",
    )?;
    let freshness = freshest_timestamp(&items);
    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
    Ok(build_payload(
        "social.threads",
        "threads",
        "structured_html_meta",
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({ "extraction_source": source_kind, "target": trimmed }),
        &items,
    ))
}

pub fn run(args: SocialArgs) -> Result<(), String> {
    let cfg = SocialConfig {
        timeout: Duration::from_secs(args.common.timeout.max(1)),
        direct: args.common.direct,
        base_url: args.common.base_url.clone(),
        wrap_untrusted: !args.common.no_wrap_untrusted,
        format: args.common.format,
        out: args.common.out.clone(),
        max_chars: args.common.max_chars,
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_empty: args.common.allow_empty,
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| {
            typed_error(
                "runtime",
                format!("tokio runtime init failed: {e}"),
                "Retry",
            )
        })?;

    let payload = rt.block_on(async {
        match &args.platform {
            SocialPlatform::Bluesky { action } => run_bluesky(&cfg, action).await,
            SocialPlatform::Mastodon { action } => run_mastodon(&cfg, action).await,
            SocialPlatform::Telegram {
                channel,
                limit,
                before,
            } => run_telegram(&cfg, channel, *limit, *before).await,
            SocialPlatform::Hatena {
                url,
                limit,
                comments_only,
            } => run_hatena(&cfg, url, *limit, *comments_only).await,
            SocialPlatform::Zenn {
                target,
                topic,
                user,
                limit,
            } => {
                run_zenn(
                    &cfg,
                    target.as_deref(),
                    topic.as_deref(),
                    user.as_deref(),
                    *limit,
                )
                .await
            }
            SocialPlatform::Note {
                target,
                hashtag,
                limit,
            } => run_note(&cfg, target.as_deref(), hashtag.as_deref(), *limit).await,
            SocialPlatform::Qiita {
                query,
                tag,
                user,
                limit,
            } => {
                run_qiita(
                    &cfg,
                    query.as_deref(),
                    tag.as_deref(),
                    user.as_deref(),
                    *limit,
                )
                .await
            }
            SocialPlatform::Substack { publication, limit } => {
                run_substack(&cfg, publication, *limit).await
            }
            SocialPlatform::Threads { url } => run_threads(&cfg, url).await,
        }
    })?;

    emit_output(&cfg, &payload)
}
