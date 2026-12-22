//! Telegram's public channel preview.

use super::*;

// ---------------------------------------------------------------------------
// 3. Telegram Public Channel (`t.me/s/<channel>`)
// ---------------------------------------------------------------------------

pub fn normalize_telegram_channel(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let candidate = if let Ok(url) = Url::parse(trimmed) {
        let segs: Vec<String> = url
            .path_segments()
            .map(|s| s.filter(|p| !p.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default();
        if segs.first().map(String::as_str) == Some("s") {
            segs.get(1).cloned().unwrap_or_default()
        } else {
            segs.first().cloned().unwrap_or_default()
        }
    } else {
        trimmed
            .trim_start_matches('@')
            .trim_start_matches("t.me/s/")
            .trim_start_matches("t.me/")
            .trim_end_matches('/')
            .to_owned()
    };
    let clean = candidate.trim_start_matches('@');
    if clean.is_empty() || !clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(typed_error(
            "invalid_request",
            format!("Invalid Telegram public channel '{raw}'"),
            "Pass a channel handle like `durov`, `@durov`, or `https://t.me/s/durov`",
        ));
    }
    Ok(clean.to_owned())
}

#[inline]
fn has_css_class(class_attr: &str, target: &str) -> bool {
    class_attr.split_ascii_whitespace().any(|c| c == target)
}

/// Find the byte index of the matching closing `</tag_name>` starting at `content_start`
/// (with initial nesting depth 1), returning `(inner_end, after_close_tag)`.
fn find_matching_html_end(html: &str, tag_name: &str, content_start: usize) -> (usize, usize) {
    let bytes = html.as_bytes();
    let tlen = tag_name.len();
    let mut depth = 1usize;
    let mut pos = content_start;

    while let Some(rel) = html[pos..].find('<') {
        let lt = pos + rel;
        let rest = &html[lt..];
        if let Some(after_comment) = rest.strip_prefix("<!--") {
            if let Some(end_rel) = after_comment.find("-->") {
                pos = lt + 4 + end_rel + 3;
                continue;
            }
            return (html.len(), html.len());
        }
        let Some(gt) = find_tag_close(html, lt + 1) else {
            return (html.len(), html.len());
        };
        let inside = &html[lt + 1..gt];
        let trimmed = inside.trim_start();
        let is_close = trimmed.starts_with('/');
        let name_part = if is_close {
            trimmed[1..].trim_start()
        } else {
            trimmed
        };
        if name_part.len() >= tlen
            && name_part.as_bytes()[..tlen].eq_ignore_ascii_case(tag_name.as_bytes())
            && (name_part.len() == tlen
                || matches!(
                    name_part.as_bytes()[tlen],
                    b' ' | b'\t' | b'\n' | b'\r' | b'/'
                ))
        {
            if is_close {
                depth -= 1;
                if depth == 0 {
                    return (lt, gt + 1);
                }
            } else if bytes[gt - 1] != b'/' {
                depth += 1;
            }
        }
        pos = gt + 1;
    }
    (html.len(), html.len())
}

pub fn parse_telegram_channel_html(html: &str, channel: &str, limit: usize) -> Vec<SocialItem> {
    if limit == 0 || !html.contains("tgme_widget_message") {
        return Vec::new();
    }

    // Pass 1: locate all `.tgme_widget_message` element spans without building a DOM.
    let mut msg_spans: Vec<(&str, &str)> = Vec::new();
    let bytes = html.as_bytes();
    let mut scan = 0usize;
    while let Some(rel) = html[scan..].find("tgme_widget_message") {
        let hit = scan + rel;
        let after_hit = hit + "tgme_widget_message".len();
        let before_ok =
            hit > 0 && matches!(bytes[hit - 1], b'"' | b'\'' | b' ' | b'\t' | b'\n' | b'\r');
        let after_ok = after_hit < bytes.len()
            && matches!(
                bytes[after_hit],
                b'"' | b'\'' | b' ' | b'\t' | b'\n' | b'\r'
            );
        if !before_ok || !after_ok {
            scan = after_hit;
            continue;
        }
        let Some(lt) = html[..hit].rfind('<') else {
            scan = after_hit;
            continue;
        };
        let Some(gt) = find_tag_close(html, lt + 1) else {
            break;
        };
        if gt < hit {
            scan = after_hit;
            continue;
        }
        let open_inside = &html[lt + 1..gt];
        let trimmed = open_inside.trim_start();
        if trimmed.starts_with('/') || trimmed.starts_with('!') {
            scan = gt + 1;
            continue;
        }
        let name_end = trimmed
            .as_bytes()
            .iter()
            .position(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'/'))
            .unwrap_or(trimmed.len());
        let tag_name = &trimmed[..name_end];
        let attrs = &trimmed[name_end..];
        if !extract_xml_attr_raw(attrs, "class")
            .is_some_and(|c| has_css_class(c, "tgme_widget_message"))
        {
            scan = gt + 1;
            continue;
        }
        let content_start = gt + 1;
        let (inner_end, after_close) = if bytes[gt - 1] == b'/' {
            (content_start, content_start)
        } else {
            find_matching_html_end(html, tag_name, content_start)
        };
        msg_spans.push((attrs, &html[content_start..inner_end]));
        scan = after_close;
    }

    if msg_spans.is_empty() {
        return Vec::new();
    }

    // Telegram renders oldest->newest in DOM; iterate newest->oldest and stop at `limit`.
    let author_handle = format!("@{channel}");
    let mut items = Vec::with_capacity(limit.min(msg_spans.len()));

    for (idx, (msg_attrs, inner)) in msg_spans.iter().enumerate().rev() {
        if items.len() >= limit {
            break;
        }
        let data_post = extract_xml_attr_raw(msg_attrs, "data-post")
            .map(decode_xml_entities)
            .unwrap_or_default();

        let mut post_url: Option<String> = None;
        let mut author: Option<String> = None;
        let mut text: Option<String> = None;
        let mut created_at: Option<String> = None;
        let mut views: Option<String> = None;
        let mut links: Vec<String> = Vec::new();

        let inner_bytes = inner.as_bytes();
        let mut pos = 0usize;
        while let Some(rel) = inner[pos..].find('<') {
            let lt = pos + rel;
            let rest = &inner[lt..];
            if let Some(after_comment) = rest.strip_prefix("<!--") {
                if let Some(end_rel) = after_comment.find("-->") {
                    pos = lt + 4 + end_rel + 3;
                    continue;
                }
                break;
            }
            let Some(gt) = find_tag_close(inner, lt + 1) else {
                break;
            };
            let inside = &inner[lt + 1..gt];
            let trimmed = inside.trim_start();
            if trimmed.starts_with('/') || trimmed.starts_with('!') {
                pos = gt + 1;
                continue;
            }
            let name_end = trimmed
                .as_bytes()
                .iter()
                .position(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'/'))
                .unwrap_or(trimmed.len());
            let tag_name = &trimmed[..name_end];
            let attrs = &trimmed[name_end..];
            let self_closing = inner_bytes[gt - 1] == b'/';

            if created_at.is_none() && tag_name.eq_ignore_ascii_case("time") {
                if let Some(dt) = extract_xml_attr_raw(attrs, "datetime") {
                    created_at = Some(decode_xml_entities(dt));
                }
                pos = gt + 1;
                continue;
            }

            if let Some(class_val) = extract_xml_attr_raw(attrs, "class") {
                if post_url.is_none()
                    && tag_name.eq_ignore_ascii_case("a")
                    && has_css_class(class_val, "tgme_widget_message_date")
                {
                    if let Some(href) = extract_xml_attr_raw(attrs, "href") {
                        post_url = Some(decode_xml_entities(href));
                    }
                    pos = gt + 1;
                    continue;
                }
                if author.is_none()
                    && !self_closing
                    && has_css_class(class_val, "tgme_widget_message_owner_name")
                {
                    let (end_pos, after_close) = find_matching_html_end(inner, tag_name, gt + 1);
                    let extracted = html_fragment_to_text_impl(&inner[gt + 1..end_pos], None);
                    if !extracted.is_empty() {
                        author = Some(extracted);
                    }
                    pos = after_close;
                    continue;
                }
                if text.is_none()
                    && !self_closing
                    && has_css_class(class_val, "tgme_widget_message_text")
                {
                    let (end_pos, after_close) = find_matching_html_end(inner, tag_name, gt + 1);
                    let extracted =
                        html_fragment_to_text_impl(&inner[gt + 1..end_pos], Some(&mut links));
                    text = Some(extracted);
                    pos = after_close;
                    continue;
                }
                if views.is_none()
                    && !self_closing
                    && has_css_class(class_val, "tgme_widget_message_views")
                {
                    let (end_pos, after_close) = find_matching_html_end(inner, tag_name, gt + 1);
                    let extracted = html_fragment_to_text_impl(&inner[gt + 1..end_pos], None);
                    if !extracted.is_empty() {
                        views = Some(extracted);
                    }
                    pos = after_close;
                    continue;
                }
            }
            pos = gt + 1;
        }

        let text = text.unwrap_or_default();
        if text.is_empty() && data_post.is_empty() {
            continue;
        }

        let post_url = post_url.unwrap_or_else(|| {
            if !data_post.is_empty() {
                format!("https://t.me/{data_post}")
            } else {
                format!("https://t.me/s/{channel}")
            }
        });

        let mut metrics = BTreeMap::new();
        if let Some(v) = views {
            metrics.insert("views".to_owned(), Value::String(v));
        }

        items.push(SocialItem {
            id: if data_post.is_empty() {
                format!("{channel}/{}", idx + 1)
            } else {
                data_post
            },
            platform: "telegram".to_owned(),
            url: post_url,
            author,
            author_handle: Some(author_handle.clone()),
            title: None,
            text,
            created_at,
            tags: Vec::new(),
            metrics,
            links,
            ..Default::default()
        });
    }

    items
}

pub(super) async fn run_telegram(
    cfg: &SocialConfig,
    channel: &str,
    limit: usize,
    before: Option<u64>,
) -> Result<Value, String> {
    let started = Instant::now();
    let clean_channel = normalize_telegram_channel(channel)?;
    let base = resolve_base_url(
        cfg.base_url.as_deref(),
        TELEGRAM_BASE_ENV,
        DEFAULT_TELEGRAM_BASE,
    );
    let mut url = Url::parse(&format!("{base}/s/{clean_channel}")).map_err(|e| {
        typed_error(
            "invalid_request",
            format!("Invalid Telegram URL: {e}"),
            "Check --base-url",
        )
    })?;
    if let Some(before_id) = before {
        url.query_pairs_mut()
            .append_pair("before", &before_id.to_string());
    }

    let client = build_http_client(cfg.timeout, cfg.direct)?;
    let (final_url, html) = fetch_checked(
        &client,
        url.as_str(),
        "text/html,application/xhtml+xml",
        cfg.max_body_bytes,
    )
    .await?;

    let mut items = parse_telegram_channel_html(&html, &clean_channel, limit);
    ensure_non_empty(
        &items,
        cfg.allow_empty,
        "Telegram channel",
        "Verify the channel is public and has posts, or pass --allow-empty to return exit 0",
    )?;
    let freshness = freshest_timestamp(&items);
    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
    Ok(build_payload(
        "social.telegram",
        "telegram",
        "telegram_web_preview",
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({ "channel": clean_channel, "before": before }),
        &items,
    ))
}
