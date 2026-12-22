//! SvelteKit, VitePress and Astro payloads.

use super::*;

/// Walk SvelteKit bootstrap route node arrays (`[{"type":"data","data":{...}}, ...]`)
/// and `data-sveltekit-fetched` payloads, prioritizing leaf route nodes ahead of
/// root layouts so the page title and body take precedence.
pub(super) fn walk_sveltekit_value(value: &Value, acc: &mut ExtractedBlocks) {
    if let Value::Array(items) = value {
        let looks_like_route_nodes = items.iter().any(|item| {
            item.as_object().is_some_and(|m| {
                m.get("type").and_then(Value::as_str) == Some("data") && m.contains_key("data")
            })
        });
        if looks_like_route_nodes {
            for item in items.iter().rev() {
                if let Some(data_val) = item.as_object().and_then(|m| m.get("data")) {
                    walk_value(data_val, None, 0, acc);
                }
            }
            return;
        }
    }
    walk_value(value, None, 0, acc);
}

/// Walk VitePress / VuePress hydration payloads (`__VP_PAGE_DATA__`,
/// `__VP_SITE_DATA__`, `__VUEPRESS_SSR_CONTEXT__`, etc.), extracting
/// `frontmatter`, `headers` (as semantic headings), and primary prose while
/// skipping navigation/sidebar config noise.
pub(super) fn walk_vitepress_value(value: &Value, depth: usize, acc: &mut ExtractedBlocks) {
    if depth > MAX_SSR_JSON_DEPTH || acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
        return;
    }
    let Value::Object(map) = value else {
        walk_value(value, None, depth, acc);
        return;
    };

    // Unwrap nested `pageData` / `page` containers first when present.
    for container_key in ["pageData", "page", "siteData"] {
        if let Some(nested) = map.get(container_key) {
            if nested.is_object() {
                walk_vitepress_value(nested, depth + 1, acc);
            }
        }
    }

    // 1. Page title & frontmatter title/description.
    if let Some(Value::String(t)) = map.get("title") {
        acc.consider_title(t);
    }
    if let Some(Value::Object(fm)) = map.get("frontmatter") {
        for k in ["title", "headline", "name"] {
            if let Some(Value::String(s)) = fm.get(k) {
                acc.consider_title(s);
            }
        }
        for k in ["description", "abstract", "summary", "excerpt", "lead"] {
            if let Some(Value::String(s)) = fm.get(k) {
                acc.push_block(s, true);
            }
        }
    }
    if let Some(Value::String(desc)) = map.get("description") {
        acc.push_block(desc, true);
    }

    // 2. Primary content fields before headers/auxiliary metadata.
    for content_key in [
        "content",
        "html",
        "body",
        "markdown",
        "excerpt",
        "articleBody",
    ] {
        if let Some(v) = map.get(content_key) {
            walk_value(v, Some(content_key), depth + 1, acc);
        }
    }

    // 3. Structured VitePress/VuePress `headers: [{ level, title, children }]`.
    if let Some(Value::Array(headers)) = map.get("headers") {
        walk_vitepress_headers(headers, 0, acc);
    }

    // 4. Remaining non-noise keys (skipping themeConfig/sidebar/nav/locales).
    for (k, v) in map {
        if matches!(
            k.as_str(),
            "pageData"
                | "page"
                | "siteData"
                | "title"
                | "frontmatter"
                | "description"
                | "content"
                | "html"
                | "body"
                | "markdown"
                | "excerpt"
                | "articleBody"
                | "headers"
                | "themeConfig"
                | "sidebar"
                | "nav"
                | "head"
                | "relativePath"
                | "filePath"
                | "lastUpdated"
                | "base"
                | "appearance"
                | "cleanUrls"
        ) || is_noise_key(k)
        {
            continue;
        }
        walk_value(v, Some(k), depth + 1, acc);
    }
}

fn walk_vitepress_headers(headers: &[Value], depth: usize, acc: &mut ExtractedBlocks) {
    if depth > 6 || acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
        return;
    }
    for h in headers {
        let Some(obj) = h.as_object() else {
            continue;
        };
        let level = obj
            .get("level")
            .and_then(Value::as_u64)
            .map_or(2u8, |l| (l as u8).clamp(2, 6));
        if let Some(title) = obj.get("title").and_then(Value::as_str) {
            acc.push_heading(title, level);
        }
        if let Some(Value::Array(children)) = obj.get("children") {
            walk_vitepress_headers(children, depth + 1, acc);
        }
    }
}

/// Extract prose from Astro `<astro-island ... props="{&quot;...&quot;:[0,&quot;...&quot;]}">`
/// hydration elements in a single zero-DOM scan.
pub(super) fn extract_astro_island_hydration(
    html: &str,
    page_url: &str,
) -> Option<SsrHydrationResult> {
    let bytes = html.as_bytes();
    let mut acc = ExtractedBlocks::new();
    let mut captured: Vec<Value> = Vec::new();
    let mut pos = 0usize;
    let mut islands = 0usize;

    while pos < bytes.len() && islands < 32 && acc.blocks.len() < MAX_SSR_TEXT_BLOCKS {
        let Some(rel) = find_ascii_ci(&bytes[pos..], b"<astro-island") else {
            break;
        };
        pos += rel + b"<astro-island".len();
        let Some(tag_end_rel) = find_tag_close(&bytes[pos..]) else {
            break;
        };
        let attrs = &html[pos..pos + tag_end_rel];
        pos += tag_end_rel + 1;
        islands += 1;

        let mut props_raw: Option<&str> = None;
        for_each_html_attr(attrs, |k, v| {
            if k.eq_ignore_ascii_case("props") {
                props_raw = v;
            }
        });
        let Some(raw) = props_raw else {
            continue;
        };
        if raw.is_empty() || raw.len() > MAX_SSR_SCRIPT_BYTES {
            continue;
        }
        let decoded = decode_html_entities_basic(raw);
        if let Ok(value) = serde_json::from_str::<Value>(&decoded) {
            walk_astro_value(&value, None, 0, &mut acc);
            if captured.len() < 16 {
                captured.push(value);
            }
        }
    }

    if acc.blocks.is_empty() {
        return None;
    }
    let raw_json = if captured.len() == 1 {
        serde_json::to_string(&captured[0]).unwrap_or_default()
    } else {
        serde_json::to_string(&captured).unwrap_or_default()
    };
    finalize_hydration_result(SsrPayloadKind::InitialState, acc, &raw_json, page_url)
}

/// Walk Astro's encoded island props JSON (`[0, primitive/object]`, `[1, array]`).
fn walk_astro_value(value: &Value, key: Option<&str>, depth: usize, acc: &mut ExtractedBlocks) {
    if depth > MAX_SSR_JSON_DEPTH || acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
        return;
    }
    match value {
        Value::Array(items) => {
            if items.len() == 2 && items[0].as_u64().is_some_and(|tag| tag <= 1) {
                walk_astro_value(&items[1], key, depth + 1, acc);
                return;
            }
            for item in items {
                walk_astro_value(item, key, depth + 1, acc);
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
                    break;
                }
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if is_title_key(k) {
                    let s_opt = match v {
                        Value::String(s) => Some(s.as_str()),
                        Value::Array(pair) if pair.len() == 2 && pair[0].as_u64() == Some(0) => {
                            pair[1].as_str()
                        }
                        _ => None,
                    };
                    if let Some(s) = s_opt {
                        acc.consider_title(s);
                    }
                }
            }
            for (k, v) in map {
                if is_noise_key(k) {
                    continue;
                }
                walk_astro_value(v, Some(k), depth + 1, acc);
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
                    break;
                }
            }
        }
        Value::String(s) => {
            if let Some(k) = key {
                if is_noise_key(k) {
                    return;
                }
                if is_title_key(k) {
                    acc.consider_title(s);
                    return;
                }
                acc.push_block(s, is_content_key(k));
            } else {
                acc.push_block(s, false);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}
