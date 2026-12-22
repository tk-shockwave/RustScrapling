//! The `<script>` elements of a page and the JSON inside them.

use super::*;

pub(super) struct ScriptElement<'a> {
    pub(super) id: Option<&'a str>,
    pub(super) script_type: Option<&'a str>,
    pub(super) has_src: bool,
    pub(super) is_sveltekit_fetched: bool,
    pub(super) body: &'a str,
}

/// Zero-DOM single-pass scanner yielding `<script ...>...</script>` elements
/// while skipping HTML comments `<!-- ... -->`.
pub(super) fn iter_script_elements(html: &str) -> Vec<ScriptElement<'_>> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let Some(rel) = bytes[pos..].iter().position(|&b| b == b'<') else {
            break;
        };
        pos += rel;
        let rest = &bytes[pos..];

        // Skip HTML comments.
        if rest.starts_with(b"<!--") {
            if let Some(end_rel) = find_subslice(&rest[4..], b"-->") {
                pos += 4 + end_rel + 3;
                continue;
            }
            break;
        }

        if starts_with_ascii_ci(rest, b"<script")
            && rest
                .get(7)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
        {
            let Some(tag_end_rel) = find_tag_close(&rest[7..]) else {
                break;
            };
            let attrs_str = &html[pos + 7..pos + 7 + tag_end_rel];
            let content_start = pos + 7 + tag_end_rel + 1;
            let self_closing = attrs_str.trim_end().ends_with('/');
            if self_closing {
                pos = content_start;
                continue;
            }
            let Some(close_rel) = find_ascii_ci(&bytes[content_start..], b"</script") else {
                break;
            };
            let body = &html[content_start..content_start + close_rel];
            let (id, script_type, has_src, is_sveltekit_fetched) = parse_script_attrs(attrs_str);
            out.push(ScriptElement {
                id,
                script_type,
                has_src,
                is_sveltekit_fetched,
                body,
            });
            let after_close = content_start + close_rel + 8;
            if let Some(gt_rel) = bytes[after_close..].iter().position(|&b| b == b'>') {
                pos = after_close + gt_rel + 1;
            } else {
                pos = after_close;
            }
            continue;
        }

        pos += 1;
    }

    out
}

#[inline]
pub(super) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Find the closing `>` of an HTML start tag, respecting single/double quotes.
pub(super) fn find_tag_close(bytes: &[u8]) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
    }
    None
}

/// Extract `id`, `type`, presence of non-empty `src`, and `data-sveltekit-fetched`
/// from `<script ...>` attributes.
fn parse_script_attrs(attrs: &str) -> (Option<&str>, Option<&str>, bool, bool) {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    let mut id = None;
    let mut script_type = None;
    let mut has_src = false;
    let mut is_sveltekit_fetched = false;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let val = &attrs[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(val)
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                Some(&attrs[val_start..i])
            }
        } else {
            None
        };

        if name.eq_ignore_ascii_case("id") {
            id = value;
        } else if name.eq_ignore_ascii_case("type") {
            script_type = value;
        } else if name.eq_ignore_ascii_case("src") && value.is_some_and(|v| !v.trim().is_empty()) {
            has_src = true;
        } else if name.eq_ignore_ascii_case("data-sveltekit-fetched") {
            is_sveltekit_fetched = true;
        }
    }

    (id, script_type, has_src, is_sveltekit_fetched)
}

pub(super) fn is_vitepress_or_vuepress_script_id(id: &str) -> bool {
    id.eq_ignore_ascii_case("__VP_PAGE_DATA__")
        || id.eq_ignore_ascii_case("__VP_SITE_DATA__")
        || id.eq_ignore_ascii_case("__VP_DATA__")
        || id.eq_ignore_ascii_case("__VITEPRESS_DATA__")
        || id.eq_ignore_ascii_case("__VUEPRESS_DATA__")
        || id.eq_ignore_ascii_case("__VUEPRESS_SSR_CONTEXT__")
}

/// Unwrap SvelteKit `data-sveltekit-fetched` envelopes of the form
/// `{"status":200,"headers":{},"body":"{\"title\":...}"}` so nested JSON
/// API responses are walked directly as structured values.
pub(super) fn unwrap_sveltekit_fetched_envelope(value: Value) -> Value {
    if let Value::Object(ref map) = value {
        if let Some(Value::String(body)) = map.get("body") {
            let trimmed = body.trim();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && trimmed.len() <= MAX_SSR_SCRIPT_BYTES
            {
                if let Ok(inner) = serde_json::from_str::<Value>(trimmed) {
                    return inner;
                }
            }
        }
    }
    value
}

pub(super) fn is_js_script_type(ty: &str) -> bool {
    ty.is_empty()
        || ty.eq_ignore_ascii_case("text/javascript")
        || ty.eq_ignore_ascii_case("application/javascript")
        || ty.eq_ignore_ascii_case("module")
}

/// Decode a `JSON.parse(...)` RHS expression, supporting direct JS string
/// literals (`JSON.parse("...")`, `JSON.parse('...')`) as well as base64
/// wrappers (`JSON.parse(atob("..."))` and
/// `JSON.parse(decodeURIComponent(escape(atob("..."))))`).
fn extract_json_parse_rhs(rhs: &str) -> Option<(String, Value)> {
    let after_parse = rhs.strip_prefix("JSON.parse")?.trim_start();
    let inner = after_parse.strip_prefix('(')?.trim_start();

    // Check `atob("...")` or `decodeURIComponent(escape(atob("...")))`
    let b64_arg = if let Some(after_atob) = inner.strip_prefix("atob") {
        after_atob
            .trim_start()
            .strip_prefix('(')
            .map(str::trim_start)
    } else if let Some(after_dec) = inner.strip_prefix("decodeURIComponent") {
        let s = after_dec.trim_start().strip_prefix('(')?.trim_start();
        let s = s
            .strip_prefix("escape")
            .and_then(|r| r.trim_start().strip_prefix('('))
            .map(str::trim_start)
            .unwrap_or(s);
        s.strip_prefix("atob")
            .and_then(|r| r.trim_start().strip_prefix('('))
            .map(str::trim_start)
    } else {
        None
    };

    if let Some(arg) = b64_arg {
        let (encoded, _) = extract_js_string_literal_bounded(arg, MAX_SSR_SCRIPT_BYTES)?;
        let decoded_bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .ok()?;
        let decoded_str = String::from_utf8(decoded_bytes).ok()?;
        let value = serde_json::from_str::<Value>(&decoded_str).ok()?;
        return Some((decoded_str, value));
    }

    let (unescaped, _) = extract_js_string_literal_bounded(inner, MAX_SSR_SCRIPT_BYTES)?;
    let value = parse_json_lenient_js(&unescaped).ok()?;
    Some((unescaped, value))
}

/// Extract a JSON object/array assigned to `window.__remixContext`,
/// `__sveltekit_*`, VitePress/VuePress globals (`window.__VP_PAGE_DATA__`,
/// `window.__VP_SITE_DATA__`, `window.__VUEPRESS_SSR_CONTEXT__`, etc.),
/// `window.__NUXT__`, `window.__INITIAL_STATE__`,
/// `window.__PRELOADED_STATE__`, or `window.__APOLLO_STATE__`.
pub(super) fn extract_inline_state_json(script: &str) -> Option<(SsrPayloadKind, String, Value)> {
    const MARKERS: &[(&[u8], SsrPayloadKind)] = &[
        (b"__remixcontext", SsrPayloadKind::RemixContext),
        (b"__vp_page_data__", SsrPayloadKind::VitePressData),
        (b"__vp_site_data__", SsrPayloadKind::VitePressData),
        (b"__vp_data__", SsrPayloadKind::VitePressData),
        (b"__vitepress__", SsrPayloadKind::VitePressData),
        (b"__vuepress_ssr_context__", SsrPayloadKind::VitePressData),
        (b"__vuepress_data__", SsrPayloadKind::VitePressData),
        (b"__vuepress__", SsrPayloadKind::VitePressData),
        (b"__nuxt__", SsrPayloadKind::NuxtData),
        (b"__docusaurus__", SsrPayloadKind::InitialState),
        (b"__initial_state__", SsrPayloadKind::InitialState),
        (b"__preloaded_state__", SsrPayloadKind::InitialState),
        (b"__apollo_state__", SsrPayloadKind::InitialState),
    ];

    let bytes = script.as_bytes();
    for &(marker, kind) in MARKERS {
        let mut search_pos = 0usize;
        while search_pos < bytes.len() {
            let Some(rel) = find_ascii_ci(&bytes[search_pos..], marker) else {
                break;
            };
            let idx = search_pos + rel;
            search_pos = idx + marker.len();
            let after_marker = &script[search_pos..];
            let trimmed = after_marker.trim_start();
            let Some(after_eq) = trimmed.strip_prefix('=').filter(|r| !r.starts_with('=')) else {
                continue;
            };
            let rhs = after_eq.trim_start();

            // Support `JSON.parse("...")`, `JSON.parse('...')`, and `JSON.parse(atob("..."))`.
            if rhs.starts_with("JSON.parse") {
                if let Some((unescaped, value)) = extract_json_parse_rhs(rhs) {
                    return Some((kind, unescaped, value));
                }
                continue;
            }

            // Direct JSON / JS object or array literal: `{...}` or `[...]`.
            if rhs.starts_with('{') || rhs.starts_with('[') {
                if let Some(slice) = slice_balanced_json(rhs) {
                    if let Ok(value) = parse_json_lenient_js(slice) {
                        return Some((kind, slice.to_owned(), value));
                    }
                }
            }
        }
    }

    // SvelteKit inline hydration (`__sveltekit_<hash>` + `const data = [...]` or direct JSON).
    if contains_ascii_ci(bytes, b"__sveltekit_") {
        if let Some((raw_json, value)) = extract_sveltekit_json(script) {
            return Some((SsrPayloadKind::SvelteKitData, raw_json, value));
        }
    }

    None
}

/// Extract embedded hydration JSON from a SvelteKit inline bootstrap script
/// containing `__sveltekit_`.
fn extract_sveltekit_json(script: &str) -> Option<(String, Value)> {
    let bytes = script.as_bytes();
    // 1. Look for `const data = [...]`, `let data = [...]`, `var data = [...]`,
    //    or `data: [...]` inside SvelteKit's bootstrap block.
    let mut search_pos = 0usize;
    while search_pos < bytes.len() {
        let Some(rel) = find_ascii_ci(&bytes[search_pos..], b"data") else {
            break;
        };
        let idx = search_pos + rel;
        let prev_ok = idx == 0
            || !bytes[idx - 1].is_ascii_alphanumeric()
                && bytes[idx - 1] != b'_'
                && bytes[idx - 1] != b'$';
        let after = &script[idx + 4..];
        let trimmed = after.trim_start();
        if prev_ok {
            let rhs_opt = trimmed
                .strip_prefix('=')
                .filter(|r| !r.starts_with('='))
                .or_else(|| trimmed.strip_prefix(':'));
            if let Some(rhs_raw) = rhs_opt {
                let rhs = rhs_raw.trim_start();
                if rhs.starts_with("JSON.parse") {
                    if let Some((unescaped, value)) = extract_json_parse_rhs(rhs) {
                        return Some((unescaped, value));
                    }
                } else if rhs.starts_with('[') || rhs.starts_with('{') {
                    if let Some(slice) = slice_balanced_json(rhs) {
                        if let Ok(value) = parse_json_lenient_js(slice) {
                            return Some((slice.to_owned(), value));
                        }
                    }
                }
            }
        }
        search_pos = idx + 4;
    }

    // 2. Fallback: direct assignment `__sveltekit_<ident> = {...}` or `JSON.parse(...)`.
    if let Some(idx) = find_ascii_ci(bytes, b"__sveltekit_") {
        let mut i = idx + b"__sveltekit_".len();
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        if let Some(after_eq) = script[i..]
            .trim_start()
            .strip_prefix('=')
            .filter(|r| !r.starts_with('='))
        {
            let rhs = after_eq.trim_start();
            if rhs.starts_with("JSON.parse") {
                if let Some((unescaped, value)) = extract_json_parse_rhs(rhs) {
                    return Some((unescaped, value));
                }
            } else if rhs.starts_with('{') || rhs.starts_with('[') {
                if let Some(slice) = slice_balanced_json(rhs) {
                    if let Ok(value) = parse_json_lenient_js(slice) {
                        return Some((slice.to_owned(), value));
                    }
                }
            }
        }
    }

    None
}

/// Parse JSON, tolerating JS object literal syntax emitted by SvelteKit
/// (`devalue.uneval`), Remix, and VitePress serializers: unquoted object keys,
/// single-quoted strings, `void 0` / `undefined` / `NaN` / `Infinity`,
/// `new Date("...")` / `new URL("...")`, and trailing commas outside strings.
pub(super) fn parse_json_lenient_js(slice: &str) -> Result<Value, serde_json::Error> {
    match serde_json::from_str::<Value>(slice) {
        Ok(v) => Ok(v),
        Err(_) => {
            let normalized = normalize_js_object_literal_to_json(slice);
            serde_json::from_str::<Value>(&normalized)
        }
    }
}

/// Single-pass normalizer converting JS object/array literals (as emitted by
/// SvelteKit `devalue.uneval` and inline hydration blocks) into strict JSON.
fn normalize_js_object_literal_to_json(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + len / 8);
    let mut i = 0usize;
    let mut expect_key_or_close = false;

    while i < len {
        let b = bytes[i];

        // Preserve double-quoted strings verbatim (including escapes & UTF-8).
        if b == b'"' {
            out.push('"');
            i += 1;
            let mut escaped = false;
            while i < len {
                let ch = input[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    break;
                }
            }
            expect_key_or_close = false;
            continue;
        }

        // Convert single-quoted JS string literals into valid JSON double-quoted strings.
        if b == b'\'' {
            out.push('"');
            i += 1;
            while i < len {
                let ch = input[i..].chars().next().unwrap();
                i += ch.len_utf8();
                if ch == '\\' {
                    if i < len {
                        let next_ch = input[i..].chars().next().unwrap();
                        i += next_ch.len_utf8();
                        match next_ch {
                            '\'' => out.push('\''),
                            '"' => out.push_str("\\\""),
                            'n' | 'r' | 't' | 'b' | 'f' | '\\' | '/' | 'u' => {
                                out.push('\\');
                                out.push(next_ch);
                            }
                            other => out.push(other),
                        }
                    }
                } else if ch == '\'' {
                    break;
                } else if ch == '"' {
                    out.push_str("\\\"");
                } else {
                    out.push(ch);
                }
            }
            out.push('"');
            expect_key_or_close = false;
            continue;
        }

        // Track object key position and strip trailing commas before `}` or `]`.
        if b == b'{' {
            out.push('{');
            i += 1;
            expect_key_or_close = true;
            continue;
        }
        if b == b',' {
            // Look ahead past whitespace for a trailing comma before `}` or `]`.
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len && (bytes[j] == b'}' || bytes[j] == b']') {
                i += 1;
                continue;
            }
            out.push(',');
            i += 1;
            expect_key_or_close = true;
            continue;
        }
        if b == b'}' || b == b']' || b == b'[' || b == b':' {
            out.push(b as char);
            i += 1;
            expect_key_or_close = false;
            continue;
        }
        if b.is_ascii_whitespace() {
            out.push(b as char);
            i += 1;
            continue;
        }

        // Quote unquoted JS identifier keys when followed by `:`.
        if expect_key_or_close && (b.is_ascii_alphabetic() || b == b'_' || b == b'$') {
            let start = i;
            let mut j = i + 1;
            while j < len
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'$')
            {
                j += 1;
            }
            let mut k = j;
            while k < len && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < len && bytes[k] == b':' {
                out.push('"');
                out.push_str(&input[start..j]);
                out.push('"');
                i = j;
                expect_key_or_close = false;
                continue;
            }
        }
        expect_key_or_close = false;

        // Normalize JS non-JSON keywords/constructors outside strings.
        let prev_ident = i > 0
            && (bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'$');
        if !prev_ident {
            if bytes[i..].starts_with(b"void 0")
                && bytes
                    .get(i + 6)
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
            {
                out.push_str("null");
                i += 6;
                continue;
            }
            if bytes[i..].starts_with(b"undefined")
                && bytes
                    .get(i + 9)
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
            {
                out.push_str("null");
                i += 9;
                continue;
            }
            if bytes[i..].starts_with(b"NaN")
                && bytes
                    .get(i + 3)
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
            {
                out.push_str("null");
                i += 3;
                continue;
            }
            if bytes[i..].starts_with(b"-Infinity")
                && bytes
                    .get(i + 9)
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
            {
                out.push_str("null");
                i += 9;
                continue;
            }
            if bytes[i..].starts_with(b"Infinity")
                && bytes
                    .get(i + 8)
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
            {
                out.push_str("null");
                i += 8;
                continue;
            }
            // `new Date("...")` / `new URL("...")` -> JSON string or `null`.
            if bytes[i..].starts_with(b"new Date(") || bytes[i..].starts_with(b"new URL(") {
                let open_len = if bytes[i..].starts_with(b"new Date(") {
                    9
                } else {
                    8
                };
                let arg_start = i + open_len;
                if let Some(close_rel) = bytes[arg_start..].iter().position(|&c| c == b')') {
                    let arg = input[arg_start..arg_start + close_rel].trim();
                    if let Some((decoded, _)) = extract_js_string_literal_bounded(arg, 1024) {
                        if let Ok(quoted) = serde_json::to_string(&decoded) {
                            out.push_str(&quoted);
                        } else {
                            out.push_str("null");
                        }
                    } else {
                        out.push_str("null");
                    }
                    i = arg_start + close_rel + 1;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Slice a balanced JSON / JS object `{...}` or array `[...]` starting at byte
/// 0 of `input`, respecting single/double-quoted string literals and backslash
/// escapes.
fn slice_balanced_json(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    let first = *bytes.first()?;
    if first != b'{' && first != b'[' {
        return None;
    }
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;

    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_SSR_JSON_DEPTH * 2 {
                    return None;
                }
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&input[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extract and unescape a single- or double-quoted JS string literal at the
/// start of `input`, stopping early if output exceeds `max_bytes` (DoS guard).
/// Returns `(decoded_string, bytes_consumed)`.
pub(super) fn extract_js_string_literal_bounded(
    input: &str,
    max_bytes: usize,
) -> Option<(String, usize)> {
    let mut chars = input.char_indices();
    let (_, quote) = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    while let Some((idx, ch)) = chars.next() {
        if out.len() > max_bytes {
            return None;
        }
        if ch == '\\' {
            let (_, esc) = chars.next()?;
            match esc {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'u' => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        hex.push(chars.next()?.1);
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(decoded) = char::from_u32(code) {
                            out.push(decoded);
                        }
                    }
                }
                other => out.push(other),
            }
        } else if ch == quote {
            return Some((out, idx + ch.len_utf8()));
        } else {
            out.push(ch);
        }
    }
    None
}
