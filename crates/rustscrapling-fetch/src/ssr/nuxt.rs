//! Nuxt 3 devalue tables.

use super::*;

/// Returns `true` when `table` resembles a Nuxt 3 `devalue`-serialized flat
/// indexed payload array (`[["ShallowReactive", 1], {"data": 2, ...}, ...]`).
pub(super) fn looks_like_nuxt3_devalue_table(table: &[Value]) -> bool {
    let Some(first) = table.first() else {
        return false;
    };
    match first {
        Value::Array(items) => {
            items.len() >= 2
                && items[0].as_str().is_some_and(|tag| {
                    matches!(
                        tag,
                        "ShallowReactive"
                            | "Reactive"
                            | "Ref"
                            | "ShallowRef"
                            | "EmptyRef"
                            | "EmptyShallowRef"
                    )
                })
                && items[1]
                    .as_u64()
                    .is_some_and(|idx| (idx as usize) < table.len())
        }
        Value::Object(map) => map.values().any(|v| {
            v.as_u64()
                .is_some_and(|idx| idx > 0 && (idx as usize) < table.len())
        }),
        _ => false,
    }
}

fn is_nuxt3_devalue_skip_tag(tag: &str) -> bool {
    matches!(
        tag,
        "Date"
            | "RegExp"
            | "BigInt"
            | "URL"
            | "URLSearchParams"
            | "Undefined"
            | "Null"
            | "NaN"
            | "Infinity"
            | "-Infinity"
            | "NuxtError"
    )
}

#[inline]
fn resolve_nuxt3_str<'a>(table: &'a [Value], v: &'a Value) -> Option<&'a str> {
    match v {
        Value::String(s) => Some(s.as_str()),
        Value::Number(n) => {
            let idx = n.as_u64()? as usize;
            table.get(idx).and_then(Value::as_str)
        }
        _ => None,
    }
}

/// Dereference and walk a Nuxt 3 `<script id="__NUXT_DATA__">` `devalue` flat
/// index array cleanly with strict cycle, depth, and step DoS bounds.
pub(super) fn walk_nuxt3_devalue_array(table: &[Value], acc: &mut ExtractedBlocks) {
    let capped_len = table.len().min(MAX_NUXT_TABLE_LEN);
    let table = &table[..capped_len];
    if table.is_empty() {
        return;
    }
    let mut visited_containers = vec![false; capped_len];
    let mut steps = 0usize;
    walk_nuxt3_index(
        table,
        0,
        None,
        false,
        0,
        &mut visited_containers,
        &mut steps,
        acc,
    );

    // Fallback bounded linear scan if a non-standard flat array had no root
    // object/reactive wrapper at index 0.
    if acc.blocks.is_empty() {
        for entry in table.iter().take(4096) {
            if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
                break;
            }
            if let Value::String(s) = entry {
                acc.push_block(s, false);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_nuxt3_index(
    table: &[Value],
    idx: usize,
    key: Option<&str>,
    preferred_key: bool,
    depth: usize,
    visited_containers: &mut [bool],
    steps: &mut usize,
    acc: &mut ExtractedBlocks,
) {
    if idx >= table.len()
        || depth > MAX_SSR_JSON_DEPTH
        || *steps >= MAX_NUXT_STEPS
        || acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS
    {
        return;
    }
    *steps += 1;
    let node = &table[idx];
    if matches!(node, Value::Array(_) | Value::Object(_)) {
        if visited_containers[idx] {
            return;
        }
        visited_containers[idx] = true;
    }
    walk_nuxt3_value(
        table,
        node,
        key,
        preferred_key,
        depth,
        visited_containers,
        steps,
        acc,
    );
}

fn collect_nuxt3_inline_text(
    table: &[Value],
    value: &Value,
    depth: usize,
    steps: &mut usize,
    out: &mut String,
) -> bool {
    if depth > 8 || *steps >= MAX_NUXT_STEPS || out.len() > 8192 {
        return false;
    }
    *steps += 1;
    match value {
        Value::String(s) => {
            out.push_str(s);
            true
        }
        Value::Number(n) => {
            if let Some(idx) = n.as_u64().map(|u| u as usize) {
                if let Some(target) = table.get(idx) {
                    return collect_nuxt3_inline_text(table, target, depth + 1, steps, out);
                }
            }
            true
        }
        Value::Array(items) => {
            // Unwrap devalue reactive wrapper or compact minimark inline element.
            if let Some(first_str) = items.first().and_then(|v| resolve_nuxt3_str(table, v)) {
                if matches!(
                    first_str,
                    "ShallowReactive" | "Reactive" | "Ref" | "ShallowRef"
                ) && items.len() >= 2
                {
                    return collect_nuxt3_inline_text(table, &items[1], depth + 1, steps, out);
                }
                if is_rsc_skip_tag(first_str) {
                    return true;
                }
                if is_rsc_inline_tag(first_str) && items.len() >= 3 {
                    for child in &items[2..] {
                        if !collect_nuxt3_inline_text(table, child, depth + 1, steps, out) {
                            return false;
                        }
                    }
                    return true;
                }
            }
            for item in items {
                if !collect_nuxt3_inline_text(table, item, depth + 1, steps, out) {
                    return false;
                }
            }
            true
        }
        Value::Object(map) => {
            // Nuxt Content MDC text node: `{"type": "text", "value": ...}`
            if let Some(ty) = map.get("type").and_then(|v| resolve_nuxt3_str(table, v)) {
                if ty.eq_ignore_ascii_case("text") {
                    if let Some(val) = map.get("value").and_then(|v| resolve_nuxt3_str(table, v)) {
                        out.push_str(val);
                    }
                    return true;
                }
                if ty.eq_ignore_ascii_case("element") {
                    let tag = map
                        .get("tag")
                        .and_then(|v| resolve_nuxt3_str(table, v))
                        .unwrap_or("");
                    if is_rsc_skip_tag(tag) {
                        return true;
                    }
                    if !is_rsc_inline_tag(tag) {
                        return false;
                    }
                    if let Some(children) = map.get("children") {
                        return collect_nuxt3_inline_text(table, children, depth + 1, steps, out);
                    }
                    return true;
                }
            }
            false
        }
        Value::Null | Value::Bool(_) => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_nuxt3_value(
    table: &[Value],
    value: &Value,
    key: Option<&str>,
    preferred_key: bool,
    depth: usize,
    visited_containers: &mut [bool],
    steps: &mut usize,
    acc: &mut ExtractedBlocks,
) {
    if depth > MAX_SSR_JSON_DEPTH
        || *steps >= MAX_NUXT_STEPS
        || acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS
    {
        return;
    }
    match value {
        Value::Number(n) => {
            // In Nuxt 3 `devalue` arrays, non-negative integers inside objects
            // and arrays reference another slot in `table`.
            if let Some(idx) = n.as_u64().map(|u| u as usize) {
                if idx < table.len() {
                    walk_nuxt3_index(
                        table,
                        idx,
                        key,
                        preferred_key,
                        depth + 1,
                        visited_containers,
                        steps,
                        acc,
                    );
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
                acc.push_block(s, preferred_key || is_content_key(k));
            } else {
                acc.push_block(s, preferred_key);
            }
        }
        Value::Array(items) => {
            if let Some(tag) = items.first().and_then(|v| resolve_nuxt3_str(table, v)) {
                // Tagged `devalue` wrappers
                if matches!(
                    tag,
                    "ShallowReactive"
                        | "Reactive"
                        | "Ref"
                        | "ShallowRef"
                        | "EmptyRef"
                        | "EmptyShallowRef"
                ) {
                    if let Some(inner) = items.get(1) {
                        walk_nuxt3_value(
                            table,
                            inner,
                            key,
                            preferred_key,
                            depth + 1,
                            visited_containers,
                            steps,
                            acc,
                        );
                    }
                    return;
                }
                if is_nuxt3_devalue_skip_tag(tag) {
                    return;
                }
                if tag == "Set" {
                    for item in items.iter().skip(1) {
                        walk_nuxt3_value(
                            table,
                            item,
                            key,
                            preferred_key,
                            depth + 1,
                            visited_containers,
                            steps,
                            acc,
                        );
                    }
                    return;
                }
                if tag == "Map" {
                    let mut i = 1usize;
                    while i + 1 < items.len() {
                        let k_str = resolve_nuxt3_str(table, &items[i]);
                        if k_str.is_none_or(|k| !is_noise_key(k)) {
                            let pref = k_str.is_some_and(is_content_key);
                            walk_nuxt3_value(
                                table,
                                &items[i + 1],
                                k_str,
                                pref,
                                depth + 1,
                                visited_containers,
                                steps,
                                acc,
                            );
                        }
                        i += 2;
                    }
                    return;
                }
                // Compact Nuxt Content minimark AST: `["h2", {...props}, ...children]`
                if items.len() >= 3
                    && (is_rsc_skip_tag(tag)
                        || heading_level_for_tag(tag).is_some()
                        || tag.eq_ignore_ascii_case("p")
                        || tag.eq_ignore_ascii_case("li"))
                {
                    if is_rsc_skip_tag(tag) {
                        return;
                    }
                    if let Some(level) = heading_level_for_tag(tag) {
                        let mut text = String::new();
                        let mut all_inline = true;
                        for child in &items[2..] {
                            if !collect_nuxt3_inline_text(table, child, 0, steps, &mut text) {
                                all_inline = false;
                                break;
                            }
                        }
                        if all_inline && !text.is_empty() {
                            if level == 1 && acc.title.is_none() {
                                acc.consider_title(&text);
                            } else {
                                acc.push_heading(&text, level.max(2));
                            }
                            return;
                        }
                    }
                    if tag.eq_ignore_ascii_case("p") || tag.eq_ignore_ascii_case("li") {
                        let mut text = String::new();
                        let mut all_inline = true;
                        for child in &items[2..] {
                            if !collect_nuxt3_inline_text(table, child, 0, steps, &mut text) {
                                all_inline = false;
                                break;
                            }
                        }
                        if all_inline && !text.is_empty() {
                            acc.push_block(&text, true);
                            return;
                        }
                    }
                }
            }
            for item in items {
                walk_nuxt3_value(
                    table,
                    item,
                    key,
                    preferred_key,
                    depth + 1,
                    visited_containers,
                    steps,
                    acc,
                );
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS || *steps >= MAX_NUXT_STEPS {
                    break;
                }
            }
        }
        Value::Object(map) => {
            // Nuxt Content MDC element / text AST handling
            if let Some(tag) = map.get("tag").and_then(|v| resolve_nuxt3_str(table, v)) {
                if is_rsc_skip_tag(tag) {
                    return;
                }
                if let Some(level) = heading_level_for_tag(tag) {
                    if let Some(children) = map.get("children") {
                        let mut text = String::new();
                        if collect_nuxt3_inline_text(table, children, 0, steps, &mut text)
                            && !text.is_empty()
                        {
                            if level == 1 && acc.title.is_none() {
                                acc.consider_title(&text);
                            } else {
                                acc.push_heading(&text, level.max(2));
                            }
                            return;
                        }
                    }
                }
                if tag.eq_ignore_ascii_case("p")
                    || tag.eq_ignore_ascii_case("li")
                    || tag.eq_ignore_ascii_case("blockquote")
                {
                    if let Some(children) = map.get("children") {
                        let mut text = String::new();
                        if collect_nuxt3_inline_text(table, children, 0, steps, &mut text)
                            && !text.is_empty()
                        {
                            acc.push_block(&text, true);
                            return;
                        }
                    }
                }
            }
            if map
                .get("type")
                .and_then(|v| resolve_nuxt3_str(table, v))
                .is_some_and(|t| t.eq_ignore_ascii_case("text"))
            {
                if let Some(val) = map.get("value").and_then(|v| resolve_nuxt3_str(table, v)) {
                    acc.push_block(val, true);
                }
                return;
            }

            // 1. Resolve title keys first so `<h1>` is populated reliably.
            for (k, v) in map {
                if is_title_key(k) {
                    if let Some(s) = resolve_nuxt3_str(table, v) {
                        acc.consider_title(s);
                    }
                }
            }
            // 2. Walk `data` ahead of `state` / config metadata.
            if let Some(data_val) = map.get("data") {
                walk_nuxt3_value(
                    table,
                    data_val,
                    Some("data"),
                    false,
                    depth + 1,
                    visited_containers,
                    steps,
                    acc,
                );
            }
            // 3. Walk remaining non-noise keys.
            for (k, v) in map {
                if k == "data" || is_noise_key(k) {
                    continue;
                }
                let pref = is_content_key(k) || k.eq_ignore_ascii_case("children");
                walk_nuxt3_value(
                    table,
                    v,
                    Some(k),
                    pref,
                    depth + 1,
                    visited_containers,
                    steps,
                    acc,
                );
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS || *steps >= MAX_NUXT_STEPS {
                    break;
                }
            }
        }
        Value::Null | Value::Bool(_) => {}
    }
}
