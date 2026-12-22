//! Stream decoding and the content stream tokenizer.

use super::*;

// ---------------------------------------------------------------------------
// Stream decompression (bounded against zip bombs)
// ---------------------------------------------------------------------------

/// Inflates `data` (zlib, else raw deflate) into at most `max_out` bytes.
/// Also returns how many bytes every attempt produced, so the caller can
/// charge work that ended in an error.
pub(super) fn decompress_flate(data: &[u8], max_out: usize) -> (Result<Vec<u8>, PdfError>, usize) {
    let limit = (max_out as u64).saturating_add(1);
    let mut buf = Vec::new();
    let zlib_ok = ZlibDecoder::new(data)
        .take(limit)
        .read_to_end(&mut buf)
        .is_ok();
    let mut produced = buf.len();
    if !zlib_ok {
        // Fallback to raw deflate if zlib header is absent
        buf.clear();
        let deflate_res = DeflateDecoder::new(data).take(limit).read_to_end(&mut buf);
        produced = produced.saturating_add(buf.len());
        if let Err(err) = deflate_res {
            return (
                Err(PdfError::Invalid(format!("FlateDecode failed: {err}"))),
                produced,
            );
        }
    }
    if buf.len() > max_out {
        return (
            Err(PdfError::TooLarge {
                size: buf.len(),
                max_bytes: max_out,
            }),
            produced,
        );
    }
    (Ok(buf), produced)
}

pub(super) fn decode_ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut nibbles = Vec::new();
    for &b in data {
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

// ---------------------------------------------------------------------------
// Content stream tokenizer
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) enum ContentToken {
    Name(String),
    Str(Vec<u8>),
    Num(f64),
    Array(Vec<ContentToken>),
    Op(String),
}

impl ContentToken {
    pub(super) fn as_f64(&self) -> Option<f64> {
        match self {
            ContentToken::Num(n) => Some(*n),
            _ => None,
        }
    }
}

/// Yields tokens one at a time: collecting a whole stream first costs about
/// 20 bytes of `ContentToken` per input byte.
pub(super) fn content_tokens(bytes: &[u8]) -> impl Iterator<Item = ContentToken> + '_ {
    let mut pos = 0usize;
    std::iter::from_fn(move || loop {
        skip_ws_and_comments(bytes, &mut pos);
        if pos >= bytes.len() {
            return None;
        }
        let mut items_left = MAX_ARRAY_ITEMS;
        if let Some(tok) = parse_content_token(bytes, &mut pos, 0, &mut items_left) {
            return Some(tok);
        }
        pos += 1;
    })
}

/// `items_left` is shared by all arrays nested in one token, so nesting cannot
/// multiply the per-array cap.
fn parse_content_token(
    bytes: &[u8],
    pos: &mut usize,
    depth: usize,
    items_left: &mut usize,
) -> Option<ContentToken> {
    if depth > 16 || *pos >= bytes.len() {
        return None;
    }
    skip_ws_and_comments(bytes, pos);
    if *pos >= bytes.len() {
        return None;
    }
    match bytes[*pos] {
        b'(' => Some(ContentToken::Str(parse_literal_string(bytes, pos))),
        b'<' => {
            if bytes[*pos..].starts_with(b"<<") {
                // Inline dictionary (e.g. BDC properties): skip cleanly.
                let _ = parse_dict(bytes, pos, depth + 1);
                None
            } else {
                Some(ContentToken::Str(parse_hex_string(bytes, pos)))
            }
        }
        b'/' => Some(ContentToken::Name(parse_name(bytes, pos))),
        b'[' => {
            *pos += 1;
            let mut items = Vec::new();
            while *pos < bytes.len() {
                skip_ws_and_comments(bytes, pos);
                if *pos >= bytes.len() || bytes[*pos] == b']' {
                    if *pos < bytes.len() {
                        *pos += 1;
                    }
                    break;
                }
                if let Some(item) = parse_content_token(bytes, pos, depth + 1, items_left) {
                    if *items_left > 0 {
                        *items_left -= 1;
                        items.push(item);
                    }
                } else {
                    *pos += 1;
                }
            }
            Some(ContentToken::Array(items))
        }
        b'0'..=b'9' | b'+' | b'-' | b'.' => {
            let start = *pos;
            while *pos < bytes.len() && !is_delimiter_or_ws(bytes[*pos]) {
                *pos += 1;
            }
            let s = std::str::from_utf8(&bytes[start..*pos]).ok()?;
            if let Ok(n) = s.parse::<f64>() {
                Some(ContentToken::Num(n))
            } else {
                Some(ContentToken::Op(s.to_owned()))
            }
        }
        b'\'' | b'"' => {
            let op = (bytes[*pos] as char).to_string();
            *pos += 1;
            Some(ContentToken::Op(op))
        }
        _ => {
            let start = *pos;
            while *pos < bytes.len() && !is_delimiter_or_ws(bytes[*pos]) {
                *pos += 1;
            }
            if *pos == start {
                *pos += 1;
                return None;
            }
            let op = String::from_utf8_lossy(&bytes[start..*pos]).into_owned();
            // Inline image (`BI ... ID ... EI`): skip binary image payload safely
            if op == "ID" {
                skip_inline_image(bytes, pos);
            }
            Some(ContentToken::Op(op))
        }
    }
}

fn skip_inline_image(bytes: &[u8], pos: &mut usize) {
    while *pos + 2 <= bytes.len() {
        if bytes[*pos..].starts_with(b"EI")
            && (*pos == 0 || bytes[*pos - 1].is_ascii_whitespace())
            && is_boundary(bytes.get(*pos + 2).copied())
        {
            *pos += 2;
            return;
        }
        *pos += 1;
    }
    *pos = bytes.len();
}
