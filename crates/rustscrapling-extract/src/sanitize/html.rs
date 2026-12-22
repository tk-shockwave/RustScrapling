//! Sanitized HTML output.

use super::*;

const ESCAPE_HTML_LUT: [u8; 256] = {
    let mut t = [0u8; 256];
    t[b'&' as usize] = 1;
    t[b'<' as usize] = 2;
    t[b'>' as usize] = 3;
    t[b'"' as usize] = 4;
    t[b'\'' as usize] = 5;
    t
};

#[inline(always)]
fn swar_has_zero(v: u64) -> bool {
    v.wrapping_sub(0x0101_0101_0101_0101) & !v & 0x8080_8080_8080_8080 != 0
}

#[inline(always)]
fn swar_has_html_escape(w: u64) -> bool {
    swar_has_zero(w ^ 0x2626_2626_2626_2626) // '&'
        | swar_has_zero(w ^ 0x3C3C_3C3C_3C3C_3C3C) // '<'
        | swar_has_zero(w ^ 0x3E3E_3E3E_3E3E_3E3E) // '>'
        | swar_has_zero(w ^ 0x2222_2222_2222_2222) // '"'
        | swar_has_zero(w ^ 0x2727_2727_2727_2727) // '\''
}

pub(super) fn push_escaped_html(text: &str, out: &mut String) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut last = 0usize;
    let mut i = 0usize;
    while i < len {
        while i + 8 <= len {
            let w = u64::from_ne_bytes(bytes[i..i + 8].try_into().unwrap());
            if swar_has_html_escape(w) {
                break;
            }
            i += 8;
        }
        let end = (i + 8).min(len);
        while i < end {
            let kind = ESCAPE_HTML_LUT[bytes[i] as usize];
            if kind != 0 {
                if last < i {
                    out.push_str(&text[last..i]);
                }
                let esc = match kind {
                    1 => "&amp;",
                    2 => "&lt;",
                    3 => "&gt;",
                    4 => "&quot;",
                    _ => "&#39;",
                };
                out.push_str(esc);
                last = i + 1;
            }
            i += 1;
        }
    }
    if last < len {
        out.push_str(&text[last..]);
    }
}

#[inline]
pub(super) fn eq_icase_no_ws(s: &str, target_lower: &[u8]) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() == target_lower.len() {
        return bytes.eq_ignore_ascii_case(target_lower);
    }
    if bytes.len() < target_lower.len() {
        return false;
    }
    let mut ti = 0;
    for c in s.chars() {
        if c.is_whitespace() {
            continue;
        }
        if ti >= target_lower.len()
            || !c.is_ascii()
            || !(c as u8).eq_ignore_ascii_case(&target_lower[ti])
        {
            return false;
        }
        ti += 1;
    }
    ti == target_lower.len()
}

#[inline]
pub(super) fn starts_icase_no_ws(s: &str, prefix_lower: &[u8]) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= prefix_lower.len()
        && bytes[..prefix_lower.len()].eq_ignore_ascii_case(prefix_lower)
    {
        return true;
    }
    let mut ti = 0;
    for c in s.chars() {
        if c.is_whitespace() {
            continue;
        }
        if !c.is_ascii() || !(c as u8).eq_ignore_ascii_case(&prefix_lower[ti]) {
            return false;
        }
        ti += 1;
        if ti == prefix_lower.len() {
            return true;
        }
    }
    false
}

/// Extract a clean language token (e.g. `language-rust` -> `rust`) from `<pre>`
/// or nested `<code>` class attributes so fenced code blocks keep their hint.
pub(super) fn code_language(dom: &Dom, id: NodeId) -> Option<&str> {
    let check = |node_id: NodeId| -> Option<&str> {
        let class = dom.attr(node_id, "class")?;
        for token in class.split_whitespace() {
            if let Some(lang) = token
                .strip_prefix("language-")
                .or_else(|| token.strip_prefix("lang-"))
            {
                if !lang.is_empty()
                    && lang.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'#')
                    })
                {
                    return Some(lang);
                }
            }
        }
        None
    };
    if let Some(lang) = check(id) {
        return Some(lang);
    }
    for &child in dom.children(id) {
        if dom.node(child).tag == "code" {
            if let Some(lang) = check(child) {
                return Some(lang);
            }
        }
    }
    None
}

pub(super) enum PreFrame {
    Enter(NodeId),
    CloseLineBlock(usize),
}

/// Flatten `<pre>` contents into `buf` so syntax-highlighter wrappers
/// (`<div class="cm-line">`, `<span class="line">`, `<br>`) do not turn into
/// blank lines and trailing double-space hard breaks during HTML->Markdown.
pub(super) fn flatten_pre_text_into<'a>(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    buf: &'a mut String,
    stack: &mut Vec<PreFrame>,
) -> &'a str {
    buf.clear();
    stack.clear();
    for &child in dom.children(id).iter().rev() {
        stack.push(PreFrame::Enter(child));
    }
    while let Some(frame) = stack.pop() {
        match frame {
            PreFrame::CloseLineBlock(before) => {
                if buf.len() > before && !buf.ends_with('\n') {
                    buf.push('\n');
                }
            }
            PreFrame::Enter(cur) => {
                if excluded.contains(cur) {
                    continue;
                }
                let node = dom.node(cur);
                match node.kind {
                    NodeKind::Text => buf.push_str(&node.data),
                    NodeKind::Element => {
                        let tag = node.tag.as_ref();
                        if tag == "br" {
                            buf.push('\n');
                            continue;
                        }
                        let is_line_block = matches!(tag, "div" | "p" | "li" | "tr");
                        let before = buf.len();
                        if is_line_block && !buf.is_empty() && !buf.ends_with('\n') {
                            buf.push('\n');
                        }
                        if is_line_block {
                            stack.push(PreFrame::CloseLineBlock(before));
                        }
                        for &child in dom.children(cur).iter().rev() {
                            stack.push(PreFrame::Enter(child));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if buf.as_bytes().contains(&b'\r') {
        let mut normalized = String::with_capacity(buf.len());
        let bytes = buf.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\r' {
                normalized.push('\n');
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                i += 1;
            } else {
                let start = i;
                while i < bytes.len() && bytes[i] != b'\r' {
                    i += 1;
                }
                normalized.push_str(&buf[start..i]);
            }
        }
        *buf = normalized;
    }
    buf.trim_matches('\n')
}

/// Maximum open element nesting depth emitted by [`sanitized_html_with_base`] so
/// downstream HTML consumers cannot overflow the stack on adversarial HTML
/// trees (#217). Inner text past this depth is preserved flattened without
/// wrapper tags.
pub(super) const MAX_HTML_NESTING_DEPTH: usize = 128;

pub(crate) fn sanitized_html_with_base(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    base_url: Option<&ParsedBaseUrl>,
) -> String {
    let mut output = String::with_capacity(4096.max(dom.nodes.len() * 16));
    let mut pre_buf = String::new();
    let mut pre_stack = Vec::new();
    let mut link_stack = Vec::new();
    let mut link_text = String::new();
    enum Frame<'a> {
        Enter(NodeId, usize),
        Close(&'a str),
    }
    let mut stack = Vec::with_capacity(64);
    stack.push(Frame::Enter(id, 0));
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Close(tag) => {
                output.push_str("</");
                output.push_str(tag);
                output.push('>');
            }
            Frame::Enter(cur, depth) => {
                if excluded.contains(cur) {
                    continue;
                }
                let node = dom.node(cur);
                match node.kind {
                    NodeKind::Text => {
                        push_escaped_html(&node.data, &mut output);
                        continue;
                    }
                    NodeKind::Element => {}
                    _ => continue,
                }
                // Limit renderable tags to HTML prose/formatting so a malformed DOM
                // cannot smuggle SVG/XML, foreign content, or custom active elements.
                let tag = node.tag.as_ref();
                if tag == "math"
                    || (!node.attrs.is_empty() && dom.attr(cur, "data-latex").is_some())
                {
                    if let Some((latex, _is_block)) = extract_element_math_latex(dom, cur) {
                        push_escaped_html(&latex, &mut output);
                        continue;
                    }
                }
                if tag == "pre" {
                    let code =
                        flatten_pre_text_into(dom, excluded, cur, &mut pre_buf, &mut pre_stack);
                    if !code.is_empty() {
                        if depth < MAX_HTML_NESTING_DEPTH {
                            output.push_str("<pre><code");
                            if let Some(lang) = code_language(dom, cur) {
                                output.push_str(" class=\"language-");
                                push_escaped_html(lang, &mut output);
                                output.push('"');
                            }
                            output.push('>');
                            push_escaped_html(code, &mut output);
                            output.push_str("</code></pre>");
                        } else {
                            push_escaped_html(code, &mut output);
                        }
                    }
                    continue;
                }
                if tag == "img" && is_badge_or_tracking_img(dom, cur, base_url) {
                    continue;
                }
                if tag == "a" && is_badge_only_link(dom, excluded, cur, base_url, &mut link_stack) {
                    continue;
                }
                if tag == "a"
                    && is_permalink_anchor_link(dom, excluded, cur, &mut link_text, &mut link_stack)
                {
                    continue;
                }
                let allowed = matches!(
                    tag,
                    "a" | "abbr"
                        | "article"
                        | "b"
                        | "blockquote"
                        | "br"
                        | "caption"
                        | "code"
                        | "dd"
                        | "del"
                        | "details"
                        | "div"
                        | "dl"
                        | "dt"
                        | "em"
                        | "figcaption"
                        | "figure"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "hr"
                        | "i"
                        | "img"
                        | "ins"
                        | "kbd"
                        | "li"
                        | "main"
                        | "mark"
                        | "ol"
                        | "p"
                        | "pre"
                        | "q"
                        | "s"
                        | "samp"
                        | "section"
                        | "small"
                        | "span"
                        | "strong"
                        | "sub"
                        | "summary"
                        | "sup"
                        | "table"
                        | "tbody"
                        | "td"
                        | "tfoot"
                        | "th"
                        | "thead"
                        | "time"
                        | "tr"
                        | "u"
                        | "ul"
                        | "var"
                );
                let is_void = matches!(tag, "br" | "hr" | "img");
                let emit_tag = allowed
                    && (depth < MAX_HTML_NESTING_DEPTH || is_void)
                    && !(tag == "a" && is_heading_self_anchor_link(dom, cur, base_url));
                if emit_tag {
                    output.push('<');
                    output.push_str(tag);
                    for (name, value) in &node.attrs {
                        match (tag, name.as_ref()) {
                            ("a", "href") | ("img", "src") => {
                                if let Some(url) = safe_url_ref_with_base(value, base_url) {
                                    output.push(' ');
                                    output.push_str(name);
                                    output.push_str("=\"");
                                    url.push_escaped_html_into(&mut output);
                                    output.push('"');
                                }
                            }
                            ("img", "alt") | (_, "title") | (_, "lang") => {
                                output.push(' ');
                                output.push_str(name);
                                output.push_str("=\"");
                                push_escaped_html(value.as_str(), &mut output);
                                output.push('"');
                            }
                            _ => {}
                        }
                    }
                    output.push('>');
                }
                if !is_void {
                    let child_depth = if emit_tag { depth + 1 } else { depth };
                    if emit_tag {
                        stack.push(Frame::Close(tag));
                    }
                    for &child in dom.children(cur).iter().rev() {
                        stack.push(Frame::Enter(child, child_depth));
                    }
                }
            }
        }
    }
    output
}
