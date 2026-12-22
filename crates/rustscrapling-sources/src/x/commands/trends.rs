//! `trends`.

use super::*;

// ---------------------------------------------------------------------------
// Capability 5: `trends` (FxEmbed v2 `/2/trends`, no login required)
// ---------------------------------------------------------------------------

pub(in crate::x) async fn run_trends(
    cfg: &XConfig,
    limit: usize,
    lang: Option<&str>,
    region: Option<&str>,
) -> Result<Value, String> {
    let total_start = Instant::now();
    let limit = limit.max(1);
    let client = build_http_client(cfg.timeout, cfg.direct, cfg.max_body_bytes)?;
    let mut attempts = Vec::new();
    let mut any_ok = false;

    // Route Japanese trends (`--lang ja` or Japanese `--region`) to Yahoo! Realtime
    // Search `buzzTrend` first, falling back to FxEmbed v2 `/2/trends` on failure/empty.
    if is_japanese_trends(lang, region) {
        let (yahoo_res, yahoo_attempt) = fetch_yahoo_realtime_trends(&client, cfg, limit).await;
        attempts.push(yahoo_attempt);
        if let Ok((y_trends, buzz_ts, buzz_iso, y_escaped)) = yahoo_res {
            any_ok = true;
            if !y_trends.is_empty() {
                let mut payload = Map::new();
                payload.insert("schema_version".to_owned(), json!(1));
                payload.insert("command".to_owned(), json!("x.trends"));
                payload.insert("channel".to_owned(), json!("yahoo_realtime_trends"));
                payload.insert(
                    "elapsed_ms".to_owned(),
                    json!(total_start.elapsed().as_millis() as u64),
                );
                if let Some(iso) = buzz_iso {
                    payload.insert("freshness".to_owned(), json!(iso));
                }
                if let Some(ts) = buzz_ts {
                    payload.insert("buzz_timestamp".to_owned(), json!(ts));
                }
                payload.insert("untrusted_wrapped".to_owned(), json!(cfg.wrap_untrusted));
                payload.insert("untrusted_markers_escaped".to_owned(), json!(y_escaped));
                payload.insert("trend_count".to_owned(), json!(y_trends.len()));
                payload.insert("trends".to_owned(), Value::Array(y_trends));
                payload.insert("attempts".to_owned(), attempts_to_json(&attempts));
                return Ok(Value::Object(payload));
            }
        }
    }

    let url = format!("{}/2/trends", cfg.fx_base_url);
    let mut trends_out = Vec::new();
    let mut escaped = 0usize;

    // FxEmbed v2 `/2/trends` occasionally returns an empty list on a cold guest token;
    // retry once after 250ms if HTTP 200 yields 0 items.
    for try_idx in 0..2 {
        let step = Instant::now();
        match fetch_checked(&client, &url, "application/json", cfg.max_body_bytes).await {
            Ok((resp, body)) => {
                let json_val: Value = match serde_json::from_str(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        attempts.push(ChannelAttempt {
                            channel: "fxembed_v2_trends".to_owned(),
                            target: url.clone(),
                            status: Some(resp.status),
                            outcome: "failed".to_owned(),
                            error_kind: Some(ChannelFailureKind::Transport.as_str().to_owned()),
                            elapsed_ms: step.elapsed().as_millis() as u64,
                            detail: Some(format!("invalid JSON: {e}")),
                        });
                        if try_idx == 0 {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            continue;
                        }
                        break;
                    }
                };
                any_ok = true;
                let raw_trends = json_val
                    .get("trends")
                    .or_else(|| json_val.get("data").and_then(|d| d.get("trends")))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();

                trends_out.clear();
                escaped = 0;
                for (idx, item) in raw_trends.into_iter().take(limit).enumerate() {
                    let raw_name = item
                        .get("name")
                        .or_else(|| item.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if raw_name.is_empty() {
                        continue;
                    }
                    let (name, e1) =
                        sanitize_and_wrap_untrusted(raw_name, &url, cfg.wrap_untrusted);
                    escaped += e1;
                    let context = item
                        .get("context")
                        .or_else(|| item.get("category"))
                        .or_else(|| item.get("domain"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|c| {
                            let (sc, e2) = sanitize_and_wrap_untrusted(c, &url, cfg.wrap_untrusted);
                            escaped += e2;
                            sc
                        });
                    let tweet_count = item
                        .get("tweet_count")
                        .or_else(|| item.get("volume"))
                        .and_then(Value::as_u64);
                    let rank = item
                        .get("rank")
                        .and_then(Value::as_u64)
                        .unwrap_or((idx + 1) as u64);

                    let mut obj = Map::new();
                    obj.insert("rank".to_owned(), json!(rank));
                    obj.insert("name".to_owned(), json!(name));
                    if let Some(c) = context {
                        obj.insert("context".to_owned(), json!(c));
                    }
                    if let Some(v) = tweet_count {
                        obj.insert("tweet_count".to_owned(), json!(v));
                    }
                    trends_out.push(Value::Object(obj));
                }

                attempts.push(ChannelAttempt {
                    channel: "fxembed_v2_trends".to_owned(),
                    target: url.clone(),
                    status: Some(resp.status),
                    outcome: if trends_out.is_empty() { "empty" } else { "ok" }.to_owned(),
                    error_kind: if trends_out.is_empty() {
                        Some(ChannelFailureKind::Empty.as_str().to_owned())
                    } else {
                        None
                    },
                    elapsed_ms: step.elapsed().as_millis() as u64,
                    detail: None,
                });

                if !trends_out.is_empty() || try_idx == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(fail) => {
                attempts.push(ChannelAttempt {
                    channel: "fxembed_v2_trends".to_owned(),
                    target: url.clone(),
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

    if !any_ok {
        let kind = pick_aggregate_error_kind(&attempts);
        return Err(typed_ladder_error(
            kind,
            "failed to fetch X trends",
            "Inspect `attempts` for per-channel details",
            total_start.elapsed().as_millis() as u64,
            &attempts,
        ));
    }

    if trends_out.is_empty() && !cfg.allow_empty {
        return Err(typed_ladder_error(
            SourceErrorKind::Empty.as_str(),
            "X trends returned 0 items",
            "Retry later or pass --allow-empty",
            total_start.elapsed().as_millis() as u64,
            &attempts,
        ));
    }

    Ok(json!({
        "schema_version": 1,
        "command": "x.trends",
        "channel": "fxembed_v2_trends",
        "elapsed_ms": total_start.elapsed().as_millis() as u64,
        "untrusted_wrapped": cfg.wrap_untrusted,
        "untrusted_markers_escaped": escaped,
        "trend_count": trends_out.len(),
        "trends": trends_out,
        "attempts": attempts_to_json(&attempts),
    }))
}
