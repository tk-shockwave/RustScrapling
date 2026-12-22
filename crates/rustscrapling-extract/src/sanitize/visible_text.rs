//! The text of a page as a reader sees it.

use super::*;

pub(crate) enum TextFrame {
    Enter(NodeId),
    Space,
}

/// Returns the UTF-8 byte length of a Unicode `White_Space` character starting
/// at `bytes[i]`, or `0` if `bytes[i]` does not start a whitespace character.
///
/// Covers the complete Unicode `White_Space` property at raw byte speed without
/// UTF-8 decoding non-whitespace multibyte sequences (such as CJK text).
#[inline(always)]
pub(super) fn unicode_ws_len_at(bytes: &[u8], i: usize) -> usize {
    let b = bytes[i];
    if b < 0x80 {
        return usize::from(b == b' ' || (0x09..=0x0d).contains(&b));
    }
    match b {
        0xC2 => usize::from(bytes.get(i + 1).is_some_and(|&b1| b1 == 0xA0 || b1 == 0x85)) * 2,
        0xE1 => usize::from(bytes.get(i + 1..i + 3) == Some(&[0x9A, 0x80])) * 3,
        0xE2 => {
            if let Some(&[b1, b2]) = bytes.get(i + 1..i + 3) {
                if (b1 == 0x80 && ((0x80..=0x8A).contains(&b2) || matches!(b2, 0xA8 | 0xA9 | 0xAF)))
                    || (b1 == 0x81 && b2 == 0x9F)
                {
                    return 3;
                }
            }
            0
        }
        0xE3 => usize::from(bytes.get(i + 1..i + 3) == Some(&[0x80, 0x80])) * 3,
        _ => 0,
    }
}

#[inline(always)]
pub(super) fn ends_with_unicode_ws(bytes: &[u8]) -> bool {
    let len = bytes.len();
    if len == 0 {
        return false;
    }
    let last = bytes[len - 1];
    if last < 0x80 {
        return last == b' ' || (0x09..=0x0d).contains(&last);
    }
    if len >= 2 && bytes[len - 2] == 0xC2 && (last == 0xA0 || last == 0x85) {
        return true;
    }
    if len >= 3 {
        let lead = bytes[len - 3];
        if matches!(lead, 0xE1..=0xE3) {
            return unicode_ws_len_at(bytes, len - 3) == 3;
        }
    }
    false
}

/// Fast byte-level check matching `s.chars().any(|c| !c.is_whitespace())`.
#[inline]
pub(super) fn has_non_unicode_ws(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ws = unicode_ws_len_at(bytes, i);
        if ws == 0 {
            return true;
        }
        i += ws;
    }
    false
}

#[inline]
pub(super) fn push_normalized_ws(chunk: &str, out: &mut String) {
    let bytes = chunk.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len {
            let ws = unicode_ws_len_at(bytes, i);
            if ws == 0 {
                break;
            }
            i += ws;
        }
        if i >= len {
            break;
        }
        let start = i;
        while i < len {
            let ws = unicode_ws_len_at(bytes, i);
            if ws != 0 {
                if bytes[i] == b' ' && i + 1 < len && unicode_ws_len_at(bytes, i + 1) == 0 {
                    i += 2;
                    continue;
                }
                break;
            }
            i += 1;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&chunk[start..i]);
    }
}

pub(crate) fn visible_text_into(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    out: &mut String,
    stack: &mut Vec<TextFrame>,
) {
    out.clear();
    stack.clear();
    stack.push(TextFrame::Enter(id));
    let mut need_space = false;
    while let Some(frame) = stack.pop() {
        match frame {
            TextFrame::Space => {
                if !out.is_empty() {
                    need_space = true;
                }
            }
            TextFrame::Enter(cur) => {
                if excluded.contains(cur) {
                    continue;
                }
                let node = dom.node(cur);
                if node.kind == NodeKind::Text {
                    let s = node.data.as_str();
                    let bytes = s.as_bytes();
                    if bytes.is_empty() {
                        continue;
                    }
                    let starts_ws = unicode_ws_len_at(bytes, 0) != 0;
                    let ends_ws = ends_with_unicode_ws(bytes);
                    if starts_ws && !out.is_empty() {
                        need_space = true;
                    }
                    let len = bytes.len();
                    let mut i = 0;
                    let mut pushed_any = false;
                    while i < len {
                        while i < len {
                            let ws = unicode_ws_len_at(bytes, i);
                            if ws == 0 {
                                break;
                            }
                            i += ws;
                        }
                        if i >= len {
                            break;
                        }
                        let start = i;
                        while i < len {
                            let ws = unicode_ws_len_at(bytes, i);
                            if ws != 0 {
                                if bytes[i] == b' '
                                    && i + 1 < len
                                    && unicode_ws_len_at(bytes, i + 1) == 0
                                {
                                    i += 2;
                                    continue;
                                }
                                break;
                            }
                            i += 1;
                        }
                        if need_space || pushed_any {
                            out.push(' ');
                        }
                        out.push_str(&s[start..i]);
                        need_space = false;
                        pushed_any = true;
                    }
                    if ends_ws && !out.is_empty() {
                        need_space = true;
                    }
                    continue;
                }
                let tag = node.tag.as_ref();
                if tag == "br" && !out.is_empty() {
                    need_space = true;
                }
                if is_block_tag(tag) {
                    stack.push(TextFrame::Space);
                }
                for &child in dom.children(cur).iter().rev() {
                    stack.push(TextFrame::Enter(child));
                }
            }
        }
    }
}

pub(crate) fn visible_text(dom: &Dom, excluded: &Exclusions, id: NodeId) -> String {
    let mut out = String::with_capacity(64);
    let mut stack = Vec::with_capacity(16);
    visible_text_into(dom, excluded, id, &mut out, &mut stack);
    out
}

pub(crate) fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, word) in text.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

pub(crate) fn plain_text(dom: &Dom, excluded: &Exclusions, id: NodeId) -> String {
    plain_text_with_capacity(dom, excluded, id, 2048)
}

#[inline]
fn push_plain_segment(
    seg: &str,
    out: &mut String,
    need_newline: &mut bool,
    need_space: &mut bool,
    track_edge_ws: bool,
) {
    let bytes = seg.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return;
    }
    let starts_ws = track_edge_ws && unicode_ws_len_at(bytes, 0) != 0;
    let ends_ws = track_edge_ws && ends_with_unicode_ws(bytes);
    if starts_ws && !out.is_empty() && !*need_newline {
        *need_space = true;
    }
    let mut i = 0;
    let mut pushed_any = false;
    while i < len {
        while i < len {
            let ws = unicode_ws_len_at(bytes, i);
            if ws == 0 {
                break;
            }
            i += ws;
        }
        if i >= len {
            break;
        }
        let start = i;
        while i < len {
            let ws = unicode_ws_len_at(bytes, i);
            if ws != 0 {
                if bytes[i] == b' ' && i + 1 < len && unicode_ws_len_at(bytes, i + 1) == 0 {
                    i += 2;
                    continue;
                }
                break;
            }
            i += 1;
        }
        if *need_newline {
            out.push('\n');
            *need_newline = false;
        } else if *need_space || pushed_any {
            out.push(' ');
            *need_space = false;
        }
        out.push_str(&seg[start..i]);
        pushed_any = true;
    }
    if (ends_ws && !out.is_empty() && !*need_newline) || (!track_edge_ws && pushed_any) {
        *need_space = true;
    }
}

pub(crate) fn plain_text_with_capacity(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    expected_bytes: usize,
) -> String {
    let mut out = String::with_capacity(expected_bytes.max(2048));
    enum Frame {
        Enter(NodeId),
        Newline,
    }
    let mut stack = Vec::with_capacity(64);
    stack.push(Frame::Enter(id));
    let mut need_newline = false;
    let mut need_space = false;
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Newline => {
                if !out.is_empty() {
                    need_newline = true;
                    need_space = false;
                }
            }
            Frame::Enter(cur) => {
                if excluded.contains(cur) {
                    continue;
                }
                let node = dom.node(cur);
                if node.kind == NodeKind::Text {
                    let s = node.data.as_str();
                    let bytes = s.as_bytes();
                    // Fast path: most text nodes have no embedded CR/LF.
                    if let Some(first_nl) = bytes.iter().position(|&b| b == b'\n' || b == b'\r') {
                        let mut start = 0usize;
                        let mut idx = first_nl;
                        while idx < bytes.len() {
                            let b = bytes[idx];
                            if b == b'\n' || b == b'\r' {
                                if start < idx {
                                    push_plain_segment(
                                        &s[start..idx],
                                        &mut out,
                                        &mut need_newline,
                                        &mut need_space,
                                        false,
                                    );
                                }
                                if b == b'\r' && bytes.get(idx + 1) == Some(&b'\n') {
                                    idx += 1;
                                }
                                if !out.is_empty() {
                                    need_newline = true;
                                    need_space = false;
                                }
                                start = idx + 1;
                            }
                            idx += 1;
                        }
                        if start < bytes.len() {
                            push_plain_segment(
                                &s[start..],
                                &mut out,
                                &mut need_newline,
                                &mut need_space,
                                true,
                            );
                        }
                    } else {
                        push_plain_segment(s, &mut out, &mut need_newline, &mut need_space, true);
                    }
                    continue;
                }
                let tag = node.tag.as_ref();
                if tag == "br" && !out.is_empty() {
                    need_newline = true;
                    need_space = false;
                }
                if is_block_tag(tag) {
                    stack.push(Frame::Newline);
                }
                for &child in dom.children(cur).iter().rev() {
                    stack.push(Frame::Enter(child));
                }
            }
        }
    }
    out
}
