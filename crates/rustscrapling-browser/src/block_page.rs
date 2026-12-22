//! Telling a block page from the page that was asked for.

use super::*;

pub fn detect_block(
    body: &str,
    status: Option<u16>,
    headers: &BTreeMap<String, String>,
) -> Option<BlockKind> {
    // A page with its own substantial body is not an interstitial, whatever
    // scripts it embeds. This is the "return the page when it has content"
    // rule upstream follows by never inspecting the body at all. Challenge
    // pages carry a few hundred characters at most.
    if has_at_least_visible_text_chars(body, MIN_BLOCK_PAGE_TEXT) {
        return None;
    }
    let body_bytes = body.as_bytes();
    let has = |needle: &[u8]| network::contains_ascii_ignore_case(body_bytes, needle);
    // A Cloudflare-protected site injects `/cdn-cgi/challenge-platform/`
    // scripts (Bot Fight Mode's jsd/main.js) into ordinary pages, and any form
    // can embed Turnstile. Those URLs alone are not evidence of an
    // interstitial: upstream only looks at the challenge's own cType field and
    // returns the page. The markers below belong to the challenge document.
    let ctype = [
        b"ctype: 'non-interactive'".as_slice(),
        b"ctype: 'managed'".as_slice(),
        b"ctype: 'interactive'".as_slice(),
    ]
    .iter()
    .any(|needle| has(needle));
    if ctype
        || has(b"_cf_chl_opt")
        || (has(b"<title>just a moment") && has(b"cloudflare"))
        || has(b"checking your browser before accessing")
        || (status == Some(403)
            && headers.iter().any(|(key, value)| {
                key.eq_ignore_ascii_case("server")
                    && network::contains_ascii_ignore_case(value.as_bytes(), b"cloudflare")
            }))
    {
        return Some(BlockKind::CloudflareChallenge);
    }
    let captcha_widget = has(b"g-recaptcha") || has(b"h-captcha") || has(b"hcaptcha.com/1/api.js");
    let captcha_prompt = has(b"verify you are human")
        || has(b"please verify you are a human")
        || has(b"checking if the site connection is secure");
    if captcha_widget && captcha_prompt {
        return Some(BlockKind::Captcha);
    }
    None
}

/// Minimum visible text for a page to be treated as a document rather than a
/// challenge interstitial. Cloudflare's page is short ("Just a moment...",
/// "Checking your browser...", a Ray ID); real content is far longer.
const MIN_BLOCK_PAGE_TEXT: usize = 500;

/// Zero-allocation bounded visible-text counter: stops as soon as `limit`
/// non-whitespace characters are observed outside tags and `<script>`/`<style>`
/// bodies.
fn count_visible_text_chars(html: &str, limit: usize) -> usize {
    let bytes = html.as_bytes();
    let mut count = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'<' {
            let rest = &bytes[index..];
            let closing: Option<&[u8]> =
                if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"<script") {
                    Some(b"</script")
                } else if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case(b"<style") {
                    Some(b"</style")
                } else {
                    None
                };
            if let Some(closing) = closing {
                let mut j = 1usize;
                let mut found_end = None;
                while j + closing.len() <= rest.len() {
                    if let Some(rel) = rest[j..].iter().position(|&b| b == b'<') {
                        j += rel;
                        if j + closing.len() <= rest.len()
                            && rest[j..j + closing.len()].eq_ignore_ascii_case(closing)
                        {
                            let after = j + closing.len();
                            if let Some(gt) = rest[after..].iter().position(|&b| b == b'>') {
                                found_end = Some(index + after + gt + 1);
                            }
                            break;
                        }
                        j += 1;
                    } else {
                        break;
                    }
                }
                index = found_end.unwrap_or(bytes.len());
                continue;
            }
            if let Some(end) = rest.iter().position(|&b| b == b'>') {
                index += end + 1;
                continue;
            }
        }
        // Scan text run up to the next `<` (or end of document).
        let text_end = bytes[index..]
            .iter()
            .position(|&b| b == b'<')
            .map_or(bytes.len(), |rel| index + rel);
        let chunk = &bytes[index..text_end];
        if chunk.is_ascii() {
            for &b in chunk {
                if !b.is_ascii_whitespace() {
                    count += 1;
                    if count >= limit {
                        return count;
                    }
                }
            }
        } else {
            for ch in html[index..text_end].chars() {
                if !ch.is_whitespace() {
                    count += 1;
                    if count >= limit {
                        return count;
                    }
                }
            }
        }
        index = text_end;
    }
    count
}

fn has_at_least_visible_text_chars(html: &str, min_chars: usize) -> bool {
    count_visible_text_chars(html, min_chars) >= min_chars
}

#[cfg(test)]
pub(super) fn visible_text_chars(html: &str) -> usize {
    count_visible_text_chars(html, usize::MAX)
}
