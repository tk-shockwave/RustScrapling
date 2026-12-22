//! Elements that are the site's frame, not its content.

use super::*;

pub(super) fn is_hidden_element(dom: &Dom, id: NodeId) -> bool {
    let node = dom.node(id);
    let is_details = node.tag.as_ref() == "details";
    if node.attrs.is_empty() {
        return is_details;
    }
    let mut has_open = false;
    for (name, value) in &node.attrs {
        match name.as_ref() {
            "hidden" | "inert" => return true,
            "open" => has_open = true,
            "aria-hidden" => {
                if value.eq_ignore_ascii_case("true") {
                    return true;
                }
            }
            "style" if inline_style_excludes(value) => {
                return true;
            }
            _ => {}
        }
    }
    is_details && !has_open
}

#[inline]
fn is_excluded_role(role: &str) -> bool {
    let b = role.as_bytes();
    if b.is_empty() {
        return false;
    }
    match (b.len(), b[0] | 0x20) {
        (6, b'b') => b.eq_ignore_ascii_case(b"banner"),
        (6, b's') => b.eq_ignore_ascii_case(b"search"),
        (6, b'd') => b.eq_ignore_ascii_case(b"dialog"),
        (10, b'n') => b.eq_ignore_ascii_case(b"navigation"),
        (11, b'c') => b.eq_ignore_ascii_case(b"contentinfo"),
        (11, b'a') => b.eq_ignore_ascii_case(b"alertdialog"),
        (13, b'c') => b.eq_ignore_ascii_case(b"complementary"),
        _ => false,
    }
}

/// `wraps_main` says whether the node is or contains an `<article>`, a
/// `<main>` or a `role="main"` region: the explicit content signals that
/// outrank a name.
pub(super) fn excluded(
    dom: &Dom,
    id: NodeId,
    wraps_main: bool,
    exclude_toc: bool,
    exclude_comments: bool,
) -> bool {
    let node = dom.node(id);
    if node.kind != NodeKind::Element {
        return false;
    }
    let tag = node.tag.as_ref();
    if matches!(
        tag,
        "head"
            | "script"
            | "style"
            | "noscript"
            | "template"
            | "svg"
            | "canvas"
            | "iframe"
            | "object"
            | "embed"
            | "form"
            | "input"
            | "textarea"
            | "select"
            | "option"
            | "button"
            | "dialog"
            | "nav"
            | "footer"
            | "header"
            | "audio"
            | "video"
            | "source"
            | "track"
            | "meta"
            | "link"
    ) {
        return true;
    }
    // An <aside> is chrome unless it wraps an <article> or <main>: kernel.org
    // publishes its release table in <aside><article>, so dropping every
    // <aside> would lose the page (docs/DECISIONS.md D-018).
    if tag == "aside" && !wraps_main {
        return true;
    }
    let is_details = tag == "details";
    if node.attrs.is_empty() {
        return is_details;
    }
    let mut has_open = false;
    for (name, value) in &node.attrs {
        match name.as_ref() {
            "hidden" | "inert" => return true,
            "open" => has_open = true,
            "aria-hidden" => {
                if value.eq_ignore_ascii_case("true") {
                    return true;
                }
            }
            "style" => {
                if inline_style_excludes(value) {
                    return true;
                }
            }
            "role" => {
                if is_excluded_role(value) {
                    return true;
                }
            }
            // Class and id words are a guess; an element that wraps the page's
            // <article> or <main> is the layout around the content, not chrome.
            // Tailwind names its grid templates after their columns
            // (`lg:grid-cols-sidebar-content` on react.dev), and pages wrap the
            // article in `with-sidebar` containers.
            "id" if !wraps_main => {
                if has_chrome_word(value, exclude_toc, exclude_comments) {
                    return true;
                }
            }
            "class" if !wraps_main && has_chrome_class(value, exclude_toc, exclude_comments) => {
                return true;
            }
            _ => {}
        }
    }
    is_details && !has_open
}

#[inline]
fn is_chrome_word(token: &[u8], exclude_toc: bool, exclude_comments: bool) -> bool {
    if token.len() < 2 || token.len() > 15 {
        return false;
    }
    match (token.len(), token[0] | 0x20) {
        (2, b's') => token.eq_ignore_ascii_case(b"sr"),
        (3, b'a') => token.eq_ignore_ascii_case(b"ads"),
        (3, b't') => exclude_toc && token.eq_ignore_ascii_case(b"toc"),
        (4, b's') => token.eq_ignore_ascii_case(b"skip"),
        (4, b'g') => token.eq_ignore_ascii_case(b"gdpr"),
        (4, b'c') => token.eq_ignore_ascii_case(b"ccpa"),
        (5, b'm') => token.eq_ignore_ascii_case(b"modal"),
        (6, b'a') => token.eq_ignore_ascii_case(b"adslot"),
        (6, b'c') => token.eq_ignore_ascii_case(b"cookie"),
        (6, b'n') => token.eq_ignore_ascii_case(b"navbar"),
        (6, b's') => token.eq_ignore_ascii_case(b"social") || token.eq_ignore_ascii_case(b"subnav"),
        (6, b't') => token.eq_ignore_ascii_case(b"topbar"),
        (7, b's') => {
            token.eq_ignore_ascii_case(b"sidebar")
                || token.eq_ignore_ascii_case(b"sharing")
                || token.eq_ignore_ascii_case(b"sidenav")
        }
        (7, b'p') => {
            token.eq_ignore_ascii_case(b"popover") || token.eq_ignore_ascii_case(b"paywall")
        }
        (7, b't') => token.eq_ignore_ascii_case(b"toolbar"),
        (7, b'c') => {
            (exclude_comments && token.eq_ignore_ascii_case(b"comment"))
                || token.eq_ignore_ascii_case(b"consent")
        }
        (7, b'm') => token.eq_ignore_ascii_case(b"menubar"),
        (8, b'a') => token.eq_ignore_ascii_case(b"addtoany"),
        (8, b'm') => {
            token.eq_ignore_ascii_case(b"masthead") || token.eq_ignore_ascii_case(b"megamenu")
        }
        (8, b'o') => token.eq_ignore_ascii_case(b"onetrust"),
        (8, b'p') => token.eq_ignore_ascii_case(b"promoted"),
        (8, b's') => token.eq_ignore_ascii_case(b"sharebar"),
        (8, b'c') => exclude_comments && token.eq_ignore_ascii_case(b"comments"),
        (8, b'v') => token.eq_ignore_ascii_case(b"visually"),
        (9, b'c') => {
            token.eq_ignore_ascii_case(b"cookiebar") || token.eq_ignore_ascii_case(b"cookiebot")
        }
        (9, b'o') => token.eq_ignore_ascii_case(b"offcanvas"),
        (9, b's') => {
            token.eq_ignore_ascii_case(b"sponsored")
                || token.eq_ignore_ascii_case(b"subscribe")
                || token.eq_ignore_ascii_case(b"sharethis")
                || token.eq_ignore_ascii_case(b"socialbar")
                || token.eq_ignore_ascii_case(b"stickynav")
        }
        (10, b'n') => {
            token.eq_ignore_ascii_case(b"navigation") || token.eq_ignore_ascii_case(b"newsletter")
        }
        (10, b'b') => token.eq_ignore_ascii_case(b"breadcrumb"),
        (10, b'p') => token.eq_ignore_ascii_case(b"pagination"),
        (10, b's') => token.eq_ignore_ascii_case(b"sharelinks"),
        (11, b'a') => token.eq_ignore_ascii_case(b"advertising"),
        (11, b'b') => token.eq_ignore_ascii_case(b"breadcrumbs"),
        (11, b's') => {
            token.eq_ignore_ascii_case(b"sharewidget") || token.eq_ignore_ascii_case(b"socialshare")
        }
        (12, b'c') => {
            token.eq_ignore_ascii_case(b"cookiebanner")
                || token.eq_ignore_ascii_case(b"cookienotice")
        }
        (12, b's') => {
            token.eq_ignore_ascii_case(b"subscription")
                || token.eq_ignore_ascii_case(b"sharebuttons")
        }
        (13, b'a') => token.eq_ignore_ascii_case(b"advertisement"),
        (15, b'r') => token.eq_ignore_ascii_case(b"recommendations"),
        _ => false,
    }
}

/// Check compound hyphen/underscore chrome pairs (e.g. `sticky-nav`, `share-widget`,
/// `right-rail`, `privacy-banner`) without risking false positives on single words
/// like `share` ("market-share") or `rail` ("railway").
#[inline]
fn is_compound_chrome_pair(prev: &[u8], cur: &[u8]) -> bool {
    if prev.is_empty() || cur.is_empty() {
        return false;
    }
    match (prev.len(), prev[0] | 0x20) {
        (5, b's') if prev.eq_ignore_ascii_case(b"share") => {
            cur.eq_ignore_ascii_case(b"widget")
                || cur.eq_ignore_ascii_case(b"buttons")
                || cur.eq_ignore_ascii_case(b"button")
                || cur.eq_ignore_ascii_case(b"links")
                || cur.eq_ignore_ascii_case(b"bar")
                || cur.eq_ignore_ascii_case(b"box")
                || cur.eq_ignore_ascii_case(b"tools")
        }
        (6, b's') if prev.eq_ignore_ascii_case(b"sticky") => {
            cur.eq_ignore_ascii_case(b"nav")
                || cur.eq_ignore_ascii_case(b"header")
                || cur.eq_ignore_ascii_case(b"bar")
                || cur.eq_ignore_ascii_case(b"footer")
        }
        (7, b'p') if prev.eq_ignore_ascii_case(b"privacy") => {
            cur.eq_ignore_ascii_case(b"banner")
                || cur.eq_ignore_ascii_case(b"notice")
                || cur.eq_ignore_ascii_case(b"modal")
        }
        (5, b'r') if prev.eq_ignore_ascii_case(b"right") => cur.eq_ignore_ascii_case(b"rail"),
        (4, b'l') if prev.eq_ignore_ascii_case(b"left") => cur.eq_ignore_ascii_case(b"rail"),
        (4, b'p') if prev.eq_ignore_ascii_case(b"post") => cur.eq_ignore_ascii_case(b"share"),
        _ => false,
    }
}

fn has_chrome_word(value: &str, exclude_toc: bool, exclude_comments: bool) -> bool {
    let bytes = value.as_bytes();
    let mut i = 0;
    let mut prev_tok: &[u8] = &[];
    while i < bytes.len() {
        while i < bytes.len() && !bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let tok = &bytes[start..i];
        if is_chrome_word(tok, exclude_toc, exclude_comments)
            || is_compound_chrome_pair(prev_tok, tok)
        {
            return true;
        }
        prev_tok = tok;
    }
    false
}

/// Whole class names only (`hidden`, `related`) plus hyphen/underscore-split
/// chrome words. Matching `hidden` inside a longer name drops visible content:
/// usgs.gov wraps data fields in `field--label--hidden`.
fn has_chrome_class(value: &str, exclude_toc: bool, exclude_comments: bool) -> bool {
    for name in value.split_whitespace() {
        let b = name.as_bytes();
        if (b.len() == 6 && b.eq_ignore_ascii_case(b"hidden"))
            || (b.len() == 7 && b.eq_ignore_ascii_case(b"related"))
            || has_chrome_word(name, exclude_toc, exclude_comments)
        {
            return true;
        }
    }
    false
}

pub(super) fn chrome_names(dom: &Dom, id: NodeId, exclude_toc: bool) -> bool {
    if dom
        .attr(id, "id")
        .is_some_and(|v| has_chrome_word(v, exclude_toc, true))
    {
        return true;
    }
    dom.attr(id, "class")
        .is_some_and(|value| has_chrome_class(value, exclude_toc, true))
}

pub(crate) fn has_excluded_ancestor(
    dom: &Dom,
    excluded: &Exclusions,
    mut id: NodeId,
    root: NodeId,
) -> bool {
    loop {
        if excluded.contains(id) {
            return true;
        }
        if id == root {
            return false;
        }
        match dom.parent(id) {
            Some(parent) => id = parent,
            None => return false,
        }
    }
}

/// Zero-allocation byte-level check matching `sanitize::excluded`'s inline `style` rules.
pub(super) fn inline_style_excludes(style: &str) -> bool {
    let mut has_abs_or_fixed = false;
    let mut has_offscreen_or_clip = false;
    for decl in style.split(';') {
        let Some((raw_prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = raw_prop.trim();
        let Some(&first) = prop.as_bytes().first() else {
            continue;
        };
        let first_lc = first | 0x20;
        if !matches!(
            first_lc,
            b'd' | b'v' | b'c' | b'o' | b'f' | b'p' | b'l' | b't'
        ) {
            continue;
        }
        let mut val_trimmed = raw_val.trim();
        // Strip trailing `!important` (allowing spaces before/after `!`).
        if let Some(split_at) = val_trimmed.len().checked_sub(9) {
            if split_at >= 1
                && val_trimmed
                    .get(split_at..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
            {
                let before = val_trimmed[..split_at].trim_end();
                if let Some(before_bang) = before.strip_suffix('!') {
                    val_trimmed = before_bang.trim_end();
                }
            }
        }
        match first_lc {
            b'd' if eq_icase_no_ws(prop, b"display") && eq_icase_no_ws(val_trimmed, b"none") => {
                return true;
            }
            b'v' if eq_icase_no_ws(prop, b"visibility")
                && eq_icase_no_ws(val_trimmed, b"hidden") =>
            {
                return true;
            }
            b'c' => {
                if eq_icase_no_ws(prop, b"content-visibility")
                    && eq_icase_no_ws(val_trimmed, b"hidden")
                {
                    return true;
                }
                if eq_icase_no_ws(prop, b"clip") && starts_icase_no_ws(val_trimmed, b"rect(0") {
                    has_offscreen_or_clip = true;
                    if has_abs_or_fixed {
                        return true;
                    }
                }
            }
            b'o' if eq_icase_no_ws(prop, b"opacity") && eq_icase_no_ws(val_trimmed, b"0") => {
                return true;
            }
            b'f' if eq_icase_no_ws(prop, b"font-size") && eq_icase_no_ws(val_trimmed, b"0") => {
                return true;
            }
            b'p' if eq_icase_no_ws(prop, b"position")
                && (eq_icase_no_ws(val_trimmed, b"absolute")
                    || eq_icase_no_ws(val_trimmed, b"fixed")) =>
            {
                has_abs_or_fixed = true;
                if has_offscreen_or_clip {
                    return true;
                }
            }
            b'l' if eq_icase_no_ws(prop, b"left") && starts_icase_no_ws(val_trimmed, b"-9999") => {
                has_offscreen_or_clip = true;
                if has_abs_or_fixed {
                    return true;
                }
            }
            b't' if eq_icase_no_ws(prop, b"top") && starts_icase_no_ws(val_trimmed, b"-9999") => {
                has_offscreen_or_clip = true;
                if has_abs_or_fixed {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}
