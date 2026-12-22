//! `search`: Nitter against a local site search, then FxEmbed.

use super::*;

// ---------------------------------------------------------------------------
// Capability 4: `search` (Nitter rotation || local site:x.com -> FxEmbed v2)
// ---------------------------------------------------------------------------

pub(in crate::x) struct SearchLegOutcome {
    pub(in crate::x) posts: Vec<XPost>,
    pub(in crate::x) succeeded: bool,
    pub(in crate::x) instance: Option<String>,
    pub(in crate::x) query_decomposed: bool,
    pub(in crate::x) sub_queries_used: Vec<String>,
    pub(in crate::x) attempts: Vec<ChannelAttempt>,
}

pub(in crate::x) async fn query_nitter_once(
    client: &HttpClient,
    instance: &str,
    query: &str,
    max_body_bytes: usize,
) -> (Result<Vec<XPost>, ChannelFailure>, ChannelAttempt) {
    let mut url = match Url::parse(&format!("{}/search", instance.trim_end_matches('/'))) {
        Ok(u) => u,
        Err(e) => {
            let fail = ChannelFailure::new(
                ChannelFailureKind::Transport,
                None,
                format!("invalid nitter URL '{instance}': {e}"),
            );
            let attempt = ChannelAttempt {
                channel: "nitter_search".to_owned(),
                target: instance.to_owned(),
                status: None,
                outcome: "failed".to_owned(),
                error_kind: Some(fail.kind.as_str().to_owned()),
                elapsed_ms: 0,
                detail: Some(fail.detail.clone()),
            };
            return (Err(fail), attempt);
        }
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("f", "tweets");
        pairs.append_pair("q", query);
    }
    let full_url = url.to_string();
    let step = Instant::now();

    match fetch_checked(
        client,
        &full_url,
        "text/html,application/xhtml+xml,*/*;q=0.8",
        max_body_bytes,
    )
    .await
    {
        Ok((resp, body)) => {
            let posts = parse_nitter_timeline_html(&body, instance);
            let outcome = if posts.is_empty() { "empty" } else { "ok" };
            let attempt = ChannelAttempt {
                channel: "nitter_search".to_owned(),
                target: full_url,
                status: Some(resp.status),
                outcome: outcome.to_owned(),
                error_kind: if posts.is_empty() {
                    Some(ChannelFailureKind::Empty.as_str().to_owned())
                } else {
                    None
                },
                elapsed_ms: step.elapsed().as_millis() as u64,
                detail: if posts.is_empty() {
                    Some("0 matching tweets".to_owned())
                } else {
                    None
                },
            };
            (Ok(posts), attempt)
        }
        Err(fail) => {
            let attempt = ChannelAttempt {
                channel: "nitter_search".to_owned(),
                target: full_url,
                status: fail.status,
                outcome: "failed".to_owned(),
                error_kind: Some(fail.kind.as_str().to_owned()),
                elapsed_ms: step.elapsed().as_millis() as u64,
                detail: Some(fail.detail.clone()),
            };
            (Err(fail), attempt)
        }
    }
}

pub(in crate::x) async fn run_nitter_search_leg_with_client(
    client: &Arc<HttpClient>,
    cfg: &XConfig,
    plan: &QueryPlan,
    allow_decompose: bool,
) -> SearchLegOutcome {
    const MAX_NITTER_RACE: usize = 2;
    let mut attempts = Vec::new();
    let instances = select_ordered_nitter_instances_with_client(cfg, Some(client)).await;
    let mut working_instance: Option<String> = None;
    let mut posts = Vec::new();
    let mut any_valid_response = false;

    if !instances.is_empty() {
        type NitterSearchRaceResult = (String, Result<Vec<XPost>, ChannelFailure>, ChannelAttempt);
        let mut pending = instances.into_iter();
        let mut join_set: JoinSet<NitterSearchRaceResult> = JoinSet::new();
        let mut failed_demotions: Vec<(String, String)> = Vec::new();

        let spawn_nitter_search = |js: &mut JoinSet<NitterSearchRaceResult>, inst: String| {
            let c = Arc::clone(client);
            let q = plan.raw.clone();
            let max_bytes = cfg.max_body_bytes;
            js.spawn(async move {
                let (res, attempt) = query_nitter_once(&c, &inst, &q, max_bytes).await;
                (inst, res, attempt)
            });
        };

        if let Some(first) = pending.next() {
            spawn_nitter_search(&mut join_set, first);
        }
        let hedge_ms = cfg.hedge_delay_ms;
        if hedge_ms == 0 {
            if let Some(second) = pending.next() {
                spawn_nitter_search(&mut join_set, second);
            }
        }
        let hedge_sleep = tokio::time::sleep(Duration::from_millis(hedge_ms));
        tokio::pin!(hedge_sleep);
        let mut hedge_fired = hedge_ms == 0;
        let mut stop_spawning = false;

        while !join_set.is_empty() {
            let maybe_joined = if !hedge_fired && !stop_spawning && join_set.len() < MAX_NITTER_RACE
            {
                tokio::select! {
                    res = join_set.join_next() => res,
                    () = &mut hedge_sleep => {
                        hedge_fired = true;
                        if let Some(next_inst) = pending.next() {
                            spawn_nitter_search(&mut join_set, next_inst);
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
            let Ok((inst, res, attempt)) = joined else {
                continue;
            };
            let elapsed_ms = attempt.elapsed_ms;
            attempts.push(attempt);
            match res {
                Ok(found) => {
                    record_nitter_success(&inst, elapsed_ms);
                    any_valid_response = true;
                    working_instance = Some(inst);
                    if !found.is_empty() {
                        posts = found;
                        join_set.abort_all();
                        break;
                    }
                    // Valid 0-result response from a healthy instance: stop rotating new
                    // instances for the full query and proceed to optional query decomposition.
                    stop_spawning = true;
                }
                Err(fail) => {
                    let reason = format!("{}: {}", fail.kind.as_str(), fail.detail);
                    global_mirror_breaker().record_failure(
                        &nitter_breaker_key(&inst),
                        reason.as_str(),
                        true,
                    );
                    failed_demotions.push((inst, reason));
                }
            }

            if !stop_spawning {
                hedge_fired = true;
                while join_set.len() < MAX_NITTER_RACE {
                    let Some(next_inst) = pending.next() else {
                        break;
                    };
                    spawn_nitter_search(&mut join_set, next_inst);
                }
            }
        }
        demote_nitter_instances_batch(&cfg.cache_path, &failed_demotions);
    }

    // Query decomposition: if the full query yielded 0 results on a working Nitter
    // instance AND the query has multiple terms or operators, decompose into
    // distinctive sub-queries in parallel and merge results in deterministic order.
    let mut query_decomposed = false;
    let mut sub_queries_used = Vec::new();
    if posts.is_empty()
        && allow_decompose
        && (plan.required_terms.len() > 1 || plan.has_operators)
        && !plan.sub_queries.is_empty()
    {
        if let Some(inst) = working_instance.clone() {
            type NitterSubqueryResult = (
                usize,
                String,
                Result<Vec<XPost>, ChannelFailure>,
                ChannelAttempt,
            );
            let mut sub_set: JoinSet<NitterSubqueryResult> = JoinSet::new();
            for (idx, sub) in plan.sub_queries.iter().enumerate() {
                let c = Arc::clone(client);
                let inst_c = inst.clone();
                let sub_c = sub.clone();
                let max_bytes = cfg.max_body_bytes;
                sub_set.spawn(async move {
                    let (res, attempt) = query_nitter_once(&c, &inst_c, &sub_c, max_bytes).await;
                    (idx, sub_c, res, attempt)
                });
            }
            let mut indexed = Vec::with_capacity(plan.sub_queries.len());
            while let Some(joined) = sub_set.join_next().await {
                if let Ok(item) = joined {
                    indexed.push(item);
                }
            }
            indexed.sort_by_key(|(idx, _, _, _)| *idx);

            let mut seen = HashSet::new();
            for (_, sub, res, attempt) in indexed {
                attempts.push(attempt);
                if let Ok(found) = res {
                    query_decomposed = true;
                    sub_queries_used.push(sub);
                    for p in found {
                        if seen.insert(p.id.clone()) {
                            posts.push(p);
                        }
                    }
                }
            }
        }
    }

    SearchLegOutcome {
        posts,
        succeeded: any_valid_response,
        instance: working_instance,
        query_decomposed,
        sub_queries_used,
        attempts,
    }
}

#[cfg(test)]
pub(in crate::x) async fn run_nitter_search_leg(
    cfg: &XConfig,
    plan: &QueryPlan,
    allow_decompose: bool,
) -> SearchLegOutcome {
    let client = match build_http_client(cfg.timeout, cfg.direct, cfg.max_body_bytes) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            return SearchLegOutcome {
                posts: Vec::new(),
                succeeded: false,
                instance: None,
                query_decomposed: false,
                sub_queries_used: Vec::new(),
                attempts: vec![ChannelAttempt {
                    channel: "nitter_search".to_owned(),
                    target: "nitter".to_owned(),
                    status: None,
                    outcome: "failed".to_owned(),
                    error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                    elapsed_ms: 0,
                    detail: Some(e),
                }],
            };
        }
    };
    run_nitter_search_leg_with_client(&client, cfg, plan, allow_decompose).await
}

/// Normalize whitespace in a query string in a single allocation without
/// collecting intermediate token vectors.
fn normalize_ws_single_pass(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut first = true;
    for part in s.split_whitespace() {
        if !first {
            out.push(' ');
        }
        out.push_str(part);
        first = false;
    }
    out
}

/// Build orthogonal `site:x.com` / `site:twitter.com` query legs for high-volume
/// local search fan-out (`--broad` or `limit > 10`). Deduplicated and order-stable.
pub fn build_broad_local_queries(
    trimmed_query: &str,
    posts_only: bool,
    from_handle: Option<&str>,
    exclude: &[String],
) -> Vec<String> {
    let base_trimmed = trimmed_query.trim();
    let extra_cap: usize = exclude.iter().map(|t| t.len() + 2).sum();
    let mut base = String::with_capacity(base_trimmed.len() + extra_cap);
    base.push_str(base_trimmed);
    for term in exclude {
        let t = term.trim();
        if !t.is_empty() && !t.starts_with('-') {
            base.push_str(" -");
            base.push_str(t);
        }
    }
    let has_site =
        contains_ascii_ci(&base, "site:x.com") || contains_ascii_ci(&base, "site:twitter.com");
    let clean_from = from_handle
        .map(|h| h.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|h| !h.is_empty());

    let mut raw_legs: Vec<String> = Vec::with_capacity(5);
    if let Some(ref handle) = clean_from {
        raw_legs.push(format!("site:x.com/{handle}/status {base}"));
        raw_legs.push(format!("site:x.com \"status\" \"{handle}\" {base}"));
        raw_legs.push(format!("site:twitter.com/{handle}/status {base}"));
        raw_legs.push(format!("site:x.com/{handle}/status {base} 2026"));
        raw_legs.push(format!("site:x.com/{handle}/status {base} 2025"));
    } else if has_site {
        raw_legs.push(base.clone());
        raw_legs.push(format!("{base} 2026"));
        raw_legs.push(format!("{base} 2025"));
    } else if posts_only {
        raw_legs.push(format!("site:x.com \"status\" {base}"));
        raw_legs.push(format!("site:x.com/i/status {base}"));
        raw_legs.push(format!("site:twitter.com \"status\" {base}"));
        raw_legs.push(format!("site:x.com \"status\" {base} 2026"));
        raw_legs.push(format!("site:x.com \"status\" {base} 2025"));
    } else {
        raw_legs.push(format!("site:x.com {base}"));
        raw_legs.push(format!("site:x.com \"status\" {base}"));
        raw_legs.push(format!("site:x.com/i/status {base}"));
        raw_legs.push(format!("site:twitter.com \"status\" {base}"));
        raw_legs.push(format!("site:x.com \"status\" {base} 2026"));
    }

    let mut out: Vec<String> = Vec::with_capacity(raw_legs.len());
    for q in raw_legs {
        let norm = normalize_ws_single_pass(&q);
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&norm))
        {
            out.push(norm);
        }
    }
    out
}

pub(super) async fn run_local_site_x_query_with_client(
    client: &HttpClient,
    max_body_bytes: usize,
    provider_url: &str,
    query: &str,
    limit: usize,
) -> SearchLegOutcome {
    let mut attempts = Vec::new();
    let mut url = match Url::parse(provider_url) {
        Ok(u) => u,
        Err(e) => {
            attempts.push(ChannelAttempt {
                channel: "local_search_site_x".to_owned(),
                target: provider_url.to_owned(),
                status: None,
                outcome: "failed".to_owned(),
                error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                elapsed_ms: 0,
                detail: Some(format!("invalid provider_url: {e}")),
            });
            return SearchLegOutcome {
                posts: Vec::new(),
                succeeded: false,
                instance: Some(provider_url.to_owned()),
                query_decomposed: false,
                sub_queries_used: Vec::new(),
                attempts,
            };
        }
    };

    let lower_q = query.to_ascii_lowercase();
    let site_query = if lower_q.contains("site:x.com") || lower_q.contains("site:twitter.com") {
        query.to_owned()
    } else {
        format!("site:x.com {query}")
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("q", &site_query);
        pairs.append_pair("format", "json");
    }
    let full_url = url.to_string();
    let step = Instant::now();

    match fetch_checked(client, &full_url, "application/json", max_body_bytes).await {
        Ok((resp, body)) => match serde_json::from_str::<Value>(&body) {
            Ok(json_val) => {
                let mut posts = Vec::new();
                let mut seen_ids: HashSet<String> = HashSet::new();
                if let Some(arr) = json_val.get("results").and_then(Value::as_array) {
                    for item in arr.iter().take(limit.saturating_mul(2)) {
                        let Some(raw_url) = item.get("url").and_then(Value::as_str) else {
                            continue;
                        };
                        let lower_u = raw_url.to_ascii_lowercase();
                        let is_x_url =
                            lower_u.contains("x.com/") || lower_u.contains("twitter.com/");
                        let title = item
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        let snippet = item
                            .get("content")
                            .or_else(|| item.get("snippet"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        let text = match (title.is_empty(), snippet.is_empty()) {
                            (false, false) => format!("{title} — {snippet}"),
                            (false, true) => title.to_owned(),
                            (true, false) => snippet.to_owned(),
                            (true, true) => String::new(),
                        };

                        let (created_epoch, created_at) = item
                            .get("publishedDate")
                            .or_else(|| item.get("published_date"))
                            .and_then(Value::as_str)
                            .map(|raw_ts| match parse_timestamp(raw_ts) {
                                Some((ep, iso)) => (Some(ep), Some(iso)),
                                None => (None, Some(raw_ts.to_owned())),
                            })
                            .unwrap_or((None, None));

                        if is_x_url {
                            let (id, author_handle, kind) = match parse_status_target(raw_url) {
                                Ok(st) => (st.id, st.handle, "post".to_owned()),
                                Err(_) => {
                                    let h = parse_handle(raw_url).ok();
                                    (raw_url.to_owned(), h, "profile".to_owned())
                                }
                            };

                            if seen_ids.insert(id.clone()) {
                                posts.push(XPost {
                                    id,
                                    url: raw_url.to_owned(),
                                    author_handle,
                                    author_name: None,
                                    text: text.clone(),
                                    created_at: created_at.clone(),
                                    created_epoch,
                                    source_channel: Some("local_search_site_x".to_owned()),
                                    kind: Some(kind),
                                    ..Default::default()
                                });
                            }
                        }

                        // Also extract embedded https://x.com/<user>/status/<id> links from snippets
                        if is_x_url || text.contains("/status/") {
                            for (emb_id, emb_handle, emb_url) in extract_embedded_status_urls(&text)
                            {
                                if seen_ids.insert(emb_id.clone()) {
                                    posts.push(XPost {
                                        id: emb_id,
                                        url: emb_url,
                                        author_handle: emb_handle,
                                        author_name: None,
                                        text: text.clone(),
                                        created_at: created_at.clone(),
                                        created_epoch,
                                        source_channel: Some("local_search_site_x".to_owned()),
                                        kind: Some("post".to_owned()),
                                        ..Default::default()
                                    });
                                }
                            }
                        }
                    }
                }
                attempts.push(ChannelAttempt {
                    channel: "local_search_site_x".to_owned(),
                    target: full_url,
                    status: Some(resp.status),
                    outcome: if posts.is_empty() { "empty" } else { "ok" }.to_owned(),
                    error_kind: if posts.is_empty() {
                        Some(ChannelFailureKind::Empty.as_str().to_owned())
                    } else {
                        None
                    },
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: None,
                });
                SearchLegOutcome {
                    posts,
                    succeeded: true,
                    instance: Some(provider_url.to_owned()),
                    query_decomposed: false,
                    sub_queries_used: Vec::new(),
                    attempts,
                }
            }
            Err(e) => {
                attempts.push(ChannelAttempt {
                    channel: "local_search_site_x".to_owned(),
                    target: full_url,
                    status: Some(resp.status),
                    outcome: "failed".to_owned(),
                    error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: Some(format!("invalid JSON: {e}")),
                });
                SearchLegOutcome {
                    posts: Vec::new(),
                    succeeded: false,
                    instance: Some(provider_url.to_owned()),
                    query_decomposed: false,
                    sub_queries_used: Vec::new(),
                    attempts,
                }
            }
        },
        Err(fail) => {
            attempts.push(ChannelAttempt {
                channel: "local_search_site_x".to_owned(),
                target: full_url,
                status: fail.status,
                outcome: "failed".to_owned(),
                error_kind: Some(fail.kind.as_str().to_owned()),
                elapsed_ms: step.elapsed().as_millis() as u64,
                detail: Some(fail.detail),
            });
            SearchLegOutcome {
                posts: Vec::new(),
                succeeded: false,
                instance: Some(provider_url.to_owned()),
                query_decomposed: false,
                sub_queries_used: Vec::new(),
                attempts,
            }
        }
    }
}

#[allow(dead_code)]
pub(in crate::x) async fn run_local_site_x_leg(
    cfg: &XConfig,
    provider_url: &str,
    query: &str,
    limit: usize,
) -> SearchLegOutcome {
    let client = match build_http_client(cfg.timeout, cfg.direct, cfg.max_body_bytes) {
        Ok(c) => c,
        Err(e) => {
            return SearchLegOutcome {
                posts: Vec::new(),
                succeeded: false,
                instance: Some(provider_url.to_owned()),
                query_decomposed: false,
                sub_queries_used: Vec::new(),
                attempts: vec![ChannelAttempt {
                    channel: "local_search_site_x".to_owned(),
                    target: provider_url.to_owned(),
                    status: None,
                    outcome: "failed".to_owned(),
                    error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                    elapsed_ms: 0,
                    detail: Some(e),
                }],
            };
        }
    };
    run_local_site_x_query_with_client(&client, cfg.max_body_bytes, provider_url, query, limit)
        .await
}

pub(in crate::x) async fn run_local_site_x_fanout_with_client(
    client: &Arc<HttpClient>,
    cfg: &XConfig,
    provider_url: &str,
    queries: Vec<String>,
    limit: usize,
) -> SearchLegOutcome {
    if queries.len() <= 1 {
        let q = queries.first().map(String::as_str).unwrap_or("");
        return run_local_site_x_query_with_client(
            client,
            cfg.max_body_bytes,
            provider_url,
            q,
            limit,
        )
        .await;
    }

    let mut join_set: JoinSet<(usize, SearchLegOutcome)> = JoinSet::new();
    let sub_queries_used = queries.clone();
    for (idx, q) in queries.into_iter().enumerate() {
        let client_clone = Arc::clone(client);
        let prov = provider_url.to_owned();
        let max_bytes = cfg.max_body_bytes;
        join_set.spawn(async move {
            let outcome =
                run_local_site_x_query_with_client(&client_clone, max_bytes, &prov, &q, limit)
                    .await;
            (idx, outcome)
        });
    }

    let mut indexed: Vec<(usize, SearchLegOutcome)> = Vec::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(item) = res {
            indexed.push(item);
        }
    }
    indexed.sort_by_key(|(i, _)| *i);

    let mut merged_posts = Vec::new();
    let mut seen_keys = TweetDedupSet::with_capacity(64);
    let mut attempts = Vec::new();
    let mut any_ok = false;

    for (_, leg) in indexed {
        if leg.succeeded {
            any_ok = true;
        }
        attempts.extend(leg.attempts);
        for p in leg.posts {
            if seen_keys.insert_post(&p) {
                merged_posts.push(p);
            }
        }
    }

    SearchLegOutcome {
        posts: merged_posts,
        succeeded: any_ok,
        instance: Some(provider_url.to_owned()),
        query_decomposed: true,
        sub_queries_used,
        attempts,
    }
}

pub(in crate::x) async fn run_fxembed_search_fallback_with_client(
    client: &HttpClient,
    cfg: &XConfig,
    query: &str,
    limit: usize,
) -> (Result<Vec<XPost>, ChannelFailure>, ChannelAttempt) {
    let mut url = match Url::parse(&format!("{}/2/search", cfg.fx_base_url)) {
        Ok(u) => u,
        Err(e) => {
            let fail = ChannelFailure::new(ChannelFailureKind::Transport, None, format!("{e}"));
            let attempt = ChannelAttempt {
                channel: "fxembed_v2_search".to_owned(),
                target: format!("{}/2/search", cfg.fx_base_url),
                status: None,
                outcome: "failed".to_owned(),
                error_kind: Some(fail.kind.as_str().to_owned()),
                elapsed_ms: 0,
                detail: Some(fail.detail.clone()),
            };
            return (Err(fail), attempt);
        }
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("q", query);
        pairs.append_pair("count", &limit.to_string());
    }
    let full_url = url.to_string();
    let step = Instant::now();

    match fetch_checked(client, &full_url, "application/json", cfg.max_body_bytes).await {
        Ok((resp, body)) => match serde_json::from_str::<Value>(&body) {
            Ok(json_val) => {
                let arr = json_val
                    .get("results")
                    .or_else(|| json_val.get("tweets"))
                    .or_else(|| json_val.get("statuses"))
                    .or_else(|| json_val.get("data").and_then(|d| d.get("results")))
                    .and_then(Value::as_array);
                let posts: Vec<XPost> = arr
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|v| parse_fx_tweet(v, "fxembed_v2_search"))
                            .take(limit)
                            .collect()
                    })
                    .unwrap_or_default();
                let attempt = ChannelAttempt {
                    channel: "fxembed_v2_search".to_owned(),
                    target: full_url,
                    status: Some(resp.status),
                    outcome: if posts.is_empty() { "empty" } else { "ok" }.to_owned(),
                    error_kind: if posts.is_empty() {
                        Some(ChannelFailureKind::Empty.as_str().to_owned())
                    } else {
                        None
                    },
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: None,
                };
                (Ok(posts), attempt)
            }
            Err(e) => {
                let fail = ChannelFailure::new(
                    ChannelFailureKind::Transport,
                    Some(resp.status),
                    format!("invalid JSON: {e}"),
                );
                let attempt = ChannelAttempt {
                    channel: "fxembed_v2_search".to_owned(),
                    target: full_url,
                    status: Some(resp.status),
                    outcome: "failed".to_owned(),
                    error_kind: Some(fail.kind.as_str().to_owned()),
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: Some(fail.detail.clone()),
                };
                (Err(fail), attempt)
            }
        },
        Err(fail) => {
            let attempt = ChannelAttempt {
                channel: "fxembed_v2_search".to_owned(),
                target: full_url,
                status: fail.status,
                outcome: "failed".to_owned(),
                error_kind: Some(fail.kind.as_str().to_owned()),
                elapsed_ms: step.elapsed().as_millis() as u64,
                detail: Some(fail.detail.clone()),
            };
            (Err(fail), attempt)
        }
    }
}

pub(in crate::x) async fn run_search(
    cfg: &XConfig,
    query: &str,
    opts: &XSearchOptions<'_>,
) -> Result<Value, String> {
    let total_start = Instant::now();
    let trimmed_query = query.trim();
    if trimmed_query.is_empty() {
        return Err(typed_error(
            "invalid_arguments",
            "search query cannot be empty",
            "Pass a keyword or phrase to search on X",
        ));
    }
    let since_epoch = match opts.since {
        Some(raw) => {
            let Some((ep, _)) = parse_timestamp(raw) else {
                return Err(typed_error(
                    "invalid_arguments",
                    format!("invalid --since date '{raw}'"),
                    "Use ISO date format YYYY-MM-DD (e.g. --since 2026-12-01)",
                ));
            };
            Some(ep)
        }
        None => None,
    };
    let until_epoch = match opts.until {
        Some(raw) => {
            let Some((ep, _)) = parse_timestamp(raw) else {
                return Err(typed_error(
                    "invalid_arguments",
                    format!("invalid --until date '{raw}'"),
                    "Use ISO date format YYYY-MM-DD (e.g. --until 2026-12-31)",
                ));
            };
            // If date-only YYYY-MM-DD, include the entire day (+86399s)
            let inclusive_ep = if raw.trim().len() == 10 {
                ep.saturating_add(86_399)
            } else {
                ep
            };
            Some(inclusive_ep)
        }
        None => None,
    };
    let from_filter = opts
        .from
        .map(|h| h.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|h| !h.is_empty());
    let lang_filter = opts
        .lang
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty());
    let exclude_terms: Vec<String> = opts
        .exclude
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let limit = opts.limit.max(1);
    let plan = build_query_plan(trimmed_query);

    let local_provider = if opts.no_local_search {
        None
    } else {
        opts.provider_url
            .map(str::to_owned)
            .or_else(|| env_non_empty("RUSTXNG_ENDPOINT"))
            .or_else(|| env_non_empty("RUSTSCRAPLING_SEARCH_PROVIDER_URL"))
    };

    let use_yahoo_primary = is_japanese_search(trimmed_query, lang_filter.as_deref());
    let media_image = opts.media.is_some_and(|m| {
        let low = m.trim().to_ascii_lowercase();
        matches!(low.as_str(), "image" | "images" | "photo" | "photos")
    }) || trimmed_query.to_ascii_lowercase().contains("filter:images");

    let mut attempts: Vec<ChannelAttempt> = Vec::new();
    let mut merged: Vec<XPost> = Vec::with_capacity(limit.min(200));
    let mut seen_keys = TweetDedupSet::with_capacity(limit.min(200));
    let mut used_yahoo = false;
    let mut yahoo_succeeded = false;
    let shared_client = Arc::new(build_http_client(
        cfg.timeout,
        cfg.direct,
        cfg.max_body_bytes,
    )?);

    // For Japanese queries (`--lang ja` or Japanese script in query), run Yahoo!
    // Realtime Search as the primary discovery leg; fall back to existing legs on
    // failure or empty results while recording every leg in `attempts`.
    if use_yahoo_primary {
        let yahoo_query = if let Some(ref handle) = from_filter {
            format!("ID:{handle} {trimmed_query}")
        } else {
            trimmed_query.to_owned()
        };
        let yahoo_leg = run_yahoo_realtime_timeline_leg(
            cfg,
            &yahoo_query,
            limit,
            media_image,
            "yahoo_realtime",
            Some(&shared_client),
        )
        .await;
        attempts.extend(yahoo_leg.attempts);
        yahoo_succeeded = yahoo_leg.succeeded;
        if !yahoo_leg.posts.is_empty() {
            used_yahoo = true;
            for p in yahoo_leg.posts {
                if seen_keys.insert_post(&p) {
                    merged.push(p);
                }
            }
        }
    }

    // Auto-enable broad multi-query fan-out when --broad is set or limit > 10 with local RustXNG.
    let use_broad = !used_yahoo && local_provider.is_some() && (opts.broad || limit > 10);

    // Execute Nitter rotation || local site:x.com search when Yahoo was not used or returned 0 posts.
    let (nitter_leg, local_leg) = if used_yahoo {
        (
            SearchLegOutcome {
                posts: Vec::new(),
                succeeded: false,
                instance: None,
                query_decomposed: false,
                sub_queries_used: Vec::new(),
                attempts: Vec::new(),
            },
            None,
        )
    } else {
        let local_single_query = if let Some(ref handle) = from_filter {
            format!("site:x.com/{handle}/status {trimmed_query}")
        } else if opts.posts_only && !contains_ascii_ci(trimmed_query, "site:x.com") {
            format!("site:x.com \"status\" {trimmed_query}")
        } else {
            trimmed_query.to_owned()
        };
        let broad_queries = if use_broad {
            build_broad_local_queries(trimmed_query, opts.posts_only, opts.from, opts.exclude)
        } else {
            Vec::new()
        };

        match &local_provider {
            Some(provider) if !cfg.nitter_explicit => {
                // Fast-skip dead/bot-walled public Nitter mirrors when local RustXNG is configured
                // and the user did not explicitly specify `--nitter-instances`.
                let l = if use_broad {
                    run_local_site_x_fanout_with_client(
                        &shared_client,
                        cfg,
                        provider,
                        broad_queries,
                        limit,
                    )
                    .await
                } else {
                    run_local_site_x_query_with_client(
                        &shared_client,
                        cfg.max_body_bytes,
                        provider,
                        &local_single_query,
                        limit,
                    )
                    .await
                };
                let n = if l.posts.is_empty() {
                    run_nitter_search_leg_with_client(
                        &shared_client,
                        cfg,
                        &plan,
                        !opts.no_decompose,
                    )
                    .await
                } else {
                    SearchLegOutcome {
                        posts: Vec::new(),
                        succeeded: false,
                        instance: None,
                        query_decomposed: false,
                        sub_queries_used: Vec::new(),
                        attempts: Vec::new(),
                    }
                };
                (n, Some(l))
            }
            Some(provider) => {
                let nitter_fut = run_nitter_search_leg_with_client(
                    &shared_client,
                    cfg,
                    &plan,
                    !opts.no_decompose,
                );
                let local_fut = async {
                    if use_broad {
                        run_local_site_x_fanout_with_client(
                            &shared_client,
                            cfg,
                            provider,
                            broad_queries,
                            limit,
                        )
                        .await
                    } else {
                        run_local_site_x_query_with_client(
                            &shared_client,
                            cfg.max_body_bytes,
                            provider,
                            &local_single_query,
                            limit,
                        )
                        .await
                    }
                };
                tokio::pin!(nitter_fut);
                tokio::pin!(local_fut);
                tokio::select! {
                    l = &mut local_fut => {
                        // When local search already returned hits, allow Nitter only a brief grace
                        // window so slow/rate-limited mirrors never stall `x search` for 5-10s.
                        let n = if !l.posts.is_empty() {
                            match tokio::time::timeout(Duration::from_millis(500), &mut nitter_fut).await {
                                Ok(n_res) => n_res,
                                Err(_) => SearchLegOutcome {
                                    posts: Vec::new(),
                                    succeeded: false,
                                    instance: None,
                                    query_decomposed: false,
                                    sub_queries_used: Vec::new(),
                                    attempts: Vec::new(),
                                },
                            }
                        } else {
                            nitter_fut.await
                        };
                        (n, Some(l))
                    }
                    n = &mut nitter_fut => {
                        let l = local_fut.await;
                        (n, Some(l))
                    }
                }
            }
            None => (
                run_nitter_search_leg_with_client(&shared_client, cfg, &plan, !opts.no_decompose)
                    .await,
                None,
            ),
        }
    };

    attempts.extend(nitter_leg.attempts);
    let mut used_nitter = !nitter_leg.posts.is_empty();
    let mut used_local = false;

    for p in nitter_leg.posts {
        if seen_keys.insert_post(&p) {
            merged.push(p);
        }
    }

    let local_succeeded = if let Some(l) = local_leg {
        attempts.extend(l.attempts);
        if !l.posts.is_empty() {
            used_local = true;
            for p in l.posts {
                if seen_keys.insert_post(&p) {
                    merged.push(p);
                }
            }
        }
        l.succeeded
    } else {
        false
    };

    let mut channel_name = if used_yahoo {
        "yahoo_realtime".to_owned()
    } else {
        match (used_nitter, used_local) {
            (true, true) => "nitter+local_search".to_owned(),
            (true, false) => "nitter_search".to_owned(),
            (false, true) => "local_search_site_x".to_owned(),
            (false, false) => String::new(),
        }
    };

    let mut any_leg_succeeded = yahoo_succeeded || nitter_leg.succeeded || local_succeeded;

    // Fallback to FxEmbed v2 search when neither parallel leg returned posts
    if merged.is_empty() {
        let (fx_res, fx_attempt) =
            run_fxembed_search_fallback_with_client(&shared_client, cfg, trimmed_query, limit)
                .await;
        attempts.push(fx_attempt);
        if let Ok(fx_posts) = fx_res {
            any_leg_succeeded = true;
            if !fx_posts.is_empty() {
                channel_name = "fxembed_v2_search".to_owned();
                used_nitter = false;
                for p in fx_posts {
                    if seen_keys.insert_post(&p) {
                        merged.push(p);
                    }
                }
            }
        }
    }

    if !any_leg_succeeded {
        let kind = pick_aggregate_error_kind(&attempts);
        return Err(typed_ladder_error(
            kind,
            format!("all X search channels failed for query '{trimmed_query}'"),
            "Inspect `attempts` for per-instance bot_wall/rate_limited/transport reasons; configure --nitter-instances or RUSTXNG_ENDPOINT",
            total_start.elapsed().as_millis() as u64,
            &attempts,
        ));
    }

    // Apply --posts-only before hydration so we don't spend hydration slots on bare profile links
    if opts.posts_only {
        merged.retain(|p| p.kind.as_deref() == Some("post"));
    }

    // Parallel status hydration (default on unless --no-hydrate)
    let mut cache_hits = 0usize;
    if !opts.no_hydrate && !merged.is_empty() {
        let needs_extra = opts.min_likes.is_some()
            || since_epoch.is_some()
            || until_epoch.is_some()
            || from_filter.is_some()
            || lang_filter.is_some()
            || !exclude_terms.is_empty()
            || matches!(opts.sort, XSearchSort::Likes | XSearchSort::Views);
        let hydrate_cap = if needs_extra {
            limit.saturating_mul(2).min(50)
        } else {
            limit.min(50)
        };
        let (_hydrated_total, hits) =
            hydrate_posts_with_client(cfg, &mut merged, hydrate_cap, Some(&shared_client)).await;
        cache_hits = hits;
    }

    // Apply post-hydration filters (--min-likes, --since, --until, --from, --lang, --exclude)
    if let Some(min_l) = opts.min_likes {
        merged.retain(|p| p.likes.is_some_and(|l| l >= min_l));
    }
    if let Some(since_ep) = since_epoch {
        merged.retain(|p| p.created_epoch.is_some_and(|ep| ep >= since_ep));
    }
    if let Some(until_ep) = until_epoch {
        merged.retain(|p| p.created_epoch.is_some_and(|ep| ep <= until_ep));
    }
    if let Some(ref handle) = from_filter {
        merged.retain(|p| {
            p.author_handle
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(handle))
        });
    }
    if let Some(ref lang_code) = lang_filter {
        merged.retain(|p| {
            p.lang
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case(lang_code))
        });
    }
    if !exclude_terms.is_empty() {
        if exclude_terms.iter().all(|ex| ex.is_ascii()) {
            merged.retain(|p| {
                let handle = p.author_handle.as_deref().unwrap_or("");
                !exclude_terms
                    .iter()
                    .any(|ex| contains_ascii_ci(&p.text, ex) || contains_ascii_ci(handle, ex))
            });
        } else {
            merged.retain(|p| {
                let hay = format!(
                    "{} {}",
                    p.text.to_lowercase(),
                    p.author_handle.as_deref().unwrap_or("").to_lowercase()
                );
                !exclude_terms.iter().any(|ex| hay.contains(ex.as_str()))
            });
        }
    }

    if merged.is_empty() && !cfg.allow_empty {
        return Err(typed_ladder_error(
            SourceErrorKind::Empty.as_str(),
            format!("X search returned 0 results for query '{trimmed_query}'"),
            "Broaden your query or filters, configure --nitter-instances / RUSTXNG_ENDPOINT, or pass --allow-empty",
            total_start.elapsed().as_millis() as u64,
            &attempts,
        ));
    }

    if channel_name.is_empty() {
        channel_name = if yahoo_succeeded {
            "yahoo_realtime".to_owned()
        } else if nitter_leg.succeeded {
            "nitter_search".to_owned()
        } else if local_succeeded {
            "local_search_site_x".to_owned()
        } else {
            "fxembed_v2_search".to_owned()
        };
    }

    let all_terms_matched = rank_search_posts(&mut merged, &plan.required_terms);
    match opts.sort {
        XSearchSort::Relevance => {}
        XSearchSort::Recent => {
            merged.sort_by(|a, b| {
                b.created_epoch
                    .unwrap_or(0)
                    .cmp(&a.created_epoch.unwrap_or(0))
                    .then_with(|| b.likes.unwrap_or(0).cmp(&a.likes.unwrap_or(0)))
            });
        }
        XSearchSort::Likes => {
            merged.sort_by(|a, b| {
                b.likes
                    .unwrap_or(0)
                    .cmp(&a.likes.unwrap_or(0))
                    .then_with(|| b.views.unwrap_or(0).cmp(&a.views.unwrap_or(0)))
                    .then_with(|| {
                        b.created_epoch
                            .unwrap_or(0)
                            .cmp(&a.created_epoch.unwrap_or(0))
                    })
            });
        }
        XSearchSort::Views => {
            merged.sort_by(|a, b| {
                b.views
                    .unwrap_or(0)
                    .cmp(&a.views.unwrap_or(0))
                    .then_with(|| b.likes.unwrap_or(0).cmp(&a.likes.unwrap_or(0)))
                    .then_with(|| {
                        b.created_epoch
                            .unwrap_or(0)
                            .cmp(&a.created_epoch.unwrap_or(0))
                    })
            });
        }
    }
    merged.truncate(limit);

    let hydrated_count = merged.iter().filter(|p| p.hydrated == Some(true)).count();
    let unique_authors: usize = merged
        .iter()
        .filter_map(|p| p.author_handle.as_deref())
        .map(|h| h.to_ascii_lowercase())
        .collect::<HashSet<_>>()
        .len();
    let top_likes = merged.iter().filter_map(|p| p.likes).max();
    let freshness = compute_freshness(&merged);
    let mut escaped = 0usize;
    for p in &mut merged {
        escaped += sanitize_post(p, cfg.wrap_untrusted);
    }

    let instance_field = if used_nitter || nitter_leg.succeeded {
        nitter_leg.instance
    } else {
        None
    };

    Ok(json!({
        "schema_version": 1,
        "command": "x.search",
        "query": trimmed_query,
        "channel": channel_name,
        "instance": instance_field,
        "elapsed_ms": total_start.elapsed().as_millis() as u64,
        "freshness": freshness,
        "all_terms_matched": all_terms_matched,
        "broad_mode": use_broad,
        "query_decomposed": nitter_leg.query_decomposed || use_broad,
        "sub_queries": nitter_leg.sub_queries_used,
        "hydrated_count": hydrated_count,
        "cache_hits": cache_hits,
        "unique_authors": unique_authors,
        "top_likes": top_likes,
        "untrusted_wrapped": cfg.wrap_untrusted,
        "untrusted_markers_escaped": escaped,
        "result_count": merged.len(),
        "results": posts_to_json(&merged),
        "attempts": attempts_to_json(&attempts),
    }))
}
