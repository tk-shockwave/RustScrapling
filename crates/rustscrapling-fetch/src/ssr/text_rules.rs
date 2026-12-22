//! Which keys and strings of a payload are the text a person reads.

use super::*;

pub(super) fn walk_value(
    value: &Value,
    key: Option<&str>,
    depth: usize,
    acc: &mut ExtractedBlocks,
) {
    if depth > MAX_SSR_JSON_DEPTH || acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
        return;
    }
    match value {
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
        Value::Array(items) => {
            for item in items {
                acc.walk_entry(item, |acc| walk_value(item, key, depth + 1, acc));
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
                    break;
                }
            }
        }
        Value::Object(map) => {
            // Prioritize title/headline keys first so `<h1>` is populated reliably.
            for (k, v) in map {
                if is_title_key(k) {
                    if let Value::String(s) = v {
                        acc.consider_title(s);
                    }
                }
            }
            for (k, v) in map {
                if is_noise_key(k) {
                    continue;
                }
                walk_value(v, Some(k), depth + 1, acc);
                if acc.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
                    break;
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

pub(super) fn is_title_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("title")
        || key.eq_ignore_ascii_case("headline")
        || key.eq_ignore_ascii_case("pagetitle")
        || key.eq_ignore_ascii_case("page_title")
        || key.eq_ignore_ascii_case("seotitle")
        || key.eq_ignore_ascii_case("seo_title")
        || key.eq_ignore_ascii_case("name")
}

pub(super) fn is_content_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "articlebody"
            | "article_body"
            | "body"
            | "content"
            | "text"
            | "description"
            | "summary"
            | "excerpt"
            | "markdown"
            | "html"
            | "lead"
            | "abstract"
            | "paragraph"
            | "paragraphs"
            | "reviewbody"
            | "answer"
            | "question"
            | "acceptedanswer"
            | "subtitle"
            | "dek"
            | "bio"
            | "details"
            | "caption"
    )
}

pub(super) fn is_noise_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "id" | "uid"
            | "uuid"
            | "guid"
            | "slug"
            | "path"
            | "url"
            | "href"
            | "src"
            | "uri"
            | "link"
            | "canonical"
            | "canonicalurl"
            | "image"
            | "images"
            | "img"
            | "icon"
            | "logo"
            | "avatar"
            | "thumbnail"
            | "poster"
            | "css"
            | "style"
            | "styles"
            | "class"
            | "classname"
            | "classnames"
            | "tw"
            | "sx"
            | "svg"
            | "token"
            | "csrf"
            | "xsrf"
            | "nonce"
            | "hash"
            | "digest"
            | "signature"
            | "buildid"
            | "assetprefix"
            | "scriptloader"
            | "webpack"
            | "chunks"
            | "buildmanifest"
            | "fontmanifest"
            | "_errors"
            | "serverrendered"
            | "prerenderedat"
            | "_path"
            | "_dir"
            | "_id"
            | "_file"
            | "_extension"
            | "_source"
            | "_type"
            | "locale"
            | "locales"
            | "lang"
            | "language"
            | "timezone"
            | "currency"
            | "status"
            | "code"
            | "type"
            | "__typename"
            | "@context"
            | "@type"
            | "@id"
            | "datepublished"
            | "datemodified"
            | "createdat"
            | "updatedat"
            | "timestamp"
            | "version"
            | "schema"
            | "cookies"
            | "headers"
            | "fonts"
            | "color"
            | "theme"
            | "width"
            | "height"
            | "encodingformat"
            | "contenturl"
            | "embedurl"
    )
}

/// Strip simple inline HTML tags and collapse whitespace.
pub(super) fn normalize_prose(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(4096));
    let mut in_tag = false;
    let mut prev_ws = true;
    for ch in raw.chars() {
        if ch == '<' {
            in_tag = true;
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if ch == '>' {
            in_tag = false;
            continue;
        }
        if in_tag || (ch.is_control() && !ch.is_whitespace()) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Fast zero-allocation detector for minified CSS rules, Tailwind/utility class
/// dumps, and webpack/Next.js bundler chunk noise embedded in RSC/SSR payloads.
fn looks_like_code_or_css_noise(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    if contains_ascii_ci(bytes, b"webpackchunk")
        || contains_ascii_ci(bytes, b"__webpack_require__")
        || contains_ascii_ci(bytes, b"/_next/static/")
        || contains_ascii_ci(bytes, b"static/chunks/")
        || contains_ascii_ci(bytes, b"node_modules/")
        || contains_ascii_ci(bytes, b"sourcemappingurl")
        || contains_ascii_ci(bytes, b"(app-pages-browser)")
        || contains_ascii_ci(bytes, b"self.__next_f.push([")
        || contains_ascii_ci(bytes, b"module.exports")
        || contains_ascii_ci(bytes, b"@media")
        || contains_ascii_ci(bytes, b"@keyframes")
        || contains_ascii_ci(bytes, b"@font-face")
        || contains_ascii_ci(bytes, b"@layer")
        || contains_ascii_ci(bytes, b":root{")
        || contains_ascii_ci(bytes, b"var(--")
        || contains_ascii_ci(bytes, b"!important")
    {
        return true;
    }
    // Minified CSS rule blocks: `{` + `}` + `:` + `;` in a single string.
    let mut open_brace = 0usize;
    let mut close_brace = 0usize;
    let mut colons = 0usize;
    let mut semicolons = 0usize;
    for &b in bytes {
        match b {
            b'{' => open_brace += 1,
            b'}' => close_brace += 1,
            b':' => colons += 1,
            b';' => semicolons += 1,
            _ => {}
        }
    }
    (open_brace >= 1 && close_brace >= 1 && colons >= 2 && semicolons >= 1)
        || (open_brace >= 2 && close_brace >= 2 && colons >= 2)
}

/// Heuristic filter rejecting URLs, paths, hashes, CSS/JS snippets, and
/// non-linguistic tokens while accepting natural Latin and CJK prose.
pub(super) fn looks_like_human_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if starts_with_ascii_ci(trimmed.as_bytes(), b"http://")
        || starts_with_ascii_ci(trimmed.as_bytes(), b"https://")
        || trimmed.starts_with("//")
        || trimmed.starts_with('/')
        || trimmed.starts_with("data:")
        || trimmed.starts_with('{')
        || trimmed.starts_with('[')
        || trimmed.starts_with("function(")
        || trimmed.starts_with("function ")
        || looks_like_code_or_css_noise(trimmed)
    {
        return false;
    }
    let mut alpha_or_cjk = 0usize;
    let mut spaces = 0usize;
    let mut cjk = 0usize;
    let mut total = 0usize;
    for ch in trimmed.chars() {
        total += 1;
        if ch.is_whitespace() {
            spaces += 1;
        } else if crate::content::is_cjk_char(ch) {
            cjk += 1;
            alpha_or_cjk += 1;
        } else if ch.is_alphabetic() {
            alpha_or_cjk += 1;
        }
    }
    if total == 0 || alpha_or_cjk * 2 < total {
        return false;
    }
    // Non-CJK long strings without any whitespace are usually tokens/slugs/base64.
    if cjk == 0 && total > 24 && spaces == 0 {
        return false;
    }
    true
}

/// `Next.MetadataOutlet`, `MobileSearchBoxContainer`: a name from the
/// framework's component tree. `GitHub`, `JavaScript` and `Node.js` are not.
pub(super) fn looks_like_component_name(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$'))
        && bytes
            .windows(2)
            .filter(|pair| {
                pair[1].is_ascii_uppercase() && (pair[0].is_ascii_lowercase() || pair[0] == b'.')
            })
            .count()
            >= 2
}

#[inline]
pub(super) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
