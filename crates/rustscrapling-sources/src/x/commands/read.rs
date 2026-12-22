//! `read`: the raced channels for one post, its cache and thread unrolling.

use super::*;

// ---------------------------------------------------------------------------
// Capability 1: `read` (Hedged Parallel Racing + Fast Circuit-Breaker across
// FxEmbed v2, FxEmbed v1, Syndication, VxTwitter) + `--unroll`
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadLegKind {
    FxEmbedV2,
    FxEmbedV1,
    Syndication,
    VxTwitter,
}

impl ReadLegKind {
    pub(super) fn channel_name(self) -> &'static str {
        match self {
            Self::FxEmbedV2 => "fxembed_v2",
            Self::FxEmbedV1 => "fxembed_v1",
            Self::Syndication => "syndication",
            Self::VxTwitter => "vxtwitter",
        }
    }

    fn priority_rank(self) -> usize {
        match self {
            Self::FxEmbedV2 => 0,
            Self::FxEmbedV1 => 1,
            Self::Syndication => 2,
            Self::VxTwitter => 3,
        }
    }
}

pub(in crate::x) fn mirror_breaker_key(base_url: &str, channel: &str) -> String {
    // Fast ASCII path for standard http(s)://host[:port][/...] URLs without full `Url::parse`.
    if let Some((scheme, rest)) = base_url.split_once("://") {
        let is_http = scheme.eq_ignore_ascii_case("http");
        let is_https = scheme.eq_ignore_ascii_case("https");
        if (is_http || is_https) && base_url.is_ascii() {
            let auth_end = rest
                .bytes()
                .position(|b| matches!(b, b'/' | b'?' | b'#'))
                .unwrap_or(rest.len());
            let authority = &rest[..auth_end];
            if !authority.is_empty()
                && !authority.contains('@')
                && !authority.contains('[')
                && !authority.contains('%')
            {
                let (host, port) = match authority.rsplit_once(':') {
                    Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                        let is_default = (is_http && p == "80") || (is_https && p == "443");
                        (h, if is_default { None } else { Some(p) })
                    }
                    _ => (authority, None),
                };
                if !host.is_empty() {
                    let scheme_lower = if is_https { "https" } else { "http" };
                    let mut out = String::with_capacity(
                        scheme_lower.len()
                            + 3
                            + host.len()
                            + port.map_or(0, |p| 1 + p.len())
                            + 1
                            + channel.len(),
                    );
                    out.push_str(scheme_lower);
                    out.push_str("://");
                    for b in host.bytes() {
                        out.push(b.to_ascii_lowercase() as char);
                    }
                    if let Some(p) = port {
                        out.push(':');
                        out.push_str(p);
                    }
                    out.push('|');
                    out.push_str(channel);
                    return out;
                }
            }
        }
    }
    let origin = Url::parse(base_url)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|_| base_url.to_owned());
    format!("{origin}|{channel}")
}

pub(super) fn is_circuit_tripping_failure(kind: ChannelFailureKind) -> bool {
    matches!(
        kind,
        ChannelFailureKind::BotWall
            | ChannelFailureKind::RateLimited
            | ChannelFailureKind::Forbidden
            | ChannelFailureKind::UpstreamError
            | ChannelFailureKind::Transport
    )
}

#[derive(Clone, Debug)]
struct PlannedReadLeg {
    kind: ReadLegKind,
    url: String,
    breaker_key: String,
    custom_ua: Option<String>,
}

struct ReadLegResult {
    kind: ReadLegKind,
    breaker_key: String,
    post: Option<XPost>,
    attempt: ChannelAttempt,
    trip_circuit: bool,
    trip_reason: Option<String>,
}

async fn execute_read_leg(
    client: Arc<HttpClient>,
    leg: PlannedReadLeg,
    max_body_bytes: usize,
) -> ReadLegResult {
    let channel = leg.kind.channel_name();
    let step = Instant::now();
    let fetch_res = match &leg.custom_ua {
        Some(ua) => {
            fetch_checked_with_ua(&client, &leg.url, "application/json", ua, max_body_bytes).await
        }
        None => fetch_checked(&client, &leg.url, "application/json", max_body_bytes).await,
    };

    match fetch_res {
        Ok((resp, body)) => match serde_json::from_str::<Value>(&body) {
            Ok(json_val) => {
                let parsed = match leg.kind {
                    ReadLegKind::FxEmbedV2 => {
                        let tweet_val = json_val
                            .get("status")
                            .or_else(|| json_val.get("tweet"))
                            .or_else(|| {
                                json_val
                                    .get("data")
                                    .and_then(|d| d.get("status").or_else(|| d.get("tweet")))
                            })
                            .unwrap_or(&json_val);
                        parse_fx_tweet(tweet_val, channel)
                    }
                    ReadLegKind::FxEmbedV1 => {
                        let tweet_val = json_val
                            .get("tweet")
                            .or_else(|| json_val.get("status"))
                            .unwrap_or(&json_val);
                        parse_fx_tweet(tweet_val, channel)
                    }
                    ReadLegKind::Syndication => parse_fx_tweet(&json_val, channel),
                    ReadLegKind::VxTwitter => parse_vx_tweet(&json_val),
                };
                if let Some(post) = parsed {
                    return ReadLegResult {
                        kind: leg.kind,
                        breaker_key: leg.breaker_key,
                        post: Some(post),
                        attempt: ChannelAttempt {
                            channel: channel.to_owned(),
                            target: leg.url,
                            status: Some(resp.status),
                            outcome: "ok".to_owned(),
                            error_kind: None,
                            elapsed_ms: step.elapsed().as_millis() as u64,
                            detail: None,
                        },
                        trip_circuit: false,
                        trip_reason: None,
                    };
                }
                ReadLegResult {
                    kind: leg.kind,
                    breaker_key: leg.breaker_key,
                    post: None,
                    attempt: ChannelAttempt {
                        channel: channel.to_owned(),
                        target: leg.url,
                        status: Some(resp.status),
                        outcome: "failed".to_owned(),
                        error_kind: Some(ChannelFailureKind::Empty.as_str().to_owned()),
                        elapsed_ms: step.elapsed().as_millis() as u64,
                        detail: Some(format!("{channel} response missing tweet payload")),
                    },
                    trip_circuit: false,
                    trip_reason: None,
                }
            }
            Err(e) => ReadLegResult {
                kind: leg.kind,
                breaker_key: leg.breaker_key,
                post: None,
                attempt: ChannelAttempt {
                    channel: channel.to_owned(),
                    target: leg.url,
                    status: Some(resp.status),
                    outcome: "failed".to_owned(),
                    error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: Some(format!("invalid JSON: {e}")),
                },
                trip_circuit: true,
                trip_reason: Some(format!("invalid JSON: {e}")),
            },
        },
        Err(fail) => {
            let trip = is_circuit_tripping_failure(fail.kind);
            let reason = format!("{}: {}", fail.kind.as_str(), fail.detail);
            ReadLegResult {
                kind: leg.kind,
                breaker_key: leg.breaker_key,
                post: None,
                attempt: ChannelAttempt {
                    channel: channel.to_owned(),
                    target: leg.url,
                    status: fail.status,
                    outcome: "failed".to_owned(),
                    error_kind: Some(fail.kind.as_str().to_owned()),
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: Some(fail.detail),
                },
                trip_circuit: trip,
                trip_reason: if trip { Some(reason) } else { None },
            }
        }
    }
}

pub(in crate::x) async fn fetch_single_post(
    client: &Arc<HttpClient>,
    cfg: &XConfig,
    target: &ParsedStatusTarget,
) -> Result<(XPost, String, Vec<ChannelAttempt>), Vec<ChannelAttempt>> {
    let breaker = global_mirror_breaker();
    let handle_seg = target.handle.as_deref().unwrap_or("i");
    let tok = syndication_token(&target.id);

    let mut all_legs = vec![
        PlannedReadLeg {
            kind: ReadLegKind::FxEmbedV2,
            url: format!("{}/2/status/{}", cfg.fx_base_url, target.id),
            breaker_key: mirror_breaker_key(&cfg.fx_base_url, "fxembed_v2"),
            custom_ua: None,
        },
        PlannedReadLeg {
            kind: ReadLegKind::FxEmbedV1,
            url: format!("{}/{handle_seg}/status/{}", cfg.fx_base_url, target.id),
            breaker_key: mirror_breaker_key(&cfg.fx_base_url, "fxembed_v1"),
            custom_ua: None,
        },
        PlannedReadLeg {
            kind: ReadLegKind::Syndication,
            url: format!("{}?id={}&token={tok}", cfg.syndication_url, target.id),
            breaker_key: mirror_breaker_key(&cfg.syndication_url, "syndication"),
            custom_ua: None,
        },
    ];
    if let Some(ref vx_base) = cfg.vx_base_url {
        all_legs.push(PlannedReadLeg {
            kind: ReadLegKind::VxTwitter,
            url: format!("{vx_base}/{handle_seg}/status/{}", target.id),
            breaker_key: mirror_breaker_key(vx_base, "vxtwitter"),
            custom_ua: Some(concat!("RustScrapling/", env!("CARGO_PKG_VERSION")).to_owned()),
        });
    }

    let mut attempts = Vec::new();
    let mut healthy_legs = Vec::new();
    for leg in &all_legs {
        if breaker.is_open(&leg.breaker_key) {
            attempts.push(ChannelAttempt {
                channel: leg.kind.channel_name().to_owned(),
                target: leg.url.clone(),
                status: None,
                outcome: "skipped".to_owned(),
                error_kind: Some("circuit_open".to_owned()),
                elapsed_ms: 0,
                detail: Some("skipped by mirror circuit-breaker (<1ms)".to_owned()),
            });
        } else {
            healthy_legs.push(leg.clone());
        }
    }

    // Half-open fallback: if every mirror is tripped open, probe all legs in parallel
    // so the caller is never permanently locked out during recovery.
    let half_open_all = healthy_legs.is_empty();
    if half_open_all {
        attempts.clear();
        healthy_legs = all_legs;
    }

    // Order healthy legs by health score descending, then canonical priority rank.
    healthy_legs.sort_by(|a, b| {
        let sa = breaker.health_score(&a.breaker_key);
        let sb = breaker.health_score(&b.breaker_key);
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.kind.priority_rank().cmp(&b.kind.priority_rank()))
    });

    let mut join_set: JoinSet<ReadLegResult> = JoinSet::new();
    let mut pending = healthy_legs.into_iter();
    let mut backups_launched = false;

    if half_open_all || cfg.hedge_delay_ms == 0 {
        for leg in pending.by_ref() {
            let c = Arc::clone(client);
            let max_b = cfg.max_body_bytes;
            join_set.spawn(async move { execute_read_leg(c, leg, max_b).await });
        }
        backups_launched = true;
    } else if let Some(primary) = pending.next() {
        let c = Arc::clone(client);
        let max_b = cfg.max_body_bytes;
        join_set.spawn(async move { execute_read_leg(c, primary, max_b).await });
    }

    let hedge_sleep = tokio::time::sleep(Duration::from_millis(cfg.hedge_delay_ms));
    tokio::pin!(hedge_sleep);

    while !join_set.is_empty() {
        let maybe_res = if !backups_launched {
            tokio::select! {
                res = join_set.join_next() => res,
                () = &mut hedge_sleep => {
                    backups_launched = true;
                    for leg in pending.by_ref() {
                        let c = Arc::clone(client);
                        let max_b = cfg.max_body_bytes;
                        join_set.spawn(async move { execute_read_leg(c, leg, max_b).await });
                    }
                    continue;
                }
            }
        } else {
            join_set.join_next().await
        };

        let Some(joined) = maybe_res else {
            break;
        };
        let Ok(res) = joined else {
            continue;
        };

        if let Some(post) = res.post {
            breaker.record_success(&res.breaker_key, res.attempt.elapsed_ms);
            attempts.push(res.attempt);
            join_set.abort_all();
            return Ok((post, res.kind.channel_name().to_owned(), attempts));
        }

        if res.trip_circuit {
            breaker.record_failure(
                &res.breaker_key,
                res.trip_reason
                    .unwrap_or_else(|| "mirror failure".to_owned()),
                true,
            );
        }
        attempts.push(res.attempt);

        // Primary failed fast before hedge timer -> launch backups immediately!
        if !backups_launched {
            backups_launched = true;
            for leg in pending.by_ref() {
                let c = Arc::clone(client);
                let max_b = cfg.max_body_bytes;
                join_set.spawn(async move { execute_read_leg(c, leg, max_b).await });
            }
        }
    }

    Err(attempts)
}

fn parse_vx_tweet(v: &Value) -> Option<XPost> {
    let id = v.get("tweetID").or_else(|| v.get("id")).and_then(|x| {
        x.as_str()
            .map(str::to_owned)
            .or_else(|| x.as_u64().map(|n| n.to_string()))
    })?;
    let text = v
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let author_handle = v
        .get("user_screen_name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let author_name = v
        .get("user_name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let url = v
        .get("tweetURL")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let h = author_handle.as_deref().unwrap_or("i");
            format!("https://x.com/{h}/status/{id}")
        });
    let created_epoch = v.get("date_epoch").and_then(Value::as_i64);
    let created_at = v
        .get("date")
        .and_then(Value::as_str)
        .and_then(parse_timestamp)
        .map(|(_, iso)| iso)
        .or_else(|| v.get("date").and_then(Value::as_str).map(str::to_owned));
    let mut media_urls: Vec<String> = v
        .get("mediaURLs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut media_items = Vec::new();
    if let Some(ext) = v.get("media_extended").and_then(Value::as_array) {
        for item in ext {
            if let Some(u) = item.get("url").and_then(Value::as_str) {
                if !media_urls.iter().any(|m| m == u) {
                    media_urls.push(u.to_owned());
                }
                let size = item.get("size");
                media_items.push(XMediaItem {
                    url: u.to_owned(),
                    kind: item.get("type").and_then(Value::as_str).map(str::to_owned),
                    alt_text: item
                        .get("altText")
                        .or_else(|| item.get("alt_text"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    width: size.and_then(|s| s.get("width")).and_then(Value::as_u64),
                    height: size.and_then(|s| s.get("height")).and_then(Value::as_u64),
                });
            }
        }
    }

    let card = extract_fx_card(v);
    let quote = v
        .get("qrt")
        .or_else(|| v.get("quoted_status"))
        .and_then(parse_vx_tweet)
        .map(Box::new);

    Some(XPost {
        id,
        url,
        author_handle,
        author_name,
        text,
        created_at,
        created_epoch,
        likes: v.get("likes").and_then(Value::as_u64),
        retweets: v.get("retweets").and_then(Value::as_u64),
        replies: v.get("replies").and_then(Value::as_u64),
        views: v.get("views").and_then(Value::as_u64),
        bookmarks: v.get("bookmarks").and_then(Value::as_u64),
        quotes_count: v.get("quotes").and_then(Value::as_u64),
        lang: v.get("lang").and_then(Value::as_str).map(str::to_owned),
        in_reply_to_id: v
            .get("replyingToID")
            .and_then(Value::as_str)
            .map(str::to_owned),
        in_reply_to_handle: v
            .get("replyingTo")
            .and_then(Value::as_str)
            .map(str::to_owned),
        conversation_id: v
            .get("conversationID")
            .and_then(Value::as_str)
            .map(str::to_owned),
        media_urls,
        media_items,
        card,
        quote,
        source_channel: Some("vxtwitter".to_owned()),
        kind: Some("post".to_owned()),
        hydrated: Some(true),
        ..Default::default()
    })
}

/// Compute the sibling status-hydration cache path alongside the Nitter health cache.
/// Returns `None` for loopback test servers so unit/integration tests remain isolated.
fn status_cache_path(cfg: &XConfig) -> Option<PathBuf> {
    if cfg.fx_base_url.contains("127.0.0.1") || cfg.fx_base_url.contains("localhost") {
        return None;
    }
    let parent = cfg.cache_path.parent()?;
    Some(parent.join("x_status_cache.json"))
}

pub fn load_status_cache(path: &Path, now: u64) -> BTreeMap<String, (u64, XPost)> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    let Some(entries) = val.get("entries").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (id, entry) in entries {
        let Some(cached_at) = entry.get("cached_at").and_then(Value::as_u64) else {
            continue;
        };
        if now.saturating_sub(cached_at) > STATUS_CACHE_TTL_SECS {
            continue;
        }
        let Some(post_val) = entry.get("post") else {
            continue;
        };
        if let Some(post) = xpost_from_cache_json(post_val) {
            out.insert(id.clone(), (cached_at, post));
        }
    }
    out
}

fn xpost_from_cache_json(v: &Value) -> Option<XPost> {
    let id = v.get("id")?.as_str()?.to_owned();
    let url = v.get("url")?.as_str()?.to_owned();
    let text = v.get("text")?.as_str()?.to_owned();
    Some(XPost {
        id,
        url,
        author_handle: v
            .get("author_handle")
            .and_then(Value::as_str)
            .map(str::to_owned),
        author_name: v
            .get("author_name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        text,
        created_at: v
            .get("created_at")
            .and_then(Value::as_str)
            .map(str::to_owned),
        created_epoch: v.get("created_epoch").and_then(Value::as_i64),
        likes: v.get("likes").and_then(Value::as_u64),
        retweets: v.get("retweets").and_then(Value::as_u64),
        replies: v.get("replies").and_then(Value::as_u64),
        views: v.get("views").and_then(Value::as_u64),
        lang: v.get("lang").and_then(Value::as_str).map(str::to_owned),
        in_reply_to_id: v
            .get("in_reply_to_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        media_urls: v
            .get("media_urls")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        source_channel: v
            .get("source_channel")
            .and_then(Value::as_str)
            .map(str::to_owned),
        kind: Some("post".to_owned()),
        hydrated: Some(true),
        ..Default::default()
    })
}

pub fn save_status_cache(path: &Path, mut cache: BTreeMap<String, (u64, XPost)>) {
    if cache.len() > STATUS_CACHE_MAX_ENTRIES {
        let mut by_age: Vec<(u64, String)> =
            cache.iter().map(|(k, (ts, _))| (*ts, k.clone())).collect();
        by_age.sort_by_key(|(ts, _)| *ts);
        let to_drop = cache.len() - STATUS_CACHE_MAX_ENTRIES;
        for (_, k) in by_age.into_iter().take(to_drop) {
            cache.remove(&k);
        }
    }
    let mut entries = Map::new();
    for (id, (cached_at, post)) in &cache {
        let mut p_json = post.to_json();
        if let Some(obj) = p_json.as_object_mut() {
            if let Some(ep) = post.created_epoch {
                obj.insert("created_epoch".to_owned(), json!(ep));
            }
        }
        entries.insert(
            id.clone(),
            json!({ "cached_at": cached_at, "post": p_json }),
        );
    }
    let payload = json!({ "version": 1, "entries": Value::Object(entries) });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = atomic_write_bytes(path, &bytes);
    }
}

fn apply_hydrated_fields(dst: &mut XPost, full: XPost) -> bool {
    // Guard against handle mismatch (e.g., stale or synthetic status IDs)
    if let (Some(expected_h), Some(actual_h)) =
        (dst.author_handle.as_deref(), full.author_handle.as_deref())
    {
        if !expected_h.eq_ignore_ascii_case(actual_h) {
            return false;
        }
    }
    if !full.text.is_empty() {
        dst.text = full.text;
    }
    if !full.url.is_empty() {
        dst.url = full.url;
    }
    if full.author_handle.is_some() {
        dst.author_handle = full.author_handle;
    }
    if full.author_name.is_some() {
        dst.author_name = full.author_name;
    }
    if full.created_at.is_some() {
        dst.created_at = full.created_at;
    }
    if full.created_epoch.is_some() {
        dst.created_epoch = full.created_epoch;
    }
    if full.likes.is_some() {
        dst.likes = full.likes;
    }
    if full.retweets.is_some() {
        dst.retweets = full.retweets;
    }
    if full.replies.is_some() {
        dst.replies = full.replies;
    }
    if full.views.is_some() {
        dst.views = full.views;
    }
    if full.bookmarks.is_some() {
        dst.bookmarks = full.bookmarks;
    }
    if full.quotes_count.is_some() {
        dst.quotes_count = full.quotes_count;
    }
    if full.lang.is_some() {
        dst.lang = full.lang;
    }
    if full.in_reply_to_id.is_some() {
        dst.in_reply_to_id = full.in_reply_to_id;
    }
    if full.in_reply_to_handle.is_some() {
        dst.in_reply_to_handle = full.in_reply_to_handle;
    }
    if full.conversation_id.is_some() {
        dst.conversation_id = full.conversation_id;
    }
    if !full.media_urls.is_empty() {
        dst.media_urls = full.media_urls;
    }
    if !full.media_items.is_empty() {
        dst.media_items = full.media_items;
    }
    if full.card.is_some() {
        dst.card = full.card;
    }
    if full.quote.is_some() {
        dst.quote = full.quote;
    }
    if full.author_profile.is_some() {
        dst.author_profile = full.author_profile;
    }
    dst.hydrated = Some(true);
    true
}

/// Hydrate up to `max_hydrate` status posts in parallel (bounded concurrency +
/// 30-min local disk cache to eliminate redundant external HTTP load) via
/// `fetch_single_post`. Returns `(hydrated_total, cache_hits)`.
pub(in crate::x) async fn hydrate_posts_with_client(
    cfg: &XConfig,
    posts: &mut [XPost],
    max_hydrate: usize,
    shared_client: Option<&Arc<HttpClient>>,
) -> (usize, usize) {
    if max_hydrate == 0 || posts.is_empty() {
        return (0, 0);
    }
    let now = now_epoch_secs();
    let cache_file = status_cache_path(cfg);
    let mut disk_cache = cache_file
        .as_deref()
        .map(|p| load_status_cache(p, now))
        .unwrap_or_default();

    let hydrate_timeout = cfg.timeout.min(Duration::from_secs(4));
    let client = match shared_client {
        Some(c) if cfg.timeout <= hydrate_timeout => Arc::clone(c),
        _ => match build_http_client(hydrate_timeout, cfg.direct, cfg.max_body_bytes) {
            Ok(c) => Arc::new(c),
            Err(_) => return (0, 0),
        },
    };
    let shared_cfg = Arc::new(cfg.clone());
    let sem = Arc::new(Semaphore::new(HYDRATION_CONCURRENCY));
    let mut join_set: JoinSet<(usize, Option<XPost>)> = JoinSet::new();
    let mut scheduled_ids = TweetDedupSet::with_capacity(max_hydrate.min(posts.len()));
    let mut scheduled = 0usize;
    let mut hydrated_count = 0usize;
    let mut cache_hits = 0usize;

    for (idx, post) in posts.iter_mut().enumerate() {
        if scheduled >= max_hydrate {
            break;
        }
        if post.kind.as_deref() != Some("post")
            || post.hydrated == Some(true)
            || post.source_channel.as_deref() != Some("local_search_site_x")
            || post.id.is_empty()
            || !post.id.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        if !scheduled_ids.insert(&post.id) {
            continue;
        }
        scheduled += 1;
        if let Some((_, cached_post)) = disk_cache.get(&post.id) {
            if apply_hydrated_fields(post, cached_post.clone()) {
                hydrated_count += 1;
                cache_hits += 1;
                continue;
            }
        }
        let target = ParsedStatusTarget {
            id: post.id.clone(),
            handle: post.author_handle.clone(),
        };
        let cfg_clone = Arc::clone(&shared_cfg);
        let client_clone = Arc::clone(&client);
        let sem_clone = Arc::clone(&sem);
        join_set.spawn(async move {
            let Ok(_permit) = sem_clone.acquire_owned().await else {
                return (idx, None);
            };
            let res = fetch_single_post(&client_clone, &cfg_clone, &target)
                .await
                .ok()
                .map(|(p, _, _)| p);
            (idx, res)
        });
    }

    let mut newly_cached = false;
    while let Some(joined) = join_set.join_next().await {
        if let Ok((idx, Some(full))) = joined {
            if cache_file.is_some() {
                let id_key = full.id.clone();
                let cache_copy = full.clone();
                if apply_hydrated_fields(&mut posts[idx], full) {
                    hydrated_count += 1;
                    disk_cache.insert(id_key, (now, cache_copy));
                    newly_cached = true;
                }
            } else if apply_hydrated_fields(&mut posts[idx], full) {
                hydrated_count += 1;
            }
        }
    }
    if newly_cached {
        if let Some(ref path) = cache_file {
            save_status_cache(path, disk_cache);
        }
    }
    (hydrated_count, cache_hits)
}

#[allow(dead_code)]
pub(in crate::x) async fn hydrate_posts(
    cfg: &XConfig,
    posts: &mut [XPost],
    max_hydrate: usize,
) -> (usize, usize) {
    hydrate_posts_with_client(cfg, posts, max_hydrate, None).await
}

async fn fetch_fast_v2_thread(
    client: &HttpClient,
    cfg: &XConfig,
    status_id: &str,
    cap: usize,
) -> (Vec<XPost>, ChannelAttempt) {
    let thread_url = format!("{}/2/thread/{status_id}", cfg.fx_base_url);
    let t_step = Instant::now();
    let mut fast_thread: Vec<XPost> = Vec::new();
    match fetch_checked(client, &thread_url, "application/json", cfg.max_body_bytes).await {
        Ok((resp, body)) => {
            if let Ok(json_val) = serde_json::from_str::<Value>(&body) {
                let arr = json_val
                    .get("thread")
                    .or_else(|| json_val.get("statuses"))
                    .or_else(|| json_val.get("tweets"))
                    .or_else(|| json_val.get("data").and_then(|d| d.get("thread")))
                    .and_then(Value::as_array);
                if let Some(items) = arr {
                    let mut seen_t = HashSet::new();
                    for item in items {
                        if let Some(p) = parse_fx_tweet(item, "fxembed_v2_thread") {
                            if seen_t.insert(p.id.clone()) {
                                fast_thread.push(p);
                                if fast_thread.len() >= cap {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            let attempt = ChannelAttempt {
                channel: "fxembed_v2_thread".to_owned(),
                target: thread_url,
                status: Some(resp.status),
                outcome: if fast_thread.len() >= 2 {
                    "ok"
                } else {
                    "empty"
                }
                .to_owned(),
                error_kind: None,
                elapsed_ms: t_step.elapsed().as_millis() as u64,
                detail: None,
            };
            (fast_thread, attempt)
        }
        Err(fail) => {
            let attempt = ChannelAttempt {
                channel: "fxembed_v2_thread".to_owned(),
                target: thread_url,
                status: fail.status,
                outcome: "failed".to_owned(),
                error_kind: Some(fail.kind.as_str().to_owned()),
                elapsed_ms: t_step.elapsed().as_millis() as u64,
                detail: Some(fail.detail),
            };
            (fast_thread, attempt)
        }
    }
}

pub(in crate::x) async fn run_read(
    cfg: &XConfig,
    target_raw: &str,
    unroll: bool,
    max_thread: usize,
) -> Result<Value, String> {
    let total_start = Instant::now();
    let target = parse_status_target(target_raw)?;
    let client = Arc::new(build_http_client(
        cfg.timeout,
        cfg.direct,
        cfg.max_body_bytes,
    )?);

    let cap = max_thread.max(1);
    let (single_res, prefetched_thread) = if unroll {
        let (s, t) = tokio::join!(
            fetch_single_post(&client, cfg, &target),
            fetch_fast_v2_thread(&client, cfg, &target.id, cap),
        );
        (s, Some(t))
    } else {
        (fetch_single_post(&client, cfg, &target).await, None)
    };

    let (mut post, channel, mut attempts) = match single_res {
        Ok(res) => res,
        Err(failed_attempts) => {
            let kind = pick_aggregate_error_kind(&failed_attempts);
            return Err(typed_ladder_error(
                kind,
                format!("all X read channels failed for status {}", target.id),
                "Inspect `attempts` for per-channel reasons (bot_wall, rate_limited, 404, or transport)",
                total_start.elapsed().as_millis() as u64,
                &failed_attempts,
            ));
        }
    };

    let mut thread_posts: Option<Vec<XPost>> = None;
    if let Some((fast_thread, thread_attempt)) = prefetched_thread {
        attempts.push(thread_attempt);
        if fast_thread.len() >= 2 {
            thread_posts = Some(fast_thread);
        } else {
            // Fallback: cycle-safe parent-walk via `in_reply_to_id`
            let mut visited = HashSet::new();
            visited.insert(post.id.clone());
            let mut ancestors: Vec<XPost> = Vec::new();
            let mut next_parent_id = post.in_reply_to_id.clone();

            while ancestors.len() + 1 < cap {
                let Some(parent_id) = next_parent_id.take() else {
                    break;
                };
                if parent_id.is_empty()
                    || !parent_id.bytes().all(|b| b.is_ascii_digit())
                    || !visited.insert(parent_id.clone())
                {
                    break;
                }
                let parent_target = ParsedStatusTarget {
                    id: parent_id,
                    handle: None,
                };
                match fetch_single_post(&client, cfg, &parent_target).await {
                    Ok((parent_post, _, parent_attempts)) => {
                        attempts.extend(parent_attempts);
                        next_parent_id = parent_post.in_reply_to_id.clone();
                        ancestors.push(parent_post);
                    }
                    Err(parent_attempts) => {
                        attempts.extend(parent_attempts);
                        break;
                    }
                }
            }

            // Chronological order: root ancestor first -> ... -> target post last
            ancestors.reverse();
            ancestors.push(post.clone());
            thread_posts = Some(ancestors);
        }
    }

    let freshness = if let Some(ref t) = thread_posts {
        compute_freshness(t)
    } else {
        compute_freshness(std::slice::from_ref(&post))
    };

    let mut escaped = sanitize_post(&mut post, cfg.wrap_untrusted);
    if let Some(ref mut t) = thread_posts {
        for p in t.iter_mut() {
            escaped += sanitize_post(p, cfg.wrap_untrusted);
        }
    }

    let mut payload = Map::new();
    payload.insert("schema_version".to_owned(), json!(1));
    payload.insert("command".to_owned(), json!("x.read"));
    payload.insert("channel".to_owned(), json!(channel));
    payload.insert(
        "elapsed_ms".to_owned(),
        json!(total_start.elapsed().as_millis() as u64),
    );
    payload.insert("freshness".to_owned(), json!(freshness));
    payload.insert("untrusted_wrapped".to_owned(), json!(cfg.wrap_untrusted));
    payload.insert("untrusted_markers_escaped".to_owned(), json!(escaped));
    payload.insert("post".to_owned(), post.to_json());
    if let Some(t) = thread_posts {
        payload.insert("thread_count".to_owned(), json!(t.len()));
        payload.insert("thread".to_owned(), posts_to_json(&t));
    }
    payload.insert("attempts".to_owned(), attempts_to_json(&attempts));
    Ok(Value::Object(payload))
}
