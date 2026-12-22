//! `profile`: a user and their recent posts.

use super::*;

// ---------------------------------------------------------------------------
// Capability 3: `profile` (FxEmbed v1 user + v2 profile -> Nitter -> local search hydrated)
// ---------------------------------------------------------------------------

pub(in crate::x) async fn fetch_fx_user_profile(
    client: &HttpClient,
    cfg: &XConfig,
    handle: &str,
) -> (Option<XUserProfile>, ChannelAttempt) {
    let user_url = format!("{}/{handle}", cfg.fx_base_url);
    let step = Instant::now();
    match fetch_checked(client, &user_url, "application/json", cfg.max_body_bytes).await {
        Ok((resp, body)) => match serde_json::from_str::<Value>(&body) {
            Ok(json_val) => {
                if let Some(profile) = parse_fx_user_profile(&json_val) {
                    let attempt = ChannelAttempt {
                        channel: "fxembed_v1_user".to_owned(),
                        target: user_url,
                        status: Some(resp.status),
                        outcome: "ok".to_owned(),
                        error_kind: None,
                        elapsed_ms: step.elapsed().as_millis() as u64,
                        detail: None,
                    };
                    return (Some(profile), attempt);
                }
                let attempt = ChannelAttempt {
                    channel: "fxembed_v1_user".to_owned(),
                    target: user_url,
                    status: Some(resp.status),
                    outcome: "failed".to_owned(),
                    error_kind: Some(ChannelFailureKind::Empty.as_str().to_owned()),
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: Some("response JSON missing user profile payload".to_owned()),
                };
                (None, attempt)
            }
            Err(e) => {
                let attempt = ChannelAttempt {
                    channel: "fxembed_v1_user".to_owned(),
                    target: user_url,
                    status: Some(resp.status),
                    outcome: "failed".to_owned(),
                    error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: Some(format!("invalid JSON: {e}")),
                };
                (None, attempt)
            }
        },
        Err(fail) => {
            let attempt = ChannelAttempt {
                channel: "fxembed_v1_user".to_owned(),
                target: user_url,
                status: fail.status,
                outcome: "failed".to_owned(),
                error_kind: Some(fail.kind.as_str().to_owned()),
                elapsed_ms: step.elapsed().as_millis() as u64,
                detail: Some(fail.detail),
            };
            (None, attempt)
        }
    }
}

pub(in crate::x) async fn run_profile(
    cfg: &XConfig,
    handle_raw: &str,
    count: usize,
    with_replies: bool,
    provider_url_arg: Option<&str>,
    no_local_search: bool,
) -> Result<Value, String> {
    let total_start = Instant::now();
    let handle = parse_handle(handle_raw)?;
    let count = count.max(1);
    let client = Arc::new(build_http_client(
        cfg.timeout,
        cfg.direct,
        cfg.max_body_bytes,
    )?);
    let mut attempts = Vec::new();

    let local_provider = if no_local_search {
        None
    } else {
        provider_url_arg
            .map(str::to_owned)
            .or_else(|| env_non_empty("RUSTXNG_ENDPOINT"))
            .or_else(|| env_non_empty("RUSTSCRAPLING_SEARCH_PROVIDER_URL"))
    };

    // 1. Hedged parallel racing across FxEmbed v2 profile + Yahoo! Realtime `ID:<handle>`
    //    with fast (<1ms) circuit-breaker skipping for dead/rate-limited mirrors, alongside
    //    FxEmbed v1 user metadata and local search hydration.
    let breaker = global_mirror_breaker();
    let fx_profile_bkey = mirror_breaker_key(&cfg.fx_base_url, "fxembed_v2_profile");
    let yahoo_profile_bkey =
        mirror_breaker_key(&cfg.yahoo_realtime_base_url, "yahoo_realtime_profile");

    let with_replies_flag = if with_replies { "1" } else { "0" };
    let fx_url = format!(
        "{}/2/profile/{handle}/statuses?count={count}&with_replies={with_replies_flag}",
        cfg.fx_base_url
    );
    let fx_open = breaker.is_open(&fx_profile_bkey);
    let yahoo_open = breaker.is_open(&yahoo_profile_bkey);

    let v2_fut = async {
        let mut v2_attempts = Vec::new();
        let mut v2_posts: Vec<XPost> = Vec::new();
        if fx_open {
            v2_attempts.push(ChannelAttempt {
                channel: "fxembed_v2_profile".to_owned(),
                target: fx_url.clone(),
                status: None,
                outcome: "skipped".to_owned(),
                error_kind: Some("circuit_open".to_owned()),
                elapsed_ms: 0,
                detail: Some("skipped by mirror circuit-breaker (<1ms)".to_owned()),
            });
            return (v2_posts, v2_attempts);
        }
        for attempt_idx in 0..2 {
            let step = Instant::now();
            match fetch_checked(&client, &fx_url, "application/json", cfg.max_body_bytes).await {
                Ok((resp, body)) => match serde_json::from_str::<Value>(&body) {
                    Ok(json_val) => {
                        let arr = json_val
                            .get("statuses")
                            .or_else(|| json_val.get("tweets"))
                            .or_else(|| json_val.get("posts"))
                            .or_else(|| json_val.get("data").and_then(|d| d.get("statuses")))
                            .and_then(Value::as_array);
                        let posts: Vec<XPost> = arr
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|v| parse_fx_tweet(v, "fxembed_v2_profile"))
                                    .take(count)
                                    .collect()
                            })
                            .unwrap_or_default();

                        if !posts.is_empty() {
                            let elapsed = step.elapsed().as_millis() as u64;
                            breaker.record_success(&fx_profile_bkey, elapsed);
                            v2_attempts.push(ChannelAttempt {
                                channel: "fxembed_v2_profile".to_owned(),
                                target: fx_url.clone(),
                                status: Some(resp.status),
                                outcome: "ok".to_owned(),
                                error_kind: None,
                                elapsed_ms: elapsed,
                                detail: if attempt_idx == 1 {
                                    Some("succeeded on retry".to_owned())
                                } else {
                                    None
                                },
                            });
                            v2_posts = posts;
                            break;
                        }

                        v2_attempts.push(ChannelAttempt {
                            channel: "fxembed_v2_profile".to_owned(),
                            target: fx_url.clone(),
                            status: Some(resp.status),
                            outcome: "failed".to_owned(),
                            error_kind: Some(ChannelFailureKind::Empty.as_str().to_owned()),
                            elapsed_ms: step.elapsed().as_millis() as u64,
                            detail: Some("profile statuses array empty".to_owned()),
                        });
                        // Empty valid response does not need retry; fall through
                        break;
                    }
                    Err(e) => {
                        breaker.record_failure(
                            &fx_profile_bkey,
                            format!("invalid JSON: {e}"),
                            true,
                        );
                        v2_attempts.push(ChannelAttempt {
                            channel: "fxembed_v2_profile".to_owned(),
                            target: fx_url.clone(),
                            status: Some(resp.status),
                            outcome: "failed".to_owned(),
                            error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                            elapsed_ms: step.elapsed().as_millis() as u64,
                            detail: Some(format!("invalid JSON: {e}")),
                        });
                    }
                },
                Err(fail) => {
                    if is_circuit_tripping_failure(fail.kind) {
                        breaker.record_failure(
                            &fx_profile_bkey,
                            format!("{}: {}", fail.kind.as_str(), fail.detail),
                            true,
                        );
                    }
                    v2_attempts.push(ChannelAttempt {
                        channel: "fxembed_v2_profile".to_owned(),
                        target: fx_url.clone(),
                        status: fail.status,
                        outcome: "failed".to_owned(),
                        error_kind: Some(fail.kind.as_str().to_owned()),
                        elapsed_ms: step.elapsed().as_millis() as u64,
                        detail: Some(fail.detail),
                    });
                    if matches!(
                        fail.kind,
                        ChannelFailureKind::RedirectBlocked
                            | ChannelFailureKind::NotFound
                            | ChannelFailureKind::Forbidden
                            | ChannelFailureKind::RateLimited
                            | ChannelFailureKind::BotWall
                    ) {
                        break;
                    }
                }
            }
        }
        (v2_posts, v2_attempts)
    };

    let yahoo_fut = async {
        if yahoo_open {
            return (
                Vec::<XPost>::new(),
                vec![ChannelAttempt {
                    channel: "yahoo_realtime_profile".to_owned(),
                    target: format!("{}/search?p=ID%3A{handle}", cfg.yahoo_realtime_base_url),
                    status: None,
                    outcome: "skipped".to_owned(),
                    error_kind: Some("circuit_open".to_owned()),
                    elapsed_ms: 0,
                    detail: Some("skipped by mirror circuit-breaker (<1ms)".to_owned()),
                }],
            );
        }
        let step = Instant::now();
        let yahoo_query = format!("ID:{handle}");
        let yahoo_leg = run_yahoo_realtime_timeline_leg(
            cfg,
            &yahoo_query,
            count,
            false,
            "yahoo_realtime_profile",
            None,
        )
        .await;
        let mut y_posts: Vec<XPost> = yahoo_leg
            .posts
            .into_iter()
            .filter(|p| {
                p.author_handle
                    .as_deref()
                    .is_none_or(|h| h.eq_ignore_ascii_case(&handle))
                    && (with_replies || p.in_reply_to_id.is_none())
            })
            .collect();
        y_posts.sort_by(|a, b| {
            b.created_epoch
                .unwrap_or(0)
                .cmp(&a.created_epoch.unwrap_or(0))
                .then_with(|| b.likes.unwrap_or(0).cmp(&a.likes.unwrap_or(0)))
        });
        y_posts.truncate(count);
        if !y_posts.is_empty() {
            breaker.record_success(&yahoo_profile_bkey, step.elapsed().as_millis() as u64);
        } else if yahoo_leg.attempts.iter().any(|a| {
            matches!(
                a.error_kind.as_deref(),
                Some("bot_wall" | "rate_limited" | "forbidden" | "upstream_error" | "transport")
            )
        }) {
            breaker.record_failure(&yahoo_profile_bkey, "yahoo_realtime_profile failure", true);
        }
        (y_posts, yahoo_leg.attempts)
    };

    let local_fut = async {
        let provider = local_provider.as_deref()?;
        let query = format!("site:x.com \"status\" {handle}");
        let mut leg = run_local_site_x_query_with_client(
            &client,
            cfg.max_body_bytes,
            provider,
            &query,
            count.max(10),
        )
        .await;
        // Keep only status posts authored by this handle (or unknown handle pending hydration)
        let mut candidates: Vec<XPost> = leg
            .posts
            .into_iter()
            .filter(|p| {
                p.kind.as_deref() == Some("post")
                    && p.author_handle
                        .as_deref()
                        .is_none_or(|h| h.eq_ignore_ascii_case(&handle))
            })
            .collect();
        let (hydrated, _cache_hits) = hydrate_posts_with_client(
            cfg,
            &mut candidates,
            count.saturating_mul(2).min(24),
            Some(&client),
        )
        .await;
        candidates.retain(|p| {
            p.author_handle
                .as_deref()
                .is_none_or(|h| h.eq_ignore_ascii_case(&handle))
        });
        candidates.sort_by(|a, b| {
            b.created_epoch
                .unwrap_or(0)
                .cmp(&a.created_epoch.unwrap_or(0))
                .then_with(|| b.likes.unwrap_or(0).cmp(&a.likes.unwrap_or(0)))
        });
        candidates.truncate(count);
        leg.posts = candidates;
        Some((leg, hydrated))
    };

    // Race FxEmbed v2 profile vs Yahoo! Realtime profile (hedged so a hanging FxEmbed
    // mirror never blocks Yahoo! Realtime recovery), while fetching profile metadata
    // and local search in parallel.
    let profile_race_fut = async {
        let mut v2_fut = std::pin::pin!(v2_fut);
        let mut yahoo_fut = std::pin::pin!(yahoo_fut);
        let mut v2_done: Option<(Vec<XPost>, Vec<ChannelAttempt>)> = None;
        let mut yahoo_done: Option<(Vec<XPost>, Vec<ChannelAttempt>)> = None;

        if fx_open {
            // FxEmbed circuit is open: run it (instant <1ms skip) and Yahoo immediately.
            let (v2_res, y_res) = tokio::join!(v2_fut, yahoo_fut);
            v2_done = Some(v2_res);
            yahoo_done = Some(y_res);
        } else {
            let hedge_timer = tokio::time::sleep(Duration::from_millis(cfg.hedge_delay_ms));
            tokio::pin!(hedge_timer);
            let mut yahoo_started = false;

            tokio::select! {
                res = &mut v2_fut => {
                    if !res.0.is_empty() {
                        v2_done = Some(res);
                    } else {
                        v2_done = Some(res);
                        yahoo_done = Some(yahoo_fut.as_mut().await);
                    }
                }
                () = &mut hedge_timer => {
                    yahoo_started = true;
                }
            }

            if yahoo_started {
                tokio::select! {
                    res = &mut v2_fut => {
                        if !res.0.is_empty() {
                            v2_done = Some(res);
                        } else {
                            v2_done = Some(res);
                            yahoo_done = Some(yahoo_fut.as_mut().await);
                        }
                    }
                    res = &mut yahoo_fut => {
                        if !res.0.is_empty() {
                            yahoo_done = Some(res);
                        } else {
                            yahoo_done = Some(res);
                            v2_done = Some(v2_fut.as_mut().await);
                        }
                    }
                }
            }
        }
        (v2_done, yahoo_done)
    };

    let ((mut profile_meta, profile_attempt), (v2_done, yahoo_done), local_hit) = tokio::join!(
        fetch_fx_user_profile(&client, cfg, &handle),
        profile_race_fut,
        local_fut
    );

    if profile_meta.is_some() {
        attempts.push(profile_attempt.clone());
    }
    let mut v2_posts = Vec::new();
    if let Some((posts, v2_attempts)) = v2_done {
        attempts.extend(v2_attempts);
        v2_posts = posts;
    }

    if !v2_posts.is_empty() {
        let freshness = compute_freshness(&v2_posts);
        let mut escaped = 0usize;
        if let Some(ref mut prof) = profile_meta {
            escaped += sanitize_profile(prof, cfg.wrap_untrusted);
        }
        for p in &mut v2_posts {
            escaped += sanitize_post(p, cfg.wrap_untrusted);
        }
        let mut payload = Map::new();
        payload.insert("schema_version".to_owned(), json!(1));
        payload.insert("command".to_owned(), json!("x.profile"));
        payload.insert("handle".to_owned(), json!(handle));
        payload.insert("channel".to_owned(), json!("fxembed_v2_profile"));
        payload.insert(
            "elapsed_ms".to_owned(),
            json!(total_start.elapsed().as_millis() as u64),
        );
        payload.insert("freshness".to_owned(), json!(freshness));
        payload.insert("untrusted_wrapped".to_owned(), json!(cfg.wrap_untrusted));
        payload.insert("untrusted_markers_escaped".to_owned(), json!(escaped));
        if let Some(prof) = profile_meta {
            payload.insert("profile".to_owned(), prof.to_json());
        }
        payload.insert("post_count".to_owned(), json!(v2_posts.len()));
        payload.insert("posts".to_owned(), posts_to_json(&v2_posts));
        payload.insert("attempts".to_owned(), attempts_to_json(&attempts));
        return Ok(Value::Object(payload));
    }

    // 1b. Yahoo! Realtime Search `ID:<handle>` timeline retrieval leg
    if let Some((mut y_posts, y_attempts)) = yahoo_done {
        attempts.extend(y_attempts);
        if !y_posts.is_empty() {
            let freshness = compute_freshness(&y_posts);
            let mut escaped = 0usize;
            if let Some(ref mut prof) = profile_meta {
                escaped += sanitize_profile(prof, cfg.wrap_untrusted);
            }
            for p in &mut y_posts {
                escaped += sanitize_post(p, cfg.wrap_untrusted);
            }
            let mut payload = Map::new();
            payload.insert("schema_version".to_owned(), json!(1));
            payload.insert("command".to_owned(), json!("x.profile"));
            payload.insert("handle".to_owned(), json!(handle));
            payload.insert("channel".to_owned(), json!("yahoo_realtime_profile"));
            payload.insert(
                "elapsed_ms".to_owned(),
                json!(total_start.elapsed().as_millis() as u64),
            );
            payload.insert("freshness".to_owned(), json!(freshness));
            payload.insert("untrusted_wrapped".to_owned(), json!(cfg.wrap_untrusted));
            payload.insert("untrusted_markers_escaped".to_owned(), json!(escaped));
            if let Some(prof) = profile_meta {
                payload.insert("profile".to_owned(), prof.to_json());
            }
            payload.insert("post_count".to_owned(), json!(y_posts.len()));
            payload.insert("posts".to_owned(), posts_to_json(&y_posts));
            payload.insert("attempts".to_owned(), attempts_to_json(&attempts));
            return Ok(Value::Object(payload));
        }
    }

    // 2. Fast path: return hydrated local search results immediately without waiting on Nitter
    if let Some((leg, _hydrated_total)) = local_hit {
        attempts.extend(leg.attempts);
        let mut posts = leg.posts;
        if !posts.is_empty() {
            if profile_meta.is_none() {
                profile_meta = posts.iter().find_map(|p| {
                    p.author_profile
                        .as_ref()
                        .filter(|prof| prof.handle.eq_ignore_ascii_case(&handle))
                        .cloned()
                });
            }
            let hydrated_count = posts.iter().filter(|p| p.hydrated == Some(true)).count();
            let freshness = compute_freshness(&posts);
            let mut escaped = 0usize;
            if let Some(ref mut prof) = profile_meta {
                escaped += sanitize_profile(prof, cfg.wrap_untrusted);
            }
            for p in &mut posts {
                escaped += sanitize_post(p, cfg.wrap_untrusted);
            }
            let mut payload = Map::new();
            payload.insert("schema_version".to_owned(), json!(1));
            payload.insert("command".to_owned(), json!("x.profile"));
            payload.insert("handle".to_owned(), json!(handle));
            payload.insert("channel".to_owned(), json!("local_search_hydrated"));
            payload.insert(
                "elapsed_ms".to_owned(),
                json!(total_start.elapsed().as_millis() as u64),
            );
            payload.insert("freshness".to_owned(), json!(freshness));
            payload.insert("hydrated_count".to_owned(), json!(hydrated_count));
            payload.insert("untrusted_wrapped".to_owned(), json!(cfg.wrap_untrusted));
            payload.insert("untrusted_markers_escaped".to_owned(), json!(escaped));
            if let Some(prof) = profile_meta {
                payload.insert("profile".to_owned(), prof.to_json());
            }
            payload.insert("post_count".to_owned(), json!(posts.len()));
            payload.insert("posts".to_owned(), posts_to_json(&posts));
            payload.insert("attempts".to_owned(), attempts_to_json(&attempts));
            return Ok(Value::Object(payload));
        }
    }

    // 3. Fallback: staggered top-2 parallel Nitter /<handle> racing when FxEmbed v2
    //    and local search yielded no posts.
    let instances = select_ordered_nitter_instances_with_client(cfg, Some(&client)).await;
    if !instances.is_empty() {
        type NitterProfileRaceResult = (String, Result<(Vec<XPost>, u64), String>, ChannelAttempt);
        const MAX_NITTER_RACE: usize = 2;
        let mut pending = instances.into_iter();
        let mut join_set: JoinSet<NitterProfileRaceResult> = JoinSet::new();
        let mut failed_demotions: Vec<(String, String)> = Vec::new();

        let spawn_nitter_profile = |js: &mut JoinSet<NitterProfileRaceResult>, inst: String| {
            let c = Arc::clone(&client);
            let h = handle.clone();
            let max_bytes = cfg.max_body_bytes;
            js.spawn(async move {
                let nitter_url = format!("{}/{h}", inst.trim_end_matches('/'));
                let step = Instant::now();
                match fetch_checked(
                    &c,
                    &nitter_url,
                    "text/html,application/xhtml+xml,*/*;q=0.8",
                    max_bytes,
                )
                .await
                {
                    Ok((resp, body)) => {
                        let elapsed = step.elapsed().as_millis() as u64;
                        let mut posts = parse_nitter_timeline_html(&body, &inst);
                        posts.truncate(count);
                        let attempt = if !posts.is_empty() {
                            ChannelAttempt {
                                channel: "nitter_profile".to_owned(),
                                target: nitter_url,
                                status: Some(resp.status),
                                outcome: "ok".to_owned(),
                                error_kind: None,
                                elapsed_ms: elapsed,
                                detail: None,
                            }
                        } else {
                            ChannelAttempt {
                                channel: "nitter_profile".to_owned(),
                                target: nitter_url,
                                status: Some(resp.status),
                                outcome: "empty".to_owned(),
                                error_kind: Some(ChannelFailureKind::Empty.as_str().to_owned()),
                                elapsed_ms: elapsed,
                                detail: Some("0 timeline items parsed".to_owned()),
                            }
                        };
                        (inst, Ok((posts, elapsed)), attempt)
                    }
                    Err(fail) => {
                        let reason = format!("{}: {}", fail.kind.as_str(), fail.detail);
                        let attempt = ChannelAttempt {
                            channel: "nitter_profile".to_owned(),
                            target: nitter_url,
                            status: fail.status,
                            outcome: "failed".to_owned(),
                            error_kind: Some(fail.kind.as_str().to_owned()),
                            elapsed_ms: step.elapsed().as_millis() as u64,
                            detail: Some(fail.detail),
                        };
                        (inst, Err(reason), attempt)
                    }
                }
            });
        };

        if let Some(first) = pending.next() {
            spawn_nitter_profile(&mut join_set, first);
        }
        let hedge_ms = cfg.hedge_delay_ms;
        if hedge_ms == 0 {
            if let Some(second) = pending.next() {
                spawn_nitter_profile(&mut join_set, second);
            }
        }
        let hedge_sleep = tokio::time::sleep(Duration::from_millis(hedge_ms));
        tokio::pin!(hedge_sleep);
        let mut hedge_fired = hedge_ms == 0;

        while !join_set.is_empty() {
            let maybe_joined = if !hedge_fired && join_set.len() < MAX_NITTER_RACE {
                tokio::select! {
                    res = join_set.join_next() => res,
                    () = &mut hedge_sleep => {
                        hedge_fired = true;
                        if let Some(next_inst) = pending.next() {
                            spawn_nitter_profile(&mut join_set, next_inst);
                        }
                        continue;
                    }
                }
            } else {
                join_set.join_next().await
            };

            let Some(joined) = maybe_joined else {
                break;
            };
            let Ok((inst, outcome, attempt)) = joined else {
                continue;
            };
            attempts.push(attempt);
            match outcome {
                Ok((mut posts, elapsed)) if !posts.is_empty() => {
                    record_nitter_success(&inst, elapsed);
                    join_set.abort_all();
                    demote_nitter_instances_batch(&cfg.cache_path, &failed_demotions);
                    let freshness = compute_freshness(&posts);
                    let mut escaped = 0usize;
                    if let Some(ref mut prof) = profile_meta {
                        escaped += sanitize_profile(prof, cfg.wrap_untrusted);
                    }
                    for p in &mut posts {
                        escaped += sanitize_post(p, cfg.wrap_untrusted);
                    }
                    let mut payload = Map::new();
                    payload.insert("schema_version".to_owned(), json!(1));
                    payload.insert("command".to_owned(), json!("x.profile"));
                    payload.insert("handle".to_owned(), json!(handle));
                    payload.insert("channel".to_owned(), json!("nitter_profile"));
                    payload.insert("instance".to_owned(), json!(inst));
                    payload.insert(
                        "elapsed_ms".to_owned(),
                        json!(total_start.elapsed().as_millis() as u64),
                    );
                    payload.insert("freshness".to_owned(), json!(freshness));
                    payload.insert("untrusted_wrapped".to_owned(), json!(cfg.wrap_untrusted));
                    payload.insert("untrusted_markers_escaped".to_owned(), json!(escaped));
                    if let Some(prof) = profile_meta {
                        payload.insert("profile".to_owned(), prof.to_json());
                    }
                    payload.insert("post_count".to_owned(), json!(posts.len()));
                    payload.insert("posts".to_owned(), posts_to_json(&posts));
                    payload.insert("attempts".to_owned(), attempts_to_json(&attempts));
                    return Ok(Value::Object(payload));
                }
                Ok((_, elapsed)) => {
                    record_nitter_success(&inst, elapsed);
                }
                Err(reason) => {
                    global_mirror_breaker().record_failure(
                        &nitter_breaker_key(&inst),
                        reason.as_str(),
                        true,
                    );
                    failed_demotions.push((inst, reason));
                }
            }

            // Refill concurrency slot up to MAX_NITTER_RACE immediately on failure/empty.
            hedge_fired = true;
            while join_set.len() < MAX_NITTER_RACE {
                let Some(next_inst) = pending.next() else {
                    break;
                };
                spawn_nitter_profile(&mut join_set, next_inst);
            }
        }
        demote_nitter_instances_batch(&cfg.cache_path, &failed_demotions);
    }

    // 3. Profile-only return when metadata succeeded and --allow-empty is set
    if let Some(mut prof) = profile_meta {
        if cfg.allow_empty {
            let escaped = sanitize_profile(&mut prof, cfg.wrap_untrusted);
            return Ok(json!({
                "schema_version": 1,
                "command": "x.profile",
                "handle": handle,
                "channel": "fxembed_v1_user",
                "elapsed_ms": total_start.elapsed().as_millis() as u64,
                "freshness": Value::Null,
                "untrusted_wrapped": cfg.wrap_untrusted,
                "untrusted_markers_escaped": escaped,
                "profile": prof.to_json(),
                "post_count": 0,
                "posts": [],
                "attempts": attempts_to_json(&attempts),
            }));
        }
    } else {
        attempts.push(profile_attempt);
    }

    let kind = pick_aggregate_error_kind(&attempts);
    Err(typed_ladder_error(
        kind,
        format!("all X profile channels failed for @{handle}"),
        "Inspect `attempts` for per-channel failure details; pass --provider-url or --allow-empty",
        total_start.elapsed().as_millis() as u64,
        &attempts,
    ))
}
