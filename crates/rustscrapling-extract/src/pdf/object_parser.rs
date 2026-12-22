//! The low-level object parser.

use super::*;

// ---------------------------------------------------------------------------
// Low-level PDF object parser
// ---------------------------------------------------------------------------

fn is_ws(b: u8) -> bool {
    matches!(b, 0x00 | b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

pub(super) fn is_delimiter_or_ws(b: u8) -> bool {
    is_ws(b) || is_delimiter(b)
}

pub(super) fn is_boundary(b: Option<u8>) -> bool {
    match b {
        None => true,
        Some(ch) => is_delimiter_or_ws(ch),
    }
}

pub(super) fn skip_ws_and_comments(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if is_ws(b) {
            *pos += 1;
        } else if b == b'%' {
            while *pos < bytes.len() && bytes[*pos] != b'\n' && bytes[*pos] != b'\r' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
}

pub(super) fn advance_token_or_line(bytes: &[u8], pos: &mut usize) {
    if *pos < bytes.len() {
        if is_delimiter(bytes[*pos]) {
            *pos += 1;
        } else {
            while *pos < bytes.len() && !is_delimiter_or_ws(bytes[*pos]) {
                *pos += 1;
            }
        }
    }
}

pub(super) fn read_int(bytes: &[u8], pos: &mut usize) -> Option<i64> {
    let start = *pos;
    if *pos < bytes.len() && matches!(bytes[*pos], b'+' | b'-') {
        *pos += 1;
    }
    let digits_start = *pos;
    while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos == digits_start || !is_boundary(bytes.get(*pos).copied()) {
        *pos = start;
        return None;
    }
    std::str::from_utf8(&bytes[start..*pos]).ok()?.parse().ok()
}

pub(super) fn try_parse_obj_header(bytes: &[u8], pos: &mut usize) -> Option<(u32, u16)> {
    let saved = *pos;
    let obj_num = read_int(bytes, pos)?;
    if obj_num < 0 {
        *pos = saved;
        return None;
    }
    skip_ws_and_comments(bytes, pos);
    let gen_num = read_int(bytes, pos)?;
    if gen_num < 0 || gen_num > u16::MAX as i64 {
        *pos = saved;
        return None;
    }
    skip_ws_and_comments(bytes, pos);
    if bytes[*pos..].starts_with(b"obj") && is_boundary(bytes.get(*pos + 3).copied()) {
        *pos += 3;
        return Some((obj_num as u32, gen_num as u16));
    }
    *pos = saved;
    None
}

pub(super) fn parse_object(bytes: &[u8], pos: &mut usize, depth: usize) -> Option<Obj> {
    if depth > MAX_RESOLVE_DEPTH {
        return None;
    }
    skip_ws_and_comments(bytes, pos);
    if *pos >= bytes.len() {
        return None;
    }
    match bytes[*pos] {
        b'<' => {
            if bytes[*pos..].starts_with(b"<<") {
                let dict = parse_dict(bytes, pos, depth + 1)?;
                // Check if followed by `stream`
                let saved = *pos;
                skip_ws_and_comments(bytes, pos);
                if bytes[*pos..].starts_with(b"stream")
                    && matches!(bytes.get(*pos + 6), Some(b'\r' | b'\n'))
                {
                    *pos += 6;
                    if bytes.get(*pos) == Some(&b'\r') && bytes.get(*pos + 1) == Some(&b'\n') {
                        *pos += 2;
                    } else if matches!(bytes.get(*pos), Some(b'\r' | b'\n')) {
                        *pos += 1;
                    }
                    let data = read_stream_data(bytes, pos, &dict);
                    return Some(Obj::Stream { dict, data });
                }
                *pos = saved;
                Some(Obj::Dict(dict))
            } else {
                Some(Obj::Str(parse_hex_string(bytes, pos)))
            }
        }
        b'(' => Some(Obj::Str(parse_literal_string(bytes, pos))),
        b'/' => Some(Obj::Name(parse_name(bytes, pos))),
        b'[' => {
            *pos += 1;
            let mut arr = Vec::new();
            while *pos < bytes.len() {
                skip_ws_and_comments(bytes, pos);
                if *pos >= bytes.len() || bytes[*pos] == b']' {
                    if *pos < bytes.len() {
                        *pos += 1;
                    }
                    break;
                }
                if let Some(item) = parse_object(bytes, pos, depth + 1) {
                    arr.push(item);
                } else {
                    *pos += 1;
                }
            }
            Some(Obj::Array(arr))
        }
        b'0'..=b'9' | b'+' | b'-' | b'.' => {
            let start = *pos;
            while *pos < bytes.len() && !is_delimiter_or_ws(bytes[*pos]) {
                *pos += 1;
            }
            let token = std::str::from_utf8(&bytes[start..*pos]).ok()?;
            if let Ok(int_val) = token.parse::<i64>() {
                // Check if this is an indirect reference `<num> <gen> R`
                if int_val >= 0 {
                    let after_first = *pos;
                    skip_ws_and_comments(bytes, pos);
                    if let Some(gen_val) = read_int(bytes, pos) {
                        if gen_val >= 0 && gen_val <= u16::MAX as i64 {
                            skip_ws_and_comments(bytes, pos);
                            if bytes.get(*pos) == Some(&b'R')
                                && is_boundary(bytes.get(*pos + 1).copied())
                            {
                                *pos += 1;
                                return Some(Obj::Ref(int_val as u32));
                            }
                        }
                    }
                    *pos = after_first;
                }
                Some(Obj::Int(int_val))
            } else if token.parse::<f64>().is_ok() {
                Some(Obj::Real)
            } else {
                None
            }
        }
        _ => {
            let start = *pos;
            while *pos < bytes.len() && !is_delimiter_or_ws(bytes[*pos]) {
                *pos += 1;
            }
            match &bytes[start..*pos] {
                b"true" => Some(Obj::Bool(true)),
                b"false" => Some(Obj::Bool(false)),
                b"null" => Some(Obj::Null),
                _ => None,
            }
        }
    }
}

pub(super) fn parse_dict(
    bytes: &[u8],
    pos: &mut usize,
    depth: usize,
) -> Option<BTreeMap<String, Obj>> {
    if !bytes[*pos..].starts_with(b"<<") {
        return None;
    }
    *pos += 2;
    let mut dict = BTreeMap::new();
    while *pos < bytes.len() {
        skip_ws_and_comments(bytes, pos);
        if *pos >= bytes.len() {
            break;
        }
        if bytes[*pos..].starts_with(b">>") {
            *pos += 2;
            return Some(dict);
        }
        if bytes[*pos] != b'/' {
            advance_token_or_line(bytes, pos);
            continue;
        }
        let key = parse_name(bytes, pos);
        if let Some(val) = parse_object(bytes, pos, depth + 1) {
            dict.insert(key, val);
        }
    }
    Some(dict)
}

fn read_stream_data(bytes: &[u8], pos: &mut usize, dict: &BTreeMap<String, Obj>) -> Vec<u8> {
    let start = *pos;
    // Use direct integer `/Length` when valid and followed by `endstream`.
    if let Some(length) = dict.get("Length").and_then(Obj::as_int) {
        if length >= 0 {
            let end = start.saturating_add(length as usize);
            if end <= bytes.len() {
                let mut probe = end;
                while probe < bytes.len() && matches!(bytes[probe], b'\r' | b'\n' | b' ') {
                    probe += 1;
                }
                if bytes[probe..].starts_with(b"endstream") {
                    *pos = probe + 9;
                    return bytes[start..end].to_vec();
                }
            }
        }
    }
    // Fallback: scan for `endstream`.
    if let Some(rel) = find_subslice(&bytes[start..], b"endstream") {
        let mut end = start + rel;
        if end > start && bytes[end - 1] == b'\n' {
            end -= 1;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
        } else if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        *pos = start + rel + 9;
        return bytes[start..end].to_vec();
    }
    *pos = bytes.len();
    bytes[start..].to_vec()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(super) fn parse_name(bytes: &[u8], pos: &mut usize) -> String {
    if *pos < bytes.len() && bytes[*pos] == b'/' {
        *pos += 1;
    }
    let mut out = Vec::new();
    while *pos < bytes.len() && !is_delimiter_or_ws(bytes[*pos]) {
        if bytes[*pos] == b'#' && *pos + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[*pos + 1]), hex_val(bytes[*pos + 2])) {
                out.push((hi << 4) | lo);
                *pos += 3;
                continue;
            }
        }
        out.push(bytes[*pos]);
        *pos += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn parse_literal_string(bytes: &[u8], pos: &mut usize) -> Vec<u8> {
    if *pos < bytes.len() && bytes[*pos] == b'(' {
        *pos += 1;
    }
    let mut out = Vec::new();
    let mut depth = 1usize;
    while *pos < bytes.len() && depth > 0 {
        let b = bytes[*pos];
        *pos += 1;
        match b {
            b'\\' => {
                if *pos >= bytes.len() {
                    break;
                }
                let esc = bytes[*pos];
                *pos += 1;
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'(' => out.push(b'('),
                    b')' => out.push(b')'),
                    b'\\' => out.push(b'\\'),
                    b'\r' => {
                        if bytes.get(*pos) == Some(&b'\n') {
                            *pos += 1;
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut val = (esc - b'0') as u16;
                        for _ in 0..2 {
                            if let Some(&d) = bytes.get(*pos) {
                                if (b'0'..=b'7').contains(&d) {
                                    val = val * 8 + (d - b'0') as u16;
                                    *pos += 1;
                                } else {
                                    break;
                                }
                            }
                        }
                        out.push((val & 0xFF) as u8);
                    }
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b'(');
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    out.push(b')');
                }
            }
            b'\r' => {
                // PDF spec §7.3.4.2: CR or CRLF in literal string normalizes to LF.
                if bytes.get(*pos) == Some(&b'\n') {
                    *pos += 1;
                }
                out.push(b'\n');
            }
            other => out.push(other),
        }
    }
    out
}

pub(super) fn parse_hex_string(bytes: &[u8], pos: &mut usize) -> Vec<u8> {
    if *pos < bytes.len() && bytes[*pos] == b'<' {
        *pos += 1;
    }
    let mut nibbles = Vec::new();
    while *pos < bytes.len() {
        let b = bytes[*pos];
        *pos += 1;
        if b == b'>' {
            break;
        }
        if let Some(v) = hex_val(b) {
            nibbles.push(v);
        }
    }
    let mut out = Vec::with_capacity(nibbles.len().div_ceil(2));
    let mut i = 0;
    while i < nibbles.len() {
        let hi = nibbles[i];
        let lo = if i + 1 < nibbles.len() {
            nibbles[i + 1]
        } else {
            0
        };
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

pub(super) fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
