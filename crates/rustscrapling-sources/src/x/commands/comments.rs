//! `comments`: the conversation below a post.

use super::*;

// ---------------------------------------------------------------------------
// Capability 2: `comments` (FxEmbed v2 conversation with cursor pagination)
// ---------------------------------------------------------------------------

pub(in crate::x) async fn run_comments(
    cfg: &XConfig,
    target_raw: &str,
    count: usize,
    initial_cursor: Option<&str>,
    max_pages: usize,
) -> Result<Value, String> {
    let total_start = Instant::now();
    let target = parse_status_target(target_raw)?;
    let count = count.max(1);
    let max_pages = max_pages.max(1);
    let client = build_http_client(cfg.timeout, cfg.direct, cfg.max_body_bytes)?;

    let mut attempts = Vec::new();
    let mut thread_posts: Vec<XPost> = Vec::new();
    let mut replies: Vec<XPost> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut cursor = initial_cursor.map(str::to_owned);
    let mut seen_cursors: HashSet<String> = HashSet::new();
    let mut pages_fetched = 0usize;

    for _page in 0..max_pages {
        let mut url = Url::parse(&format!("{}/2/conversation/{}", cfg.fx_base_url, target.id))
            .map_err(|e| {
                typed_error(
                    "invalid_arguments",
                    format!("invalid URL: {e}"),
                    "Check --fx-base-url",
                )
            })?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("count", &count.to_string());
            if let Some(cur) = &cursor {
                pairs.append_pair("cursor", cur);
            }
        }
        let page_url = url.to_string();
        let step = Instant::now();

        match fetch_checked(&client, &page_url, "application/json", cfg.max_body_bytes).await {
            Ok((resp, body)) => {
                let json_val: Value = match serde_json::from_str(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        attempts.push(ChannelAttempt {
                            channel: "fxembed_v2_conversation".to_owned(),
                            target: page_url,
                            status: Some(resp.status),
                            outcome: "failed".to_owned(),
                            error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                            elapsed_ms: step.elapsed().as_millis() as u64,
                            detail: Some(format!("invalid JSON: {e}")),
                        });
                        break;
                    }
                };

                attempts.push(ChannelAttempt {
                    channel: "fxembed_v2_conversation".to_owned(),
                    target: page_url,
                    status: Some(resp.status),
                    outcome: "ok".to_owned(),
                    error_kind: None,
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: None,
                });
                pages_fetched += 1;

                if thread_posts.is_empty() {
                    if let Some(arr) = json_val.get("thread").and_then(Value::as_array) {
                        for item in arr {
                            if let Some(p) = parse_fx_tweet(item, "fxembed_v2_conversation") {
                                seen_ids.insert(p.id.clone());
                                thread_posts.push(p);
                            }
                        }
                    } else if let Some(root_tweet) = json_val.get("tweet") {
                        if let Some(p) = parse_fx_tweet(root_tweet, "fxembed_v2_conversation") {
                            seen_ids.insert(p.id.clone());
                            thread_posts.push(p);
                        }
                    }
                }

                let reply_arr = json_val
                    .get("replies")
                    .or_else(|| json_val.get("comments"))
                    .or_else(|| json_val.get("data").and_then(|d| d.get("replies")))
                    .and_then(Value::as_array);
                if let Some(arr) = reply_arr {
                    for item in arr {
                        if let Some(p) = parse_fx_tweet(item, "fxembed_v2_conversation") {
                            if seen_ids.insert(p.id.clone()) {
                                replies.push(p);
                                if replies.len() >= count {
                                    break;
                                }
                            }
                        }
                    }
                }

                let next_cur = extract_fx_cursor(&json_val);
                cursor = next_cur.clone();
                if replies.len() >= count {
                    break;
                }
                match next_cur {
                    Some(c) if seen_cursors.insert(c.clone()) => continue,
                    _ => break,
                }
            }
            Err(fail) => {
                attempts.push(ChannelAttempt {
                    channel: "fxembed_v2_conversation".to_owned(),
                    target: page_url,
                    status: fail.status,
                    outcome: "failed".to_owned(),
                    error_kind: Some(fail.kind.as_str().to_owned()),
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: Some(fail.detail),
                });
                break;
            }
        }
    }

    if pages_fetched == 0 {
        let kind = pick_aggregate_error_kind(&attempts);
        return Err(typed_ladder_error(
            kind,
            format!("failed to fetch X conversation for status {}", target.id),
            "Inspect `attempts` for per-channel error details",
            total_start.elapsed().as_millis() as u64,
            &attempts,
        ));
    }

    if thread_posts.is_empty() && replies.is_empty() && !cfg.allow_empty {
        return Err(typed_ladder_error(
            SourceErrorKind::Empty.as_str(),
            format!("X conversation for status {} returned 0 items", target.id),
            "Verify the status ID or pass --allow-empty to return exit 0 on empty conversations",
            total_start.elapsed().as_millis() as u64,
            &attempts,
        ));
    }

    let mut all_posts_for_freshness = Vec::with_capacity(thread_posts.len() + replies.len());
    all_posts_for_freshness.extend(thread_posts.iter().cloned());
    all_posts_for_freshness.extend(replies.iter().cloned());
    let freshness = compute_freshness(&all_posts_for_freshness);

    let mut escaped = 0usize;
    for p in &mut thread_posts {
        escaped += sanitize_post(p, cfg.wrap_untrusted);
    }
    for p in &mut replies {
        escaped += sanitize_post(p, cfg.wrap_untrusted);
    }

    Ok(json!({
        "schema_version": 1,
        "command": "x.comments",
        "channel": "fxembed_v2_conversation",
        "elapsed_ms": total_start.elapsed().as_millis() as u64,
        "freshness": freshness,
        "pages_fetched": pages_fetched,
        "next_cursor": cursor,
        "untrusted_wrapped": cfg.wrap_untrusted,
        "untrusted_markers_escaped": escaped,
        "thread": posts_to_json(&thread_posts),
        "replies": posts_to_json(&replies),
        "reply_count": replies.len(),
        "attempts": attempts_to_json(&attempts),
    }))
}
