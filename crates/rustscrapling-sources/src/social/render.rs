//! The payload and its Markdown and text forms.

use super::*;

// ---------------------------------------------------------------------------
// Unified Payload & Rendering (JSON / Markdown / Text)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn build_payload(
    command: &str,
    platform: &str,
    channel: &str,
    source_url: &str,
    elapsed_ms: u64,
    freshness: Option<String>,
    wrapped: bool,
    escaped_collisions: usize,
    meta: Value,
    items: &[SocialItem],
) -> Value {
    json!({
        "schema_version": 1,
        "command": command,
        "platform": platform,
        "channel": channel,
        "source_url": source_url,
        "elapsed_ms": elapsed_ms,
        "freshness": freshness,
        "count": items.len(),
        "untrusted_wrapping": {
            "wrapped": wrapped,
            "escaped_marker_collisions": escaped_collisions,
        },
        "meta": meta,
        "items": items.iter().map(SocialItem::to_json).collect::<Vec<Value>>(),
    })
}

pub fn render_markdown(payload: &Value) -> String {
    let platform = payload
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or("social");
    let channel = payload
        .get("channel")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let count = payload.get("count").and_then(Value::as_u64).unwrap_or(0);
    let source_url = payload
        .get("source_url")
        .and_then(Value::as_str)
        .unwrap_or("");

    let mut out = String::new();
    out.push_str(&format!("# Social Source: {platform}\n\n"));
    out.push_str(&format!("- **Channel**: `{channel}`\n"));
    out.push_str(&format!("- **Count**: {count}\n"));
    if !source_url.is_empty() {
        out.push_str(&format!("- **Source**: {source_url}\n"));
    }
    if let Some(bm_count) = payload
        .get("meta")
        .and_then(|m| m.get("bookmark_count"))
        .and_then(Value::as_u64)
    {
        let comment_count = payload
            .get("meta")
            .and_then(|m| m.get("comment_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        out.push_str(&format!(
            "- **Bookmarks**: {bm_count} (comments: {comment_count})\n"
        ));
    }
    out.push('\n');

    if let Some(items) = payload.get("items").and_then(Value::as_array) {
        if items.is_empty() {
            out.push_str("_No items returned._\n");
            return out;
        }
        for (idx, item) in items.iter().enumerate() {
            let author = item
                .get("author")
                .and_then(Value::as_str)
                .or_else(|| item.get("author_handle").and_then(Value::as_str))
                .unwrap_or("unknown");
            let ts = item.get("created_at").and_then(Value::as_str).unwrap_or("");
            let url = item.get("url").and_then(Value::as_str).unwrap_or("");

            if ts.is_empty() {
                out.push_str(&format!("## {}. {author}\n", idx + 1));
            } else {
                out.push_str(&format!("## {}. {author} ({ts})\n", idx + 1));
            }
            if !url.is_empty() {
                out.push_str(&format!("URL: {url}\n\n"));
            }
            if let Some(title) = item.get("title").and_then(Value::as_str) {
                if !title.is_empty() {
                    out.push_str(&format!("**Title:**\n{title}\n\n"));
                }
            }
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    out.push_str(text);
                    out.push_str("\n\n");
                }
            }
            if let Some(tags) = item.get("tags").and_then(Value::as_array) {
                let tag_list: Vec<&str> = tags.iter().filter_map(Value::as_str).collect();
                if !tag_list.is_empty() {
                    out.push_str(&format!("Tags: {}\n\n", tag_list.join(", ")));
                }
            }
            if let Some(media) = item.get("media").and_then(Value::as_array) {
                for m in media {
                    let m_url = m.get("url").and_then(Value::as_str).unwrap_or("");
                    let kind = m.get("kind").and_then(Value::as_str).unwrap_or("media");
                    if let Some(alt) = m.get("alt_text").and_then(Value::as_str) {
                        if !alt.is_empty() {
                            out.push_str(&format!("- [{kind}] {m_url} (alt: {alt})\n"));
                            continue;
                        }
                    }
                    if !m_url.is_empty() {
                        out.push_str(&format!("- [{kind}] {m_url}\n"));
                    }
                }
                if !media.is_empty() {
                    out.push('\n');
                }
            }
            if let Some(card) = item.get("card").and_then(Value::as_object) {
                let title = card.get("title").and_then(Value::as_str).unwrap_or("");
                let card_url = card.get("url").and_then(Value::as_str).unwrap_or("");
                if !title.is_empty() || !card_url.is_empty() {
                    out.push_str(&format!("> Card: {title} {card_url}\n\n"));
                }
            }
            if let Some(quote) = item.get("quote").and_then(Value::as_object) {
                let q_author = quote
                    .get("author_handle")
                    .or_else(|| quote.get("author"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let q_text = quote.get("text").and_then(Value::as_str).unwrap_or("");
                if !q_text.is_empty() {
                    out.push_str(&format!("> Quoted {q_author}: {q_text}\n\n"));
                }
            }
        }
    }
    out
}

pub fn render_text(payload: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(items) = payload.get("items").and_then(Value::as_array) {
        for item in items {
            let author = item
                .get("author_handle")
                .and_then(Value::as_str)
                .or_else(|| item.get("author").and_then(Value::as_str))
                .unwrap_or("unknown");
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            let text = item.get("text").and_then(Value::as_str).unwrap_or("");
            let url = item.get("url").and_then(Value::as_str).unwrap_or("");
            let mut block = format!("[{author}]");
            if !title.is_empty() {
                block.push('\n');
                block.push_str(title);
            }
            if !text.is_empty() {
                block.push('\n');
                block.push_str(text);
            }
            if !url.is_empty() {
                block.push('\n');
                block.push_str(url);
            }
            lines.push(block);
        }
    }
    lines.join("\n\n") + "\n"
}

pub(super) fn emit_output(cfg: &SocialConfig, payload: &Value) -> Result<(), String> {
    let rendered = match cfg.format {
        SocialOutputFormat::Json => {
            serde_json::to_string_pretty(payload).map_err(|e| format!("serializing JSON: {e}"))?
                + "\n"
        }
        SocialOutputFormat::Md => render_markdown(payload),
        SocialOutputFormat::Text => render_text(payload),
    };

    if let Some(path) = &cfg.out {
        std::fs::write(path, &rendered).map_err(|e| format!("writing {}: {e}", path.display()))?;
        let receipt = json!({
            "schema_version": 1,
            "command": payload.get("command").and_then(Value::as_str).unwrap_or("social"),
            "platform": payload.get("platform"),
            "channel": payload.get("channel"),
            "count": payload.get("count"),
            "elapsed_ms": payload.get("elapsed_ms"),
            "freshness": payload.get("freshness"),
            "saved_to": path.to_string_lossy(),
            "chars": rendered.chars().count(),
        });
        println!("{receipt}");
        return Ok(());
    }

    if let Some(limit) = cfg.max_chars {
        if rendered.chars().count() > limit {
            let truncated: String = rendered.chars().take(limit).collect();
            print!("{truncated}");
            if !truncated.ends_with('\n') {
                println!();
            }
            return Ok(());
        }
    }

    print!("{rendered}");
    Ok(())
}
