//! Donation, newsletter, sharing and cookie blocks.

use super::*;

pub(super) fn non_ws_chars(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

const BP_DONATION: u8 = 1 << 0;
const BP_NEWSLETTER: u8 = 1 << 1;
const BP_RELATED: u8 = 1 << 2;
const BP_SHARE: u8 = 1 << 3;
const BP_COOKIE: u8 = 1 << 4;

#[inline]
fn match_ascii_word_at(bytes: &[u8], i: usize, needle_lower: &[u8]) -> bool {
    let end = i + needle_lower.len();
    end <= bytes.len()
        && bytes[i..end].eq_ignore_ascii_case(needle_lower)
        && (end == bytes.len() || !bytes[end].is_ascii_alphanumeric())
}

pub(super) fn boilerplate_flags(text: &str) -> u8 {
    const ALL_FLAGS: u8 = BP_DONATION | BP_NEWSLETTER | BP_RELATED | BP_SHARE | BP_COOKIE;
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut flags = 0u8;
    let mut prev_alnum = false;
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        if b < 0x80 {
            if !prev_alnum {
                match b | 0x20 {
                    b'a' if flags & BP_COOKIE == 0 => {
                        if match_ascii_word_at(bytes, i, b"accept all cookies")
                            || match_ascii_word_at(bytes, i, b"accept cookies")
                        {
                            flags |= BP_COOKIE;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                    }
                    b'c' => {
                        if flags & BP_COOKIE == 0
                            && (match_ascii_word_at(bytes, i, b"cookie preferences")
                                || match_ascii_word_at(bytes, i, b"cookie settings")
                                || match_ascii_word_at(bytes, i, b"cookie policy"))
                        {
                            flags |= BP_COOKIE;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                        if flags & BP_SHARE == 0 && match_ascii_word_at(bytes, i, b"copy link") {
                            flags |= BP_SHARE;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                        if flags & BP_COOKIE == 0
                            && (match_ascii_word_at(
                                bytes,
                                i,
                                b"cookie\xe3\x82\x92\xe4\xbd\xbf\xe7\x94\xa8",
                            ) || match_ascii_word_at(
                                bytes,
                                i,
                                b"cookie\xe3\x81\xae\xe4\xbd\xbf\xe7\x94\xa8",
                            ) || match_ascii_word_at(
                                bytes,
                                i,
                                b"cookie\xe3\x81\xae\xe8\xa8\xad\xe5\xae\x9a",
                            ))
                        {
                            flags |= BP_COOKIE;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                    }
                    b'd' if flags & BP_DONATION == 0 => {
                        if match_ascii_word_at(bytes, i, b"donate")
                            || match_ascii_word_at(bytes, i, b"donation")
                        {
                            flags |= BP_DONATION;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                    }
                    b'm' if flags & BP_COOKIE == 0 => {
                        if match_ascii_word_at(bytes, i, b"manage cookies") {
                            flags |= BP_COOKIE;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                    }
                    b's' => {
                        if flags & BP_NEWSLETTER == 0
                            && (match_ascii_word_at(bytes, i, b"subscribe")
                                || match_ascii_word_at(bytes, i, b"sign up"))
                        {
                            flags |= BP_NEWSLETTER;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                        if flags & BP_SHARE == 0
                            && (match_ascii_word_at(bytes, i, b"share this")
                                || match_ascii_word_at(bytes, i, b"share on")
                                || match_ascii_word_at(bytes, i, b"share via"))
                        {
                            flags |= BP_SHARE;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                    }
                    b'n' if flags & BP_NEWSLETTER == 0 => {
                        if match_ascii_word_at(bytes, i, b"newsletter") {
                            flags |= BP_NEWSLETTER;
                            if flags == ALL_FLAGS {
                                return flags;
                            }
                        }
                    }
                    b'r' if flags & BP_RELATED == 0
                        && match_ascii_word_at(bytes, i, b"related articles") =>
                    {
                        flags |= BP_RELATED;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    }
                    b'u' if flags & BP_COOKIE == 0
                        && match_ascii_word_at(bytes, i, b"uses cookies") =>
                    {
                        flags |= BP_COOKIE;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    }
                    b'w' if flags & BP_COOKIE == 0
                        && match_ascii_word_at(bytes, i, b"we use cookies") =>
                    {
                        flags |= BP_COOKIE;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    }
                    _ => {}
                }
            }
            prev_alnum = b.is_ascii_alphanumeric();
            i += 1;
        } else {
            prev_alnum = false;
            let rest = &bytes[i..];
            match b {
                0xE5 => {
                    if flags & BP_DONATION == 0 && rest.starts_with("寄付".as_bytes()) {
                        flags |= BP_DONATION;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    } else if flags & BP_SHARE == 0 && rest.starts_with("共有".as_bytes()) {
                        flags |= BP_SHARE;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    }
                }
                0xE3 => {
                    if flags & BP_NEWSLETTER == 0 && rest.starts_with("ニュースレター".as_bytes())
                    {
                        flags |= BP_NEWSLETTER;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    } else if flags & BP_COOKIE == 0
                        && (rest.starts_with("クッキーを使用".as_bytes())
                            || rest.starts_with("クッキーの設定".as_bytes()))
                    {
                        flags |= BP_COOKIE;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    } else if flags & BP_SHARE == 0
                        && (rest.starts_with("この記事をシェア".as_bytes())
                            || rest.starts_with("リンクをコピー".as_bytes()))
                    {
                        flags |= BP_SHARE;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    }
                }
                0xE7 => {
                    if flags & BP_NEWSLETTER == 0 && rest.starts_with("登録".as_bytes()) {
                        flags |= BP_NEWSLETTER;
                        if flags == ALL_FLAGS {
                            return flags;
                        }
                    }
                }
                0xE9 if flags & BP_RELATED == 0 && rest.starts_with("関連記事".as_bytes()) => {
                    flags |= BP_RELATED;
                    if flags == ALL_FLAGS {
                        return flags;
                    }
                }
                _ => {}
            }
            // Advance past the full UTF-8 multi-byte sequence (always in-bounds for valid `&str`).
            i += if b < 0xE0 {
                2
            } else if b < 0xF0 {
                3
            } else {
                4
            };
        }
    }
    flags
}

pub(super) fn push_boilerplate_reasons(flags: u8, reasons: &mut Vec<&'static str>) {
    if flags & BP_DONATION != 0 {
        reasons.push("donation");
    }
    if flags & BP_NEWSLETTER != 0 {
        reasons.push("newsletter_signup");
    }
    if flags & BP_RELATED != 0 {
        reasons.push("related_articles");
    }
    if flags & BP_SHARE != 0 {
        reasons.push("share_prompt");
    }
    if flags & BP_COOKIE != 0 {
        reasons.push("cookie_banner");
    }
}

/// Collect visible text of a candidate block plus text/labels from embedded
/// `<form>`/`<button>`/`<input>` controls (which `Exclusions::new` excludes).
pub(super) fn block_text_with_controls_into(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    out: &mut String,
    stack: &mut Vec<TextFrame>,
    node_stack: &mut Vec<NodeId>,
) {
    visible_text_into(dom, excluded, id, out, stack);
    node_stack.clear();
    node_stack.push(id);
    while let Some(desc) = node_stack.pop() {
        let node = dom.node(desc);
        if node.kind == NodeKind::Element {
            let tag = node.tag.as_ref();
            if tag == "button" {
                let btn_mark = node_stack.len();
                for &child in dom.children(desc).iter().rev() {
                    node_stack.push(child);
                }
                while node_stack.len() > btn_mark {
                    let c = node_stack.pop().unwrap();
                    let cnode = dom.node(c);
                    if cnode.kind == NodeKind::Text {
                        push_normalized_ws(&cnode.data, out);
                    } else if cnode.kind == NodeKind::Element {
                        for &gc in dom.children(c).iter().rev() {
                            node_stack.push(gc);
                        }
                    }
                }
                continue;
            } else if tag == "input" {
                for (name, val) in &node.attrs {
                    if matches!(name.as_ref(), "placeholder" | "value" | "aria-label") {
                        push_normalized_ws(val, out);
                    }
                }
                continue;
            }
        }
        for &child in dom.children(desc).iter().rev() {
            node_stack.push(child);
        }
    }
}

fn has_cta_keyword(text: &str) -> bool {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut prev_alnum = false;
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b < 0x80 {
            if !prev_alnum {
                let matched = match b | 0x20 {
                    b'a' => {
                        match_ascii_word_at(bytes, i, b"accept")
                            || match_ascii_word_at(bytes, i, b"accept all")
                    }
                    b'c' => {
                        match_ascii_word_at(bytes, i, b"cookie settings")
                            || match_ascii_word_at(bytes, i, b"cookie preferences")
                    }
                    b'd' => {
                        match_ascii_word_at(bytes, i, b"donate")
                            || match_ascii_word_at(bytes, i, b"donation")
                    }
                    b'm' => match_ascii_word_at(bytes, i, b"manage cookies"),
                    b's' => {
                        match_ascii_word_at(bytes, i, b"subscribe")
                            || match_ascii_word_at(bytes, i, b"sign up")
                            || match_ascii_word_at(bytes, i, b"signup")
                            || match_ascii_word_at(bytes, i, b"share")
                            || match_ascii_word_at(bytes, i, b"sharer")
                    }
                    b'n' => match_ascii_word_at(bytes, i, b"newsletter"),
                    b'r' => {
                        match_ascii_word_at(bytes, i, b"register")
                            || match_ascii_word_at(bytes, i, b"reject")
                    }
                    b't' => match_ascii_word_at(bytes, i, b"tweet"),
                    _ => false,
                };
                if matched {
                    return true;
                }
            }
            prev_alnum = b.is_ascii_alphanumeric();
        } else {
            prev_alnum = false;
            let rest = &bytes[i..];
            match b {
                0xE5 => {
                    if rest.starts_with("寄付".as_bytes())
                        || rest.starts_with("共有".as_bytes())
                        || rest.starts_with("同意".as_bytes())
                    {
                        return true;
                    }
                }
                0xE3 => {
                    if rest.starts_with("ニュースレター".as_bytes())
                        || rest.starts_with("シェア".as_bytes())
                    {
                        return true;
                    }
                }
                0xE6 if rest.starts_with("拒否".as_bytes()) => {
                    return true;
                }
                0xE7 if rest.starts_with("登録".as_bytes()) => {
                    return true;
                }
                _ => {}
            }
        }
        i += 1;
    }
    false
}

pub(super) fn block_has_cta_link(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    scratch: &mut String,
    stack: &mut Vec<TextFrame>,
    node_stack: &mut Vec<NodeId>,
) -> bool {
    node_stack.clear();
    node_stack.push(id);
    while let Some(desc) = node_stack.pop() {
        if excluded.contains(desc) {
            continue;
        }
        let node = dom.node(desc);
        if node.kind == NodeKind::Element {
            if node.tag.as_ref() == "a" {
                visible_text_into(dom, excluded, desc, scratch, stack);
                if has_cta_keyword(scratch) {
                    return true;
                }
                if let Some(href) = dom.attr(desc, "href") {
                    if has_cta_keyword(href) {
                        return true;
                    }
                }
            }
            for &child in dom.children(desc).iter().rev() {
                node_stack.push(child);
            }
        }
    }
    false
}
