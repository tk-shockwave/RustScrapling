//! React Server Components flight streams.

use super::*;

/// Collect unescaped React Server Components flight stream chunks from
/// `self.__next_f.push([1,"..."])` calls within `script_body`, enforcing strict
/// DoS bounds (`MAX_RSC_PUSH_CALLS`, `MAX_RSC_FLIGHT_BYTES`).
pub(super) fn collect_rsc_flight_chunks(
    script_body: &str,
    out: &mut String,
    push_count: &mut usize,
) {
    let bytes = script_body.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() && *push_count < MAX_RSC_PUSH_CALLS && out.len() < MAX_RSC_FLIGHT_BYTES
    {
        let Some(rel) = find_ascii_ci(&bytes[pos..], b"__next_f") else {
            break;
        };
        let after_marker = pos + rel + b"__next_f".len();
        let search_end = (after_marker + 64).min(bytes.len());
        let Some(push_rel) = find_ascii_ci(&bytes[after_marker..search_end], b".push") else {
            pos = after_marker;
            continue;
        };
        let mut cursor = after_marker + push_rel + b".push".len();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'(') {
            pos = cursor;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'[') {
            pos = cursor;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        // Only channel `1` carries RSC flight data chunks (`[1, "..."]`).
        if bytes.get(cursor) != Some(&b'1') {
            pos = cursor;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b',') {
            pos = cursor;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let remaining_cap = MAX_RSC_FLIGHT_BYTES.saturating_sub(out.len());
        if let Some((chunk, consumed)) =
            extract_js_string_literal_bounded(&script_body[cursor..], remaining_cap)
        {
            out.push_str(&chunk);
            *push_count += 1;
            pos = cursor + consumed;
        } else {
            pos = cursor.saturating_add(1);
        }
    }
}

pub(super) fn build_rsc_hydration_result(
    stream: &str,
    page_url: &str,
) -> Option<SsrHydrationResult> {
    let mut acc = ExtractedBlocks::new();
    let mut captured_values: Vec<Value> = Vec::new();
    parse_rsc_flight_stream(stream, &mut acc, &mut captured_values);

    let raw_json = if captured_values.is_empty() {
        let block_texts: Vec<&str> = acc.blocks.iter().map(|b| b.text.as_str()).collect();
        serde_json::json!({
            "kind": "next_flight",
            "title": acc.title,
            "blocks": block_texts,
        })
        .to_string()
    } else if captured_values.len() == 1 {
        serde_json::to_string(&captured_values[0]).unwrap_or_default()
    } else {
        serde_json::to_string(&captured_values).unwrap_or_default()
    };

    finalize_hydration_result(SsrPayloadKind::NextFlight, acc, &raw_json, page_url)
}

fn parse_rsc_flight_stream(
    stream: &str,
    acc: &mut ExtractedBlocks,
    captured_values: &mut Vec<Value>,
) {
    let bytes = stream.as_bytes();
    let mut pos = 0usize;
    let mut records = 0usize;

    while pos < bytes.len() && records < MAX_RSC_LINES && acc.blocks.len() < MAX_SSR_TEXT_BLOCKS {
        while pos < bytes.len() && matches!(bytes[pos], b'\n' | b'\r' | b' ' | b'\t') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        records += 1;

        // Check for `<hex_id>:` prefix within the first 16 bytes of the record.
        let colon_limit = (pos + 16).min(bytes.len());
        let colon_pos = bytes[pos..colon_limit]
            .iter()
            .position(|&b| b == b':')
            .map(|rel| pos + rel);

        let payload_start = if let Some(cpos) = colon_pos {
            if cpos > pos && bytes[pos..cpos].iter().all(|b| b.is_ascii_hexdigit()) {
                cpos + 1
            } else {
                pos
            }
        } else {
            pos
        };

        if payload_start >= bytes.len() {
            break;
        }

        match bytes[payload_start] {
            // Raw UTF-8 text chunk: `<id>:T<hex_len>,<payload>`
            b'T' => {
                let len_start = payload_start + 1;
                let comma_limit = (len_start + 16).min(bytes.len());
                if let Some(comma_rel) = bytes[len_start..comma_limit]
                    .iter()
                    .position(|&b| b == b',')
                {
                    let hex_str = &stream[len_start..len_start + comma_rel];
                    let text_start = len_start + comma_rel + 1;
                    if let Ok(byte_len) = usize::from_str_radix(hex_str, 16) {
                        let mut text_end = text_start.saturating_add(byte_len).min(bytes.len());
                        while text_end > text_start && !stream.is_char_boundary(text_end) {
                            text_end -= 1;
                        }
                        if text_end > text_start {
                            acc.push_block(&stream[text_start..text_end], true);
                        }
                        pos = text_end;
                        continue;
                    }
                }
                pos = skip_to_next_newline(bytes, payload_start);
            }
            // Client module imports, preload hints, errors, debug rows -> skip.
            b'I' | b'H' | b'E' | b'D' | b'W' | b'S' | b'M' => {
                pos = skip_to_next_newline(bytes, payload_start);
            }
            // JSON payload (React element tree or serialized props/data).
            b'[' | b'{' | b'"' => {
                let line_end = bytes[payload_start..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |rel| payload_start + rel);
                let line = stream[payload_start..line_end].trim_end_matches('\r');
                if let Ok(value) = serde_json::from_str::<Value>(line) {
                    walk_rsc_value(&value, None, 0, acc);
                    if captured_values.len() < 64 {
                        captured_values.push(value);
                    }
                }
                pos = (line_end + 1).min(bytes.len());
            }
            _ => {
                pos = skip_to_next_newline(bytes, payload_start);
            }
        }
    }
}

#[inline]
fn skip_to_next_newline(bytes: &[u8], start: usize) -> usize {
    match bytes[start..].iter().position(|&b| b == b'\n') {
        Some(rel) => start + rel + 1,
        None => bytes.len(),
    }
}

pub(super) fn is_rsc_skip_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "script"
            | "style"
            | "svg"
            | "path"
            | "link"
            | "meta"
            | "noscript"
            | "template"
            | "iframe"
            | "head"
    )
}

fn is_rsc_reference_token(s: &str) -> bool {
    let trimmed = s.trim();
    if !trimmed.starts_with('$') {
        return false;
    }
    trimmed.len() <= 32 && !trimmed.contains(' ')
}

pub(super) fn is_rsc_inline_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "span"
            | "strong"
            | "em"
            | "b"
            | "i"
            | "u"
            | "a"
            | "code"
            | "mark"
            | "small"
            | "sub"
            | "sup"
            | "abbr"
            | "time"
            | "kbd"
    )
}

pub(super) fn heading_level_for_tag(tag: &str) -> Option<u8> {
    let bytes = tag.as_bytes();
    if bytes.len() == 2
        && (bytes[0] == b'h' || bytes[0] == b'H')
        && (b'1'..=b'6').contains(&bytes[1])
    {
        Some(bytes[1] - b'0')
    } else {
        None
    }
}

/// Assemble inline text from an RSC `children` value when it consists strictly
/// of text strings and inline formatting elements (e.g. `["Hello ", ["$", "strong", null, {"children": "world"}], "."]`).
/// Returns `false` if a nested block element is encountered so callers fall back
/// to recursive block walking.
fn collect_rsc_inline_text(value: &Value, depth: usize, out: &mut String) -> bool {
    if depth > 8 || out.len() > 8192 {
        return false;
    }
    match value {
        Value::String(s) => {
            if is_rsc_reference_token(s) {
                return true;
            }
            out.push_str(s);
            true
        }
        Value::Array(items) => {
            if items.len() == 4 && items[0].as_str() == Some("$") {
                let tag = items[1].as_str().unwrap_or("");
                if is_rsc_skip_tag(tag) {
                    return true;
                }
                if !is_rsc_inline_tag(tag) {
                    return false;
                }
                if let Value::Object(props) = &items[3] {
                    if let Some(children) = props.get("children") {
                        return collect_rsc_inline_text(children, depth + 1, out);
                    }
                }
                return true;
            }
            for item in items {
                if !collect_rsc_inline_text(item, depth + 1, out) {
                    return false;
                }
            }
            true
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
        Value::Object(_) => false,
    }
}

fn walk_rsc_value(value: &Value, key: Option<&str>, depth: usize, acc: &mut ExtractedBlocks) {
    if depth > MAX_SSR_JSON_DEPTH || acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
        return;
    }
    match value {
        Value::String(s) => {
            if is_rsc_reference_token(s) {
                return;
            }
            if let Some(k) = key {
                if is_noise_key(k) {
                    return;
                }
                if is_title_key(k) {
                    acc.consider_title(s);
                    return;
                }
                let preferred = k.eq_ignore_ascii_case("children")
                    || k.eq_ignore_ascii_case("__html")
                    || is_content_key(k);
                acc.push_block(s, preferred);
            } else {
                acc.push_block(s, false);
            }
        }
        Value::Array(items) => {
            // React Flight element tuple: `["$", tag, key, props]`
            if items.len() == 4 && items[0].as_str() == Some("$") {
                let tag = items[1].as_str().unwrap_or("");
                if is_rsc_skip_tag(tag) {
                    return;
                }
                if let Value::Object(props) = &items[3] {
                    if let Some(Value::Object(inner)) = props.get("dangerouslySetInnerHTML") {
                        if let Some(Value::String(raw_html)) = inner.get("__html") {
                            acc.push_block(raw_html, true);
                        }
                    }
                    if tag.eq_ignore_ascii_case("title") {
                        if let Some(children) = props.get("children") {
                            let mut text = String::new();
                            if collect_rsc_inline_text(children, 0, &mut text) && !text.is_empty() {
                                acc.consider_title(&text);
                                return;
                            }
                        }
                    }
                    if let Some(level) = heading_level_for_tag(tag) {
                        if let Some(children) = props.get("children") {
                            let mut text = String::new();
                            if collect_rsc_inline_text(children, 0, &mut text) && !text.is_empty() {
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
                        if let Some(children) = props.get("children") {
                            let mut text = String::new();
                            if collect_rsc_inline_text(children, 0, &mut text) && !text.is_empty() {
                                acc.push_block(&text, true);
                                return;
                            }
                        }
                    }
                }
                walk_rsc_value(&items[3], None, depth + 1, acc);
                return;
            }
            for item in items {
                acc.walk_entry(item, |acc| walk_rsc_value(item, key, depth + 1, acc));
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
                    break;
                }
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if is_title_key(k) {
                    if let Value::String(s) = v {
                        if !is_rsc_reference_token(s) {
                            acc.consider_title(s);
                        }
                    }
                }
            }
            for (k, v) in map {
                if is_noise_key(k) || k.eq_ignore_ascii_case("dangerouslySetInnerHTML") {
                    continue;
                }
                walk_rsc_value(v, Some(k), depth + 1, acc);
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
                    break;
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}
