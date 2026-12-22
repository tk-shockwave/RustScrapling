//! Zenn, note, Qiita and Substack.

use super::*;

// ---------------------------------------------------------------------------
// 5. Structured HTML Extraction (JSON-LD / __NEXT_DATA__ / OGP) &
//    Zenn / note / Qiita / Substack / Threads Hardened Adapters
// ---------------------------------------------------------------------------

pub fn parse_structured_social_html(
    html: &str,
    url: &str,
    platform: &str,
) -> Option<(SocialItem, String)> {
    let extracted = extract_structured_page_post(html, url, platform)?;
    let media = extracted
        .media_urls
        .into_iter()
        .map(|u| SocialMediaItem {
            url: u,
            kind: Some("image".to_owned()),
            alt_text: None,
        })
        .collect();
    let item = SocialItem {
        id: url.to_owned(),
        platform: platform.to_owned(),
        url: url.to_owned(),
        author: extracted.author,
        author_handle: extracted.author_handle,
        title: extracted.title,
        text: extracted.text,
        created_at: extracted.created_at,
        tags: extracted.tags,
        metrics: extracted.metrics,
        links: extracted.links,
        media,
        card: None,
        quote: None,
        in_reply_to: None,
    };
    Some((item, extracted.extraction_source))
}

fn extract_zenn_article_slug(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok()?;
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    // /<user>/articles/<slug>
    for pair in segs.windows(2) {
        if pair[0] == "articles" && !pair[1].is_empty() {
            return Some(pair[1].to_owned());
        }
    }
    None
}

fn extract_note_article_key(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok()?;
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    // /<user>/n/<note_key>
    for pair in segs.windows(2) {
        if pair[0] == "n" && !pair[1].is_empty() {
            return Some(pair[1].to_owned());
        }
    }
    None
}

fn extract_qiita_item_id(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok()?;
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    // /<user>/items/<item_id>
    for pair in segs.windows(2) {
        if pair[0] == "items" && !pair[1].is_empty() {
            return Some(pair[1].to_owned());
        }
    }
    None
}

fn parse_zenn_article_api_json(val: &Value, fallback_url: &str) -> Option<SocialItem> {
    let art = val.get("article").unwrap_or(val);
    let slug = art
        .get("slug")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let title = art
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let raw_body = art
        .get("body_html")
        .or_else(|| art.get("body"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let text = if raw_body.contains('<') && raw_body.contains('>') {
        html_fragment_to_text(raw_body)
    } else {
        raw_body.trim().to_owned()
    };
    if text.is_empty() && title.is_none() {
        return None;
    }
    let user = art.get("user");
    let author = user
        .and_then(|u| u.get("name").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let username = user
        .and_then(|u| u.get("username").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let path = art.get("path").and_then(Value::as_str);
    let url = path
        .map(|p| format!("https://zenn.dev{p}"))
        .unwrap_or_else(|| fallback_url.to_owned());
    let created_at = art
        .get("published_at")
        .or_else(|| art.get("created_at"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let tags = art
        .get("topics")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    t.get("display_name")
                        .or_else(|| t.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut metrics = BTreeMap::new();
    for (src, dst) in [
        ("liked_count", "likes"),
        ("bookmarked_count", "bookmarks"),
        ("comments_count", "replies"),
    ] {
        if let Some(v) = art.get(src).and_then(Value::as_u64) {
            metrics.insert(dst.to_owned(), json!(v));
        }
    }
    Some(SocialItem {
        id: if slug.is_empty() { url.clone() } else { slug },
        platform: "zenn".to_owned(),
        url,
        author: author.or_else(|| username.clone()),
        author_handle: username.map(|u| format!("@{u}")),
        title,
        text,
        created_at,
        tags,
        metrics,
        ..Default::default()
    })
}

fn parse_note_api_v3_json(val: &Value, fallback_url: &str) -> Option<SocialItem> {
    let data = val.get("data").unwrap_or(val);
    let key = data
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let title = data
        .get("name")
        .or_else(|| data.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let raw_body = data
        .get("body")
        .or_else(|| data.get("free_body"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let text = if raw_body.contains('<') && raw_body.contains('>') {
        html_fragment_to_text(raw_body)
    } else {
        raw_body.trim().to_owned()
    };
    if text.is_empty() && title.is_none() {
        return None;
    }
    let user = data.get("user");
    let author = user
        .and_then(|u| {
            u.get("nickname")
                .or_else(|| u.get("name"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let urlname = user
        .and_then(|u| u.get("urlname").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let url = data
        .get("note_url")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| fallback_url.to_owned());
    let created_at = data
        .get("publish_at")
        .or_else(|| data.get("publishAt"))
        .or_else(|| data.get("created_at"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let tags = data
        .get("hashtag_notes")
        .or_else(|| data.get("hashtags"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|h| {
                    h.as_str()
                        .or_else(|| {
                            h.get("hashtag")
                                .and_then(|inner| inner.get("name"))
                                .and_then(Value::as_str)
                        })
                        .or_else(|| h.get("name").and_then(Value::as_str))
                        .map(|s| s.trim_start_matches('#').to_owned())
                })
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut metrics = BTreeMap::new();
    for (src, dst) in [
        ("like_count", "likes"),
        ("likeCount", "likes"),
        ("comment_count", "replies"),
        ("commentCount", "replies"),
    ] {
        if let Some(v) = data.get(src).and_then(Value::as_u64) {
            metrics.insert(dst.to_owned(), json!(v));
        }
    }
    Some(SocialItem {
        id: if key.is_empty() { url.clone() } else { key },
        platform: "note".to_owned(),
        url,
        author: author.or_else(|| urlname.clone()),
        author_handle: urlname.map(|u| format!("@{u}")),
        title,
        text,
        created_at,
        tags,
        metrics,
        ..Default::default()
    })
}

/// Zero-DOM streaming parser for Zenn's public `/api/articles` JSON list endpoint.
pub fn parse_zenn_articles_list_json(
    body: &str,
    base: &str,
    limit: usize,
) -> Result<Vec<SocialItem>, String> {
    let mut sc = crate::common::JsonScanner::new(body);
    let base_trimmed = base.trim_end_matches('/');
    let mut items = Vec::with_capacity(limit.min(64));

    sc.read_object(|k, sc| {
        if k == "articles" && sc.peek() == Some(b'[') {
            sc.read_array(|sc| {
                if items.len() >= limit || sc.peek() != Some(b'{') {
                    sc.skip_value()?;
                    return Ok(());
                }
                let mut id_num: Option<std::borrow::Cow<'_, str>> = None;
                let mut slug: Option<std::borrow::Cow<'_, str>> = None;
                let mut title: Option<std::borrow::Cow<'_, str>> = None;
                let mut path: Option<std::borrow::Cow<'_, str>> = None;
                let mut liked_count: Option<u64> = None;
                let mut comments_count: Option<u64> = None;
                let mut bookmarked_count: Option<u64> = None;
                let mut published_at: Option<std::borrow::Cow<'_, str>> = None;
                let mut username: Option<std::borrow::Cow<'_, str>> = None;
                let mut author_name: Option<std::borrow::Cow<'_, str>> = None;

                sc.read_object(|ak, sc| {
                    match ak {
                        "id" => id_num = sc.next_opt_id_string()?,
                        "slug" => slug = sc.next_opt_string()?,
                        "title" => title = sc.next_opt_string()?,
                        "path" => path = sc.next_opt_string()?,
                        "liked_count" => liked_count = sc.next_opt_u64()?,
                        "comments_count" => comments_count = sc.next_opt_u64()?,
                        "bookmarked_count" => bookmarked_count = sc.next_opt_u64()?,
                        "published_at" => published_at = sc.next_opt_string()?,
                        "user" => {
                            if sc.peek() == Some(b'{') {
                                sc.read_object(|uk, sc| {
                                    match uk {
                                        "username" => username = sc.next_opt_string()?,
                                        "name" => author_name = sc.next_opt_string()?,
                                        _ => sc.skip_value()?,
                                    }
                                    Ok(())
                                })?;
                            } else {
                                sc.skip_value()?;
                            }
                        }
                        _ => sc.skip_value()?,
                    }
                    Ok(())
                })?;

                let id = slug
                    .or(id_num)
                    .map(std::borrow::Cow::into_owned)
                    .unwrap_or_default();
                let url = path
                    .map(|p| {
                        if p.starts_with("http://") || p.starts_with("https://") {
                            p.into_owned()
                        } else {
                            format!("{base_trimmed}{p}")
                        }
                    })
                    .unwrap_or_else(|| format!("{base_trimmed}/articles/{id}"));
                let username_str = username
                    .filter(|s| !s.is_empty())
                    .map(std::borrow::Cow::into_owned);
                let author_name_str = author_name
                    .filter(|s| !s.is_empty())
                    .map(std::borrow::Cow::into_owned);
                let mut metrics = BTreeMap::new();
                if let Some(v) = liked_count {
                    metrics.insert("likes".to_owned(), Value::Number(v.into()));
                }
                if let Some(v) = comments_count {
                    metrics.insert("replies".to_owned(), Value::Number(v.into()));
                }
                if let Some(v) = bookmarked_count {
                    metrics.insert("bookmarks".to_owned(), Value::Number(v.into()));
                }
                items.push(SocialItem {
                    id,
                    platform: "zenn".to_owned(),
                    url,
                    author: author_name_str.or_else(|| username_str.clone()),
                    author_handle: username_str.map(|u| format!("@{u}")),
                    title: title.map(std::borrow::Cow::into_owned),
                    text: String::new(),
                    created_at: published_at.map(std::borrow::Cow::into_owned),
                    metrics,
                    ..Default::default()
                });
                Ok(())
            })?;
        } else {
            sc.skip_value()?;
        }
        Ok(())
    })
    .map_err(|e| {
        typed_error(
            "parse_error",
            format!("Invalid Zenn articles JSON: {e}"),
            "Verify the Zenn endpoint",
        )
    })?;
    Ok(items)
}

pub(super) async fn run_zenn(
    cfg: &SocialConfig,
    target: Option<&str>,
    topic: Option<&str>,
    user: Option<&str>,
    limit: usize,
) -> Result<Value, String> {
    let started = Instant::now();
    let base = resolve_base_url(cfg.base_url.as_deref(), ZENN_BASE_ENV, DEFAULT_ZENN_BASE);
    let client = build_http_client(cfg.timeout, cfg.direct)?;

    // Fast-path: single Zenn article URL -> `/api/articles/<slug>` with HTML structured fallback.
    if topic.is_none() && user.is_none() {
        if let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(slug) = extract_zenn_article_slug(raw) {
                let api_url = format!("{base}/api/articles/{slug}");
                if let Ok((final_url, body)) =
                    fetch_checked(&client, &api_url, "application/json", cfg.max_body_bytes).await
                {
                    if let Ok(val) = serde_json::from_str::<Value>(&body) {
                        if let Some(item) = parse_zenn_article_api_json(&val, raw) {
                            let mut items = vec![item];
                            let freshness = freshest_timestamp(&items);
                            let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                            return Ok(build_payload(
                                "social.zenn",
                                "zenn",
                                "zenn_api",
                                &final_url,
                                started.elapsed().as_millis() as u64,
                                freshness,
                                cfg.wrap_untrusted,
                                collisions,
                                json!({ "mode": "article", "slug": slug, "target": raw }),
                                &items,
                            ));
                        }
                    }
                }
                // Fallback to structured HTML (__NEXT_DATA__ / JSON-LD / OGP)
                let (html_url, html) = fetch_checked(
                    &client,
                    raw,
                    "text/html,application/xhtml+xml",
                    cfg.max_body_bytes,
                )
                .await?;
                if let Some((item, src)) = parse_structured_social_html(&html, &html_url, "zenn") {
                    let mut items = vec![item];
                    let freshness = freshest_timestamp(&items);
                    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                    return Ok(build_payload(
                        "social.zenn",
                        "zenn",
                        "zenn_structured_html",
                        &html_url,
                        started.elapsed().as_millis() as u64,
                        freshness,
                        cfg.wrap_untrusted,
                        collisions,
                        json!({
                            "mode": "article",
                            "slug": slug,
                            "target": raw,
                            "extraction_source": src,
                        }),
                        &items,
                    ));
                }
            }
        }
    }

    let feed_url = if let Some(t) = topic {
        format!("{base}/topics/{}/feed", t.trim().trim_start_matches('#'))
    } else if let Some(u) = user {
        format!("{base}/{}/feed", u.trim().trim_start_matches('@'))
    } else if let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(slug) = raw.strip_prefix("topic:") {
            format!("{base}/topics/{}/feed", slug.trim())
        } else if let Some(handle) = raw.strip_prefix('@') {
            format!("{base}/{}/feed", handle.trim())
        } else if raw.starts_with("http://") || raw.starts_with("https://") {
            let trimmed = raw.trim_end_matches('/');
            if trimmed.ends_with("/feed") || trimmed.ends_with(".xml") {
                trimmed.to_owned()
            } else {
                format!("{trimmed}/feed")
            }
        } else {
            format!("{base}/topics/{raw}/feed")
        }
    } else {
        format!("{base}/feed")
    };

    let rss_result = fetch_checked(
        &client,
        &feed_url,
        "application/rss+xml, application/xml, text/xml",
        cfg.max_body_bytes,
    )
    .await;

    let (final_url, channel, mut items) = match rss_result {
        Ok((url, xml)) if validate_rss_or_atom_xml(&xml, "Zenn").is_ok() => {
            let parsed = parse_rss_or_atom_feed(&xml, "zenn", limit);
            if !parsed.is_empty() || cfg.allow_empty {
                (url, "zenn_rss", parsed)
            } else if let Some((api_url, api_items)) = try_zenn_articles_api_fallback(
                &client,
                &base,
                topic,
                user,
                target,
                limit,
                cfg.max_body_bytes,
            )
            .await
            {
                (api_url, "zenn_api", api_items)
            } else {
                (url, "zenn_rss", parsed)
            }
        }
        Err(rss_err) => {
            if let Some((api_url, api_items)) = try_zenn_articles_api_fallback(
                &client,
                &base,
                topic,
                user,
                target,
                limit,
                cfg.max_body_bytes,
            )
            .await
            {
                (api_url, "zenn_api", api_items)
            } else {
                return Err(rss_err);
            }
        }
        Ok((_, xml)) => {
            if let Some((api_url, api_items)) = try_zenn_articles_api_fallback(
                &client,
                &base,
                topic,
                user,
                target,
                limit,
                cfg.max_body_bytes,
            )
            .await
            {
                (api_url, "zenn_api", api_items)
            } else {
                validate_rss_or_atom_xml(&xml, "Zenn")?;
                unreachable!()
            }
        }
    };

    ensure_non_empty(
        &items,
        cfg.allow_empty,
        "Zenn feed",
        "Verify the topic/user has published articles or pass --allow-empty to return exit 0",
    )?;
    let freshness = freshest_timestamp(&items);
    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
    Ok(build_payload(
        "social.zenn",
        "zenn",
        channel,
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({ "topic": topic, "user": user, "target": target }),
        &items,
    ))
}

async fn try_zenn_articles_api_fallback(
    client: &HttpClient,
    base: &str,
    topic: Option<&str>,
    user: Option<&str>,
    target: Option<&str>,
    limit: usize,
    max_body_bytes: usize,
) -> Option<(String, Vec<SocialItem>)> {
    let mut api_url = Url::parse(&format!("{}/api/articles", base.trim_end_matches('/'))).ok()?;
    {
        let mut pairs = api_url.query_pairs_mut();
        pairs.append_pair("count", &limit.clamp(1, 50).to_string());
        pairs.append_pair("order", "latest");
        if let Some(t) = topic {
            pairs.append_pair("topicname", t.trim().trim_start_matches('#'));
        } else if let Some(u) = user {
            pairs.append_pair("username", u.trim().trim_start_matches('@'));
        } else if let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(slug) = raw.strip_prefix("topic:") {
                pairs.append_pair("topicname", slug.trim());
            } else if let Some(handle) = raw.strip_prefix('@') {
                pairs.append_pair("username", handle.trim());
            } else if !raw.starts_with("http://") && !raw.starts_with("https://") {
                pairs.append_pair("topicname", raw);
            }
        }
    }
    let (final_url, body) =
        fetch_checked(client, api_url.as_str(), "application/json", max_body_bytes)
            .await
            .ok()?;
    let items = parse_zenn_articles_list_json(&body, base, limit).ok()?;
    if items.is_empty() {
        None
    } else {
        Some((final_url, items))
    }
}

pub(super) async fn run_note(
    cfg: &SocialConfig,
    target: Option<&str>,
    hashtag: Option<&str>,
    limit: usize,
) -> Result<Value, String> {
    let started = Instant::now();
    let base = resolve_base_url(cfg.base_url.as_deref(), NOTE_BASE_ENV, DEFAULT_NOTE_BASE);
    let client = build_http_client(cfg.timeout, cfg.direct)?;

    // Fast-path: single note.com article URL -> `/api/v3/notes/<key>` with HTML structured fallback.
    if hashtag.is_none() {
        if let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(note_key) = extract_note_article_key(raw) {
                let api_url = format!("{base}/api/v3/notes/{note_key}");
                if let Ok((final_url, body)) =
                    fetch_checked(&client, &api_url, "application/json", cfg.max_body_bytes).await
                {
                    if let Ok(val) = serde_json::from_str::<Value>(&body) {
                        if let Some(item) = parse_note_api_v3_json(&val, raw) {
                            let mut items = vec![item];
                            let freshness = freshest_timestamp(&items);
                            let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                            return Ok(build_payload(
                                "social.note",
                                "note",
                                "note_api_v3",
                                &final_url,
                                started.elapsed().as_millis() as u64,
                                freshness,
                                cfg.wrap_untrusted,
                                collisions,
                                json!({ "mode": "article", "note_key": note_key, "target": raw }),
                                &items,
                            ));
                        }
                    }
                }
                let (html_url, html) = fetch_checked(
                    &client,
                    raw,
                    "text/html,application/xhtml+xml",
                    cfg.max_body_bytes,
                )
                .await?;
                if let Some((item, src)) = parse_structured_social_html(&html, &html_url, "note") {
                    let mut items = vec![item];
                    let freshness = freshest_timestamp(&items);
                    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                    return Ok(build_payload(
                        "social.note",
                        "note",
                        "note_structured_html",
                        &html_url,
                        started.elapsed().as_millis() as u64,
                        freshness,
                        cfg.wrap_untrusted,
                        collisions,
                        json!({
                            "mode": "article",
                            "note_key": note_key,
                            "target": raw,
                            "extraction_source": src,
                        }),
                        &items,
                    ));
                }
            }
        }
    }

    let feed_url = if let Some(tag) = hashtag.map(str::trim).filter(|s| !s.is_empty()) {
        format!("{base}/hashtag/{}/rss", tag.trim_start_matches('#'))
    } else if let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(tag) = raw.strip_prefix('#') {
            format!("{base}/hashtag/{}/rss", tag.trim())
        } else if raw.starts_with("http://") || raw.starts_with("https://") {
            let trimmed = raw.trim_end_matches('/');
            if trimmed.ends_with("/rss") || trimmed.ends_with(".xml") {
                trimmed.to_owned()
            } else {
                format!("{trimmed}/rss")
            }
        } else {
            format!("{base}/{}/rss", raw.trim_start_matches('@'))
        }
    } else {
        return Err(typed_error(
            "invalid_request",
            "note requires a creator username, URL, or --hashtag",
            "Example: `rscr source social note <username>` or `rscr source social note --hashtag rust`",
        ));
    };

    let (final_url, xml) = fetch_checked(
        &client,
        &feed_url,
        "application/rss+xml, application/xml, text/xml",
        cfg.max_body_bytes,
    )
    .await?;

    validate_rss_or_atom_xml(&xml, "note")?;
    let mut items = parse_rss_or_atom_feed(&xml, "note", limit);
    ensure_non_empty(
        &items,
        cfg.allow_empty,
        "note feed",
        "Verify the creator/hashtag has published articles or pass --allow-empty to return exit 0",
    )?;
    let freshness = freshest_timestamp(&items);
    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
    Ok(build_payload(
        "social.note",
        "note",
        "note_rss",
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({ "target": target, "hashtag": hashtag }),
        &items,
    ))
}

/// Zero-DOM streaming parser for Qiita `/api/v2/items` JSON responses.
pub fn parse_qiita_items_json(body: &str, limit: usize) -> Result<Vec<SocialItem>, String> {
    let mut sc = crate::common::JsonScanner::new(body);
    let mut items = Vec::with_capacity(limit.min(64));

    sc.read_array(|sc| {
        if items.len() >= limit || sc.peek() != Some(b'{') {
            sc.skip_value()?;
            return Ok(());
        }
        let mut id: Option<std::borrow::Cow<'_, str>> = None;
        let mut url_str: Option<std::borrow::Cow<'_, str>> = None;
        let mut title: Option<std::borrow::Cow<'_, str>> = None;
        let mut body_text: Option<std::borrow::Cow<'_, str>> = None;
        let mut created_at: Option<std::borrow::Cow<'_, str>> = None;
        let mut user_id: Option<std::borrow::Cow<'_, str>> = None;
        let mut user_name: Option<std::borrow::Cow<'_, str>> = None;
        let mut tags: Vec<String> = Vec::new();
        let mut likes_count: Option<u64> = None;
        let mut stocks_count: Option<u64> = None;
        let mut comments_count: Option<u64> = None;

        sc.read_object(|k, sc| {
            match k {
                "id" => id = sc.next_opt_string()?,
                "url" => url_str = sc.next_opt_string()?,
                "title" => title = sc.next_opt_string()?,
                "body" => body_text = sc.next_opt_string()?,
                "created_at" => created_at = sc.next_opt_string()?,
                "user" => {
                    if sc.peek() == Some(b'{') {
                        sc.read_object(|uk, sc| {
                            match uk {
                                "id" => user_id = sc.next_opt_string()?,
                                "name" => user_name = sc.next_opt_string()?,
                                _ => sc.skip_value()?,
                            }
                            Ok(())
                        })?;
                    } else {
                        sc.skip_value()?;
                    }
                }
                "tags" => {
                    if sc.peek() == Some(b'[') {
                        sc.read_array(|sc| {
                            if sc.peek() == Some(b'{') {
                                sc.read_object(|tk, sc| {
                                    if tk == "name" {
                                        if let Some(n) = sc.next_opt_string()? {
                                            tags.push(n.into_owned());
                                        }
                                    } else {
                                        sc.skip_value()?;
                                    }
                                    Ok(())
                                })?;
                            } else {
                                sc.skip_value()?;
                            }
                            Ok(())
                        })?;
                    } else {
                        sc.skip_value()?;
                    }
                }
                "likes_count" => likes_count = sc.next_opt_u64()?,
                "stocks_count" => stocks_count = sc.next_opt_u64()?,
                "comments_count" => comments_count = sc.next_opt_u64()?,
                _ => sc.skip_value()?,
            }
            Ok(())
        })?;

        let text = match body_text {
            Some(b) => {
                if b.len() <= 1500 {
                    b.into_owned()
                } else {
                    match b.char_indices().nth(1500) {
                        Some((byte_idx, _)) => b[..byte_idx].to_owned(),
                        None => b.into_owned(),
                    }
                }
            }
            None => String::new(),
        };
        let user_id_owned = user_id.map(std::borrow::Cow::into_owned);
        let user_name_owned = user_name
            .filter(|s| !s.is_empty())
            .map(std::borrow::Cow::into_owned);
        let mut metrics = BTreeMap::new();
        if let Some(v) = likes_count {
            metrics.insert("likes".to_owned(), Value::Number(v.into()));
        }
        if let Some(v) = stocks_count {
            metrics.insert("stocks".to_owned(), Value::Number(v.into()));
        }
        if let Some(v) = comments_count {
            metrics.insert("replies".to_owned(), Value::Number(v.into()));
        }
        items.push(SocialItem {
            id: id.map(std::borrow::Cow::into_owned).unwrap_or_default(),
            platform: "qiita".to_owned(),
            url: url_str
                .map(std::borrow::Cow::into_owned)
                .unwrap_or_default(),
            author: user_name_owned.or_else(|| user_id_owned.clone()),
            author_handle: user_id_owned.map(|u| format!("@{u}")),
            title: title.map(std::borrow::Cow::into_owned),
            text,
            created_at: created_at.map(std::borrow::Cow::into_owned),
            tags,
            metrics,
            links: Vec::new(),
            ..Default::default()
        });
        Ok(())
    })
    .map_err(|e| {
        typed_error(
            "parse_error",
            format!("Invalid Qiita API JSON: {e}"),
            "Check Qiita endpoint",
        )
    })?;
    Ok(items)
}

pub(super) async fn run_qiita(
    cfg: &SocialConfig,
    query: Option<&str>,
    tag: Option<&str>,
    user: Option<&str>,
    limit: usize,
) -> Result<Value, String> {
    let started = Instant::now();
    let base = resolve_base_url(cfg.base_url.as_deref(), QIITA_BASE_ENV, DEFAULT_QIITA_BASE);
    let client = build_http_client(cfg.timeout, cfg.direct)?;

    // Fast-path: single Qiita article URL -> `/api/v2/items/<id>` with HTML structured fallback.
    if tag.is_none() && user.is_none() {
        if let Some(raw) = query.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(item_id) = extract_qiita_item_id(raw) {
                let api_url = format!("{base}/api/v2/items/{item_id}");
                if let Ok((final_url, body)) =
                    fetch_checked(&client, &api_url, "application/json", cfg.max_body_bytes).await
                {
                    if let Ok(entry) = serde_json::from_str::<Value>(&body) {
                        let title = entry
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let text = entry
                            .get("body")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if !text.is_empty() || title.is_some() {
                            let user_id = entry
                                .get("user")
                                .and_then(|u| u.get("id"))
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            let user_name = entry
                                .get("user")
                                .and_then(|u| u.get("name"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            let tags: Vec<String> = entry
                                .get("tags")
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|t| t.get("name").and_then(Value::as_str))
                                        .map(str::to_owned)
                                        .collect()
                                })
                                .unwrap_or_default();
                            let mut metrics = BTreeMap::new();
                            for (src, dst) in [
                                ("likes_count", "likes"),
                                ("stocks_count", "stocks"),
                                ("comments_count", "replies"),
                            ] {
                                if let Some(v) = entry.get(src).and_then(Value::as_u64) {
                                    metrics.insert(dst.to_owned(), json!(v));
                                }
                            }
                            let mut items = vec![SocialItem {
                                id: item_id.clone(),
                                platform: "qiita".to_owned(),
                                url: entry
                                    .get("url")
                                    .and_then(Value::as_str)
                                    .unwrap_or(raw)
                                    .to_owned(),
                                author: user_name.or_else(|| user_id.clone()),
                                author_handle: user_id.map(|u| format!("@{u}")),
                                title,
                                text,
                                created_at: entry
                                    .get("created_at")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                tags,
                                metrics,
                                ..Default::default()
                            }];
                            let freshness = freshest_timestamp(&items);
                            let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                            return Ok(build_payload(
                                "social.qiita",
                                "qiita",
                                "qiita_api",
                                &final_url,
                                started.elapsed().as_millis() as u64,
                                freshness,
                                cfg.wrap_untrusted,
                                collisions,
                                json!({ "mode": "article", "item_id": item_id, "target": raw }),
                                &items,
                            ));
                        }
                    }
                }
                let (html_url, html) = fetch_checked(
                    &client,
                    raw,
                    "text/html,application/xhtml+xml",
                    cfg.max_body_bytes,
                )
                .await?;
                if let Some((item, src)) = parse_structured_social_html(&html, &html_url, "qiita") {
                    let mut items = vec![item];
                    let freshness = freshest_timestamp(&items);
                    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
                    return Ok(build_payload(
                        "social.qiita",
                        "qiita",
                        "qiita_structured_html",
                        &html_url,
                        started.elapsed().as_millis() as u64,
                        freshness,
                        cfg.wrap_untrusted,
                        collisions,
                        json!({
                            "mode": "article",
                            "item_id": item_id,
                            "target": raw,
                            "extraction_source": src,
                        }),
                        &items,
                    ));
                }
            }
        }
    }

    if tag.is_some() || user.is_some() {
        let feed_url = if let Some(t) = tag {
            format!("{base}/tags/{}/feed", t.trim().trim_start_matches('#'))
        } else {
            format!(
                "{base}/{}/feed",
                user.unwrap_or_default().trim().trim_start_matches('@')
            )
        };
        let (final_url, xml) = fetch_checked(
            &client,
            &feed_url,
            "application/atom+xml, application/xml, text/xml",
            cfg.max_body_bytes,
        )
        .await?;
        validate_rss_or_atom_xml(&xml, "Qiita")?;
        let mut items = parse_rss_or_atom_feed(&xml, "qiita", limit);
        ensure_non_empty(
            &items,
            cfg.allow_empty,
            "Qiita feed",
            "Verify the tag/user has published articles or pass --allow-empty to return exit 0",
        )?;
        let freshness = freshest_timestamp(&items);
        let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
        return Ok(build_payload(
            "social.qiita",
            "qiita",
            "qiita_atom",
            &final_url,
            started.elapsed().as_millis() as u64,
            freshness,
            cfg.wrap_untrusted,
            collisions,
            json!({ "tag": tag, "user": user }),
            &items,
        ));
    }

    let mut url = Url::parse(&format!("{base}/api/v2/items")).map_err(|e| {
        typed_error(
            "invalid_request",
            format!("Invalid Qiita URL: {e}"),
            "Check --base-url",
        )
    })?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("per_page", &limit.clamp(1, 100).to_string());
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            pairs.append_pair("query", q);
        }
    }
    let (final_url, body) = fetch_checked(
        &client,
        url.as_str(),
        "application/json",
        cfg.max_body_bytes,
    )
    .await?;
    let mut items = parse_qiita_items_json(&body, limit)?;
    ensure_non_empty(
        &items,
        cfg.allow_empty,
        "Qiita API",
        "Broaden your query or pass --allow-empty to return exit 0",
    )?;
    let freshness = freshest_timestamp(&items);
    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
    Ok(build_payload(
        "social.qiita",
        "qiita",
        "qiita_api",
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({ "query": query }),
        &items,
    ))
}

pub(super) async fn run_substack(
    cfg: &SocialConfig,
    publication: &str,
    limit: usize,
) -> Result<Value, String> {
    let started = Instant::now();
    let trimmed = publication.trim();
    let override_base = cfg
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_owned())
        .or_else(|| env_non_empty(SUBSTACK_BASE_ENV).map(|s| s.trim_end_matches('/').to_owned()));

    let feed_url = if let Some(base) = override_base {
        format!("{base}/feed")
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let t = trimmed.trim_end_matches('/');
        if t.ends_with("/feed") || t.ends_with(".xml") {
            t.to_owned()
        } else {
            format!("{t}/feed")
        }
    } else {
        let slug = trimmed.trim_start_matches('@');
        format!("https://{slug}.substack.com/feed")
    };

    let client = build_http_client(cfg.timeout, cfg.direct)?;
    let (final_url, xml) = fetch_checked(
        &client,
        &feed_url,
        "application/rss+xml, application/xml, text/xml",
        cfg.max_body_bytes,
    )
    .await?;

    validate_rss_or_atom_xml(&xml, "Substack")?;
    let mut items = parse_rss_or_atom_feed(&xml, "substack", limit);
    ensure_non_empty(
        &items,
        cfg.allow_empty,
        "Substack feed",
        "Verify the publication slug/URL or pass --allow-empty to return exit 0",
    )?;
    let freshness = freshest_timestamp(&items);
    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
    Ok(build_payload(
        "social.substack",
        "substack",
        "substack_rss",
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({ "publication": trimmed }),
        &items,
    ))
}
