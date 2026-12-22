//! Mastodon's public API and feeds.

use super::*;

// ---------------------------------------------------------------------------
// 2. Mastodon / Fediverse Public REST API
// ---------------------------------------------------------------------------

pub fn parse_mastodon_status(status: &Value) -> Option<SocialItem> {
    // Unwrap pure boost/reblog wrapper when outer content is empty
    let raw_html = status.get("content").and_then(Value::as_str).unwrap_or("");
    if raw_html.trim().is_empty() {
        if let Some(reblog) = status.get("reblog").filter(|v| v.is_object()) {
            return parse_mastodon_status(reblog);
        }
    }

    let id = status.get("id").and_then(Value::as_str)?.to_owned();
    let url = status
        .get("url")
        .and_then(Value::as_str)
        .or_else(|| status.get("uri").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    let account = status.get("account");
    let acct = account
        .and_then(|a| a.get("acct"))
        .and_then(Value::as_str)
        .map(|s| {
            let trimmed = s.trim_start_matches('@');
            let mut out = String::with_capacity(trimmed.len() + 1);
            out.push('@');
            out.push_str(trimmed);
            out
        });
    let display_name = account
        .and_then(|a| a.get("display_name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let text = html_fragment_to_text(raw_html);
    let title = status
        .get("spoiler_text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let created_at = status
        .get("created_at")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let in_reply_to = status
        .get("in_reply_to_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut metrics = BTreeMap::new();
    for (src, dst) in [
        ("favourites_count", "likes"),
        ("reblogs_count", "reposts"),
        ("replies_count", "replies"),
    ] {
        if let Some(v) = status.get(src).and_then(Value::as_u64) {
            metrics.insert(dst.to_owned(), Value::Number(v.into()));
        }
    }

    let tags = status
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            let mut out = Vec::with_capacity(arr.len());
            for t in arr {
                if let Some(name) = t.get("name").and_then(Value::as_str) {
                    out.push(name.to_owned());
                }
            }
            out
        })
        .unwrap_or_default();

    let mut links = Vec::new();
    let mut card = None;
    if let Some(c) = status.get("card").and_then(Value::as_object) {
        let card_url = c
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref u) = card_url {
            links.push(u.clone());
        }
        let card_title = c
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let card_desc = c
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let card_img = c
            .get("image")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if card_title.is_some() || card_desc.is_some() || card_url.is_some() {
            card = Some(SocialCard {
                title: card_title,
                description: card_desc,
                url: card_url,
                image_url: card_img,
            });
        }
    }

    let mut media = Vec::new();
    if let Some(atts) = status.get("media_attachments").and_then(Value::as_array) {
        for att in atts {
            if let Some(u) = att
                .get("url")
                .or_else(|| att.get("preview_url"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                media.push(SocialMediaItem {
                    url: u.to_owned(),
                    kind: att.get("type").and_then(Value::as_str).map(str::to_owned),
                    alt_text: att
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                });
            }
        }
    }

    Some(SocialItem {
        id,
        platform: "mastodon".to_owned(),
        url,
        author: display_name.or_else(|| acct.clone()),
        author_handle: acct,
        title,
        text,
        created_at,
        tags,
        metrics,
        links,
        media,
        card,
        quote: None,
        in_reply_to,
    })
}

fn resolve_mastodon_instance(cfg: &SocialConfig, instance: Option<&str>) -> String {
    if let Some(cli_base) = cfg
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return cli_base.trim_end_matches('/').to_owned();
    }
    if let Some(inst) = instance.map(str::trim).filter(|s| !s.is_empty()) {
        if inst.starts_with("http://") || inst.starts_with("https://") {
            return inst.trim_end_matches('/').to_owned();
        }
        return format!("https://{}", inst.trim_end_matches('/'));
    }
    resolve_base_url(None, MASTODON_BASE_ENV, DEFAULT_MASTODON_BASE)
}

fn parse_mastodon_thread_target(target: &str) -> Result<(Option<String>, String), String> {
    let trimmed = target.trim();
    if let Ok(url) = Url::parse(trimmed) {
        let origin = url.origin().ascii_serialization();
        let id = url
            .path_segments()
            .and_then(|mut s| s.rfind(|seg| !seg.is_empty()))
            .map(str::to_owned)
            .ok_or_else(|| {
                typed_error(
                    "invalid_request",
                    format!("Could not extract status ID from '{target}'"),
                    "Pass a Mastodon status URL like https://mastodon.social/@user/123456 or a numeric ID",
                )
            })?;
        return Ok((Some(origin), id));
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !trimmed.is_empty()
    {
        return Ok((None, trimmed.to_owned()));
    }
    Err(typed_error(
        "invalid_request",
        format!("Invalid Mastodon status target '{target}'"),
        "Pass a Mastodon status URL or status ID",
    ))
}

pub(super) async fn run_mastodon(
    cfg: &SocialConfig,
    action: &MastodonAction,
) -> Result<Value, String> {
    let started = Instant::now();
    let client = build_http_client(cfg.timeout, cfg.direct)?;

    match action {
        MastodonAction::Tag {
            tag,
            instance,
            limit,
        } => {
            let base = resolve_mastodon_instance(cfg, instance.as_deref());
            let clean_tag = tag.trim().trim_start_matches('#');
            let mut url =
                Url::parse(&format!("{base}/api/v1/timelines/tag/{clean_tag}")).map_err(|e| {
                    typed_error(
                        "invalid_request",
                        format!("Invalid Mastodon URL: {e}"),
                        "Check --instance or tag",
                    )
                })?;
            url.query_pairs_mut()
                .append_pair("limit", &(*limit).clamp(1, 40).to_string());
            let (final_url, body) = fetch_checked(
                &client,
                url.as_str(),
                "application/json",
                cfg.max_body_bytes,
            )
            .await?;
            let arr: Vec<Value> = serde_json::from_str(&body).map_err(|e| {
                typed_error(
                    "parse_error",
                    format!("Invalid Mastodon JSON: {e}"),
                    "Check instance API",
                )
            })?;
            let mut items: Vec<SocialItem> = arr.iter().filter_map(parse_mastodon_status).collect();
            ensure_non_empty(
                &items,
                cfg.allow_empty,
                "Mastodon tag timeline",
                "Try another hashtag/instance or pass --allow-empty to return exit 0",
            )?;

            let freshness = freshest_timestamp(&items);
            let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
            Ok(build_payload(
                "social.mastodon",
                "mastodon",
                "mastodon_api",
                &final_url,
                started.elapsed().as_millis() as u64,
                freshness,
                cfg.wrap_untrusted,
                collisions,
                json!({ "mode": "tag", "tag": clean_tag, "instance": base }),
                &items,
            ))
        }
        MastodonAction::Timeline {
            instance,
            local,
            limit,
        } => {
            let base = resolve_mastodon_instance(cfg, instance.as_deref());
            let mut url = Url::parse(&format!("{base}/api/v1/timelines/public")).map_err(|e| {
                typed_error(
                    "invalid_request",
                    format!("Invalid Mastodon URL: {e}"),
                    "Check --instance",
                )
            })?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("limit", &(*limit).clamp(1, 40).to_string());
                if *local {
                    pairs.append_pair("local", "true");
                }
            }
            let (final_url, body) = fetch_checked(
                &client,
                url.as_str(),
                "application/json",
                cfg.max_body_bytes,
            )
            .await?;
            let arr: Vec<Value> = serde_json::from_str(&body).map_err(|e| {
                typed_error(
                    "parse_error",
                    format!("Invalid Mastodon JSON: {e}"),
                    "Check instance API",
                )
            })?;
            let mut items: Vec<SocialItem> = arr.iter().filter_map(parse_mastodon_status).collect();
            ensure_non_empty(
                &items,
                cfg.allow_empty,
                "Mastodon public timeline",
                "Try another --instance or pass --allow-empty to return exit 0",
            )?;

            let freshness = freshest_timestamp(&items);
            let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
            Ok(build_payload(
                "social.mastodon",
                "mastodon",
                "mastodon_api",
                &final_url,
                started.elapsed().as_millis() as u64,
                freshness,
                cfg.wrap_untrusted,
                collisions,
                json!({ "mode": "timeline", "local": local, "instance": base }),
                &items,
            ))
        }
        MastodonAction::Search {
            query,
            instance,
            limit,
        } => {
            let base = resolve_mastodon_instance(cfg, instance.as_deref());
            let mut url = Url::parse(&format!("{base}/api/v2/search")).map_err(|e| {
                typed_error(
                    "invalid_request",
                    format!("Invalid Mastodon URL: {e}"),
                    "Check --instance",
                )
            })?;
            url.query_pairs_mut()
                .append_pair("q", query)
                .append_pair("type", "statuses")
                .append_pair("limit", &(*limit).clamp(1, 40).to_string());
            let (final_url, body) = fetch_checked(
                &client,
                url.as_str(),
                "application/json",
                cfg.max_body_bytes,
            )
            .await?;
            let parsed: Value = serde_json::from_str(&body).map_err(|e| {
                typed_error(
                    "parse_error",
                    format!("Invalid Mastodon search JSON: {e}"),
                    "Check instance API",
                )
            })?;
            let mut items: Vec<SocialItem> = parsed
                .get("statuses")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(parse_mastodon_status).collect())
                .unwrap_or_default();
            ensure_non_empty(
                &items,
                cfg.allow_empty,
                "Mastodon search",
                "Many Mastodon instances require authentication for /api/v2/search (returning empty anonymously); try `rscr source social mastodon tag <TAG>`, another --instance, or pass --allow-empty",
            )?;

            let freshness = freshest_timestamp(&items);
            let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
            Ok(build_payload(
                "social.mastodon",
                "mastodon",
                "mastodon_api",
                &final_url,
                started.elapsed().as_millis() as u64,
                freshness,
                cfg.wrap_untrusted,
                collisions,
                json!({ "mode": "search", "query": query, "instance": base }),
                &items,
            ))
        }
        MastodonAction::Thread { target, instance } => {
            let (inferred_origin, status_id) = parse_mastodon_thread_target(target)?;
            let base = if cfg.base_url.is_some() || instance.is_some() {
                resolve_mastodon_instance(cfg, instance.as_deref())
            } else if let Some(origin) = inferred_origin {
                origin
            } else {
                resolve_mastodon_instance(cfg, None)
            };
            let status_url = format!("{base}/api/v1/statuses/{status_id}");
            let context_url = format!("{base}/api/v1/statuses/{status_id}/context");

            // Fetch status + conversation context in parallel for sub-second thread retrieval.
            let (status_res, ctx_res) = tokio::join!(
                fetch_checked(&client, &status_url, "application/json", cfg.max_body_bytes),
                fetch_checked(
                    &client,
                    &context_url,
                    "application/json",
                    cfg.max_body_bytes
                ),
            );

            match status_res {
                Ok((final_url, status_body)) => {
                    let root_val: Value = serde_json::from_str(&status_body).map_err(|e| {
                        typed_error(
                            "parse_error",
                            format!("Invalid Mastodon status JSON: {e}"),
                            "Check status ID",
                        )
                    })?;

                    let mut items = Vec::new();
                    if let Ok((_, ctx_body)) = ctx_res {
                        if let Ok(ctx_val) = serde_json::from_str::<Value>(&ctx_body) {
                            if let Some(ancestors) =
                                ctx_val.get("ancestors").and_then(Value::as_array)
                            {
                                for st in ancestors {
                                    if let Some(item) = parse_mastodon_status(st) {
                                        items.push(item);
                                    }
                                }
                            }
                            if let Some(root_item) = parse_mastodon_status(&root_val) {
                                items.push(root_item);
                            }
                            if let Some(descendants) =
                                ctx_val.get("descendants").and_then(Value::as_array)
                            {
                                for st in descendants {
                                    if let Some(item) = parse_mastodon_status(st) {
                                        items.push(item);
                                    }
                                }
                            }
                        } else if let Some(root_item) = parse_mastodon_status(&root_val) {
                            items.push(root_item);
                        }
                    } else if let Some(root_item) = parse_mastodon_status(&root_val) {
                        items.push(root_item);
                    }

                    ensure_non_empty(
                        &items,
                        cfg.allow_empty,
                        "Mastodon thread",
                        "Verify the status ID/URL or pass --allow-empty to return exit 0",
                    )?;

                    let freshness = freshest_timestamp(&items);
                    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                    Ok(build_payload(
                        "social.mastodon",
                        "mastodon",
                        "mastodon_api",
                        &final_url,
                        started.elapsed().as_millis() as u64,
                        freshness,
                        cfg.wrap_untrusted,
                        collisions,
                        json!({ "mode": "thread", "status_id": status_id, "instance": base }),
                        &items,
                    ))
                }
                Err(api_err) => {
                    // Automatic HTML fallback when target is an HTTP(S) URL and the Fediverse
                    // instance disables unauthenticated `/api/v1/statuses/<id>`.
                    if target.starts_with("http://") || target.starts_with("https://") {
                        if let Ok((html_url, html)) = fetch_checked(
                            &client,
                            target,
                            "text/html,application/xhtml+xml",
                            cfg.max_body_bytes,
                        )
                        .await
                        {
                            if let Some((item, src)) =
                                parse_structured_social_html(&html, &html_url, "mastodon")
                            {
                                let mut items = vec![item];
                                let freshness = freshest_timestamp(&items);
                                let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                                return Ok(build_payload(
                                    "social.mastodon",
                                    "mastodon",
                                    "mastodon_html_fallback",
                                    &html_url,
                                    started.elapsed().as_millis() as u64,
                                    freshness,
                                    cfg.wrap_untrusted,
                                    collisions,
                                    json!({
                                        "mode": "thread",
                                        "status_id": status_id,
                                        "instance": base,
                                        "extraction_source": src,
                                    }),
                                    &items,
                                ));
                            }
                        }
                    }
                    Err(api_err)
                }
            }
        }
        MastodonAction::Profile {
            actor,
            instance,
            limit,
        } => {
            let trimmed = actor.trim();
            let (inferred_origin, acct) = if let Ok(u) = Url::parse(trimmed) {
                let origin = u.origin().ascii_serialization();
                let seg = u
                    .path_segments()
                    .and_then(|mut s| s.find(|p| !p.is_empty()))
                    .unwrap_or("")
                    .trim_start_matches('@')
                    .to_owned();
                (Some(origin), seg)
            } else {
                let clean = trimmed.trim_start_matches('@');
                if let Some((user, host)) = clean.split_once('@') {
                    (Some(format!("https://{host}")), user.to_owned())
                } else {
                    (None, clean.to_owned())
                }
            };
            if acct.is_empty() {
                return Err(typed_error(
                    "invalid_request",
                    format!("Could not parse Mastodon actor '{actor}'"),
                    "Pass @user, user@instance.tld, or https://instance/@user",
                ));
            }
            let base = if cfg.base_url.is_some() || instance.is_some() {
                resolve_mastodon_instance(cfg, instance.as_deref())
            } else if let Some(origin) = inferred_origin {
                origin
            } else {
                resolve_mastodon_instance(cfg, None)
            };

            let mut lookup_url =
                Url::parse(&format!("{base}/api/v1/accounts/lookup")).map_err(|e| {
                    typed_error(
                        "invalid_request",
                        format!("Invalid Mastodon URL: {e}"),
                        "Check --instance",
                    )
                })?;
            lookup_url.query_pairs_mut().append_pair("acct", &acct);

            match fetch_checked(
                &client,
                lookup_url.as_str(),
                "application/json",
                cfg.max_body_bytes,
            )
            .await
            {
                Ok((_, acct_body)) => {
                    let acct_val: Value = serde_json::from_str(&acct_body).map_err(|e| {
                        typed_error(
                            "parse_error",
                            format!("Invalid Mastodon account JSON: {e}"),
                            "Check instance API",
                        )
                    })?;
                    let account_id =
                        acct_val.get("id").and_then(Value::as_str).ok_or_else(|| {
                            typed_error(
                                "not_found",
                                format!("Mastodon account '{acct}' not found"),
                                "Verify handle and --instance",
                            )
                        })?;
                    let mut statuses_url =
                        Url::parse(&format!("{base}/api/v1/accounts/{account_id}/statuses"))
                            .map_err(|e| {
                                typed_error(
                                    "invalid_request",
                                    format!("Invalid Mastodon URL: {e}"),
                                    "Check --instance",
                                )
                            })?;
                    statuses_url
                        .query_pairs_mut()
                        .append_pair("limit", &(*limit).clamp(1, 40).to_string());
                    let (final_url, st_body) = fetch_checked(
                        &client,
                        statuses_url.as_str(),
                        "application/json",
                        cfg.max_body_bytes,
                    )
                    .await?;
                    let arr: Vec<Value> = serde_json::from_str(&st_body).map_err(|e| {
                        typed_error(
                            "parse_error",
                            format!("Invalid Mastodon statuses JSON: {e}"),
                            "Check instance API",
                        )
                    })?;
                    let mut items: Vec<SocialItem> =
                        arr.iter().filter_map(parse_mastodon_status).collect();
                    ensure_non_empty(
                        &items,
                        cfg.allow_empty,
                        "Mastodon profile",
                        "Verify the account has public statuses or pass --allow-empty",
                    )?;
                    let freshness = freshest_timestamp(&items);
                    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                    let profile_meta = json!({
                        "id": account_id,
                        "acct": acct_val.get("acct"),
                        "display_name": acct_val.get("display_name"),
                        "followers": acct_val.get("followers_count"),
                        "following": acct_val.get("following_count"),
                        "statuses": acct_val.get("statuses_count"),
                    });
                    Ok(build_payload(
                        "social.mastodon",
                        "mastodon",
                        "mastodon_api",
                        &final_url,
                        started.elapsed().as_millis() as u64,
                        freshness,
                        cfg.wrap_untrusted,
                        collisions,
                        json!({
                            "mode": "profile",
                            "acct": acct,
                            "instance": base,
                            "profile": profile_meta,
                        }),
                        &items,
                    ))
                }
                Err(api_err) => {
                    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                        if let Ok((html_url, html)) = fetch_checked(
                            &client,
                            trimmed,
                            "text/html,application/xhtml+xml",
                            cfg.max_body_bytes,
                        )
                        .await
                        {
                            if let Some((item, src)) =
                                parse_structured_social_html(&html, &html_url, "mastodon")
                            {
                                let mut items = vec![item];
                                let freshness = freshest_timestamp(&items);
                                let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                                return Ok(build_payload(
                                    "social.mastodon",
                                    "mastodon",
                                    "mastodon_html_fallback",
                                    &html_url,
                                    started.elapsed().as_millis() as u64,
                                    freshness,
                                    cfg.wrap_untrusted,
                                    collisions,
                                    json!({
                                        "mode": "profile",
                                        "acct": acct,
                                        "instance": base,
                                        "extraction_source": src,
                                    }),
                                    &items,
                                ));
                            }
                        }
                    }
                    Err(api_err)
                }
            }
        }
    }
}
