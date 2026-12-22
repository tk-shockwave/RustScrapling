//! Badges, permalinks and heading anchors.

use super::*;

/// True when a URL points to a status badge or GitHub camo proxy image that
/// would otherwise burn hundreds of characters of `max_chars` before the prose.
fn is_badge_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let path_only = trimmed.split(['?', '#']).next().unwrap_or_default();
    if ends_with_ascii_icase(path_only, "/badge.svg")
        || ends_with_ascii_icase(path_only, "/badge.png")
        || ends_with_ascii_icase(path_only, "/badge")
        || (contains_ascii_icase(path_only, "/actions/workflows/")
            && contains_ascii_icase(path_only, "badge"))
    {
        return true;
    }
    if let Some(scheme_end) = path_only.find("://") {
        let after = &path_only[scheme_end + 3..];
        let authority = after.split('/').next().unwrap_or_default();
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = host_port.split(':').next().unwrap_or(host_port);
        if host.eq_ignore_ascii_case("img.shields.io")
            || host.eq_ignore_ascii_case("shields.io")
            || host.eq_ignore_ascii_case("badgen.net")
            || host.eq_ignore_ascii_case("flat.badgen.net")
            || host.eq_ignore_ascii_case("badge.fury.io")
            || host.eq_ignore_ascii_case("badges.gitter.im")
            || host.eq_ignore_ascii_case("forthebadge.com")
        {
            return true;
        }
        if (host.eq_ignore_ascii_case("codecov.io")
            || host.eq_ignore_ascii_case("coveralls.io")
            || host.eq_ignore_ascii_case("travis-ci.org")
            || host.eq_ignore_ascii_case("travis-ci.com")
            || host.eq_ignore_ascii_case("circleci.com"))
            && contains_ascii_icase(path_only, "badge")
        {
            return true;
        }
    }
    false
}

/// True when an `<img>` element is a decorative status badge or tracking pixel.
pub(super) fn is_badge_or_tracking_img(
    dom: &Dom,
    id: NodeId,
    base_url: Option<&ParsedBaseUrl>,
) -> bool {
    if ["width", "height"].iter().any(|k| {
        dom.attr(id, k)
            .is_some_and(|v| v.trim() == "0" || v.trim() == "1")
    }) {
        return true;
    }
    // GitHub serves every README image (screenshots and diagrams too) through
    // camo; the original URL in `data-canonical-src` says whether it is a badge.
    if let Some(canonical) = dom.attr(id, "data-canonical-src") {
        return is_badge_url(canonical);
    }
    if let Some(src) = dom.attr(id, "src") {
        if is_badge_url(src) {
            return true;
        }
        if let Some(resolved) = safe_url_with_base(src, base_url) {
            if is_badge_url(&resolved) {
                return true;
            }
        }
    }
    false
}

/// True when an `<a>` element contains no non-whitespace text and only wraps
/// badge/tracking images (e.g. GitHub README CI/license badges).
pub(super) fn is_badge_only_link(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    base_url: Option<&ParsedBaseUrl>,
    stack: &mut Vec<NodeId>,
) -> bool {
    let children = dom.children(id);
    if children.len() == 1 {
        let child = children[0];
        if !excluded.contains(child) {
            let node = dom.node(child);
            if node.kind == NodeKind::Element && node.tag == "img" {
                return is_badge_or_tracking_img(dom, child, base_url);
            }
            if node.kind == NodeKind::Text {
                return false;
            }
        }
    }
    let mut saw_badge_img = false;
    stack.clear();
    stack.extend(children.iter().rev().copied());
    while let Some(child) = stack.pop() {
        if excluded.contains(child) {
            continue;
        }
        let node = dom.node(child);
        match node.kind {
            NodeKind::Text => {
                if has_non_unicode_ws(&node.data) {
                    return false;
                }
            }
            NodeKind::Element if node.tag == "img" => {
                if is_badge_or_tracking_img(dom, child, base_url) {
                    saw_badge_img = true;
                } else {
                    return false;
                }
            }
            NodeKind::Element => {
                for &grandchild in dom.children(child).iter().rev() {
                    stack.push(grandchild);
                }
            }
            _ => {}
        }
    }
    saw_badge_img
}

/// True when an `<a>` element is a decorative permalink/anchor glyph
/// (e.g. RFC `[¶](#section-...)`, docs.rs `[§](#about)`, Wikipedia `[↑](#cite_ref-...)`)
/// whose href points to an in-page fragment (`#...`).
pub(super) fn is_permalink_anchor_link(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    text: &mut String,
    stack: &mut Vec<NodeId>,
) -> bool {
    let Some(href) = dom.attr(id, "href") else {
        return false;
    };
    if !href.as_bytes().contains(&b'#') {
        return false;
    }
    let href_trimmed = href.trim();
    let children = dom.children(id);
    // Fast path for the common case: a single text node child (zero Vec/String allocation).
    if children.len() == 1 {
        let child = children[0];
        if !excluded.contains(child) {
            let cnode = dom.node(child);
            if cnode.kind == NodeKind::Text {
                return is_permalink_text(cnode.data.trim(), href_trimmed);
            }
        }
    }
    text.clear();
    stack.clear();
    stack.extend(children.iter().rev().copied());
    while let Some(child) = stack.pop() {
        if excluded.contains(child) {
            continue;
        }
        let node = dom.node(child);
        match node.kind {
            NodeKind::Text => text.push_str(&node.data),
            NodeKind::Element if node.tag == "img" => return false,
            NodeKind::Element => {
                for &grandchild in dom.children(child).iter().rev() {
                    stack.push(grandchild);
                }
            }
            _ => {}
        }
    }
    is_permalink_text(text.trim(), href_trimmed)
}

#[inline]
fn is_permalink_text(trimmed: &str, href_trimmed: &str) -> bool {
    if matches!(trimmed, "¶" | "§" | "#" | "↑" | "↩" | "↩︎" | "🔗" | "⚓") {
        return true;
    }
    // Wikipedia / doc inline citation markers like `[1]`, `[14]` pointing to `#cite_note-...`
    if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() <= 8 {
        let inner = &trimmed[1..trimmed.len() - 1];
        if inner
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
        {
            return contains_ascii_icase(href_trimmed, "#cite_note")
                || contains_ascii_icase(href_trimmed, "#fn")
                || contains_ascii_icase(href_trimmed, "#footnote");
        }
    }
    false
}

#[inline]
fn contains_ascii_icase(haystack: &str, needle_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    hb.len() >= nb.len() && hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

/// True when an `<a>` inside an `<h1>`..`<h6>` heading is a self-anchor link
/// pointing to a fragment on the current page (e.g. mdBook/GitHub/RFC heading
/// permalinks). Unwrapping it keeps clean `# Heading` text without 80+ chars
/// of redundant URL noise per heading.
pub(super) fn is_heading_self_anchor_link(
    dom: &Dom,
    id: NodeId,
    base_url: Option<&ParsedBaseUrl>,
) -> bool {
    let Some(href) = dom.attr(id, "href") else {
        return false;
    };
    let href_trimmed = href.trim();
    // Without a `#` fragment, a link can never be a same-page fragment anchor.
    if !href_trimmed.contains('#') {
        return false;
    }
    // Check parent chain first (<=3 pointer hops) before any URL parsing.
    let mut in_heading = false;
    let mut cur = dom.node(id).parent;
    for _ in 0..3 {
        let Some(parent_id) = cur else { break };
        let parent = dom.node(parent_id);
        if parent.kind == NodeKind::Element
            && matches!(parent.tag.as_ref(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        {
            in_heading = true;
            break;
        }
        cur = parent.parent;
    }
    if !in_heading {
        return false;
    }
    if href_trimmed.starts_with('#') {
        return true;
    }
    if let Some(base) = base_url {
        return Url::parse(href_trimmed)
            .or_else(|_| base.url.join(href_trimmed))
            .is_ok_and(|resolved| {
                resolved.fragment().is_some()
                    && resolved.scheme() == base.url.scheme()
                    && resolved.host_str() == base.url.host_str()
                    && resolved.path() == base.url.path()
            });
    }
    false
}
