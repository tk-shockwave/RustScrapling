//! Fonts, `ToUnicode` maps and text strings.

use super::*;

// ---------------------------------------------------------------------------
// Font & ToUnicode CMap decoding
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(super) struct FontDecoder {
    pub(super) cmap: Option<ToUnicodeCMap>,
    pub(super) base_encoding: String,
    pub(super) identity_2byte: bool,
    pub(super) differences: HashMap<u32, String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ToUnicodeCMap {
    map_1byte: HashMap<u8, String>,
    map_2byte: HashMap<u16, String>,
    has_2byte: bool,
}

impl ToUnicodeCMap {
    /// `charge` is called with the cost of every entry before it is stored and
    /// stops the parse with its error, so a `bfrange` that repeats a long
    /// destination 65,536 times cannot outgrow the caller's budget.
    pub(super) fn parse(
        bytes: &[u8],
        charge: &mut dyn FnMut(usize) -> Result<(), PdfError>,
    ) -> Result<Self, PdfError> {
        let mut cmap = Self::default();
        let text = String::from_utf8_lossy(bytes);
        let mut tokens = cmap_tokens(&text);

        while let Some(token) = tokens.next() {
            match token {
                "beginbfchar" => {
                    while let Some(src) = tokens.next().filter(|&t| t != "endbfchar") {
                        let Some(dst) = tokens.next() else {
                            break;
                        };
                        if let (Some(src_bytes), Some(dst_bytes)) =
                            (parse_cmap_hex(src), parse_cmap_hex(dst))
                        {
                            charge(dst_bytes.len() + ENTRY_OVERHEAD_BYTES)?;
                            cmap.insert(&src_bytes, decode_utf16be(&dst_bytes));
                        }
                    }
                }
                "beginbfrange" => {
                    while let Some(start_tok) = tokens.next().filter(|&t| t != "endbfrange") {
                        let (Some(end_tok), Some(dst_tok)) = (tokens.next(), tokens.next()) else {
                            break;
                        };
                        let range = parse_cmap_hex(start_tok).zip(parse_cmap_hex(end_tok));
                        if dst_tok == "[" {
                            // Array destination: `<start> <end> [<d1> <d2> ...]`
                            let mut code = range.as_ref().map(|(s, _)| bytes_to_u32(s));
                            for item in tokens.by_ref().take_while(|&t| t != "]") {
                                let (Some(current), Some((start_b, end_b))) =
                                    (code, range.as_ref())
                                else {
                                    continue;
                                };
                                if current > bytes_to_u32(end_b) {
                                    continue;
                                }
                                if let Some(db) = parse_cmap_hex(item) {
                                    charge(db.len() + ENTRY_OVERHEAD_BYTES)?;
                                    cmap.insert_code(start_b.len(), current, decode_utf16be(&db));
                                }
                                code = Some(current.saturating_add(1));
                            }
                        } else if let (Some((start_b, end_b)), Some(mut dst_b)) =
                            (range, parse_cmap_hex(dst_tok))
                        {
                            // Scalar destination: increment last code unit for each step
                            let start_code = bytes_to_u32(&start_b);
                            let count = bytes_to_u32(&end_b).saturating_sub(start_code).min(65535);
                            for offset in 0..=count {
                                charge(dst_b.len() + ENTRY_OVERHEAD_BYTES)?;
                                cmap.insert_code(
                                    start_b.len(),
                                    start_code + offset,
                                    decode_utf16be(&dst_b),
                                );
                                increment_be_bytes(&mut dst_b);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(cmap)
    }

    pub(super) fn insert(&mut self, src: &[u8], dst: String) {
        match src.len() {
            1 => {
                self.map_1byte.insert(src[0], dst);
            }
            2 => {
                self.has_2byte = true;
                self.map_2byte
                    .insert(u16::from_be_bytes([src[0], src[1]]), dst);
            }
            _ => {}
        }
    }

    fn insert_code(&mut self, width: usize, code: u32, dst: String) {
        match width {
            1 if code <= 0xFF => {
                self.map_1byte.insert(code as u8, dst);
            }
            2 if code <= 0xFFFF => {
                self.has_2byte = true;
                self.map_2byte.insert(code as u16, dst);
            }
            _ => {}
        }
    }

    /// `None` once the decoded text would exceed `max_len` bytes.
    pub(super) fn decode(&self, bytes: &[u8], max_len: usize) -> Option<String> {
        let mut out = String::new();
        let mut i = 0usize;
        while i < bytes.len() {
            if out.len() > max_len {
                return None;
            }
            if self.has_2byte && i + 1 < bytes.len() {
                let code = u16::from_be_bytes([bytes[i], bytes[i + 1]]);
                if let Some(s) = self.map_2byte.get(&code) {
                    out.push_str(s);
                    i += 2;
                    continue;
                }
            }
            if let Some(s) = self.map_1byte.get(&bytes[i]) {
                out.push_str(s);
                i += 1;
                continue;
            }
            if self.has_2byte && i + 1 < bytes.len() {
                // Fallback for unmapped 2-byte Identity CID
                let code = u16::from_be_bytes([bytes[i], bytes[i + 1]]);
                if let Some(ch) = char::from_u32(code as u32) {
                    if !ch.is_control() || ch.is_whitespace() {
                        out.push(ch);
                    }
                }
                i += 2;
            } else {
                out.push(pdf_doc_encoding_char(bytes[i]));
                i += 1;
            }
        }
        (out.len() <= max_len).then_some(out)
    }
}

/// Yields CMap tokens one at a time as slices of `input`: a stored `String`
/// per token costs about ten times the CMap's own size.
pub(super) fn cmap_tokens(input: &str) -> impl Iterator<Item = &str> + '_ {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
            } else if b == b'%' {
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            } else if b == b'<' {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'>' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                return Some(&input[start..i]);
            } else if b == b'[' || b == b']' {
                i += 1;
                return Some(&input[i - 1..i]);
            } else {
                let start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'<' | b'>' | b'[' | b']' | b'%')
                {
                    i += 1;
                }
                if i == start {
                    // A stray `>` (the second one of `>>` closing `/CIDSystemInfo << ... >>`)
                    // matches no branch; skip it or this loop never advances.
                    i += 1;
                    continue;
                }
                return Some(&input[start..i]);
            }
        }
        None
    })
}

fn parse_cmap_hex(tok: &str) -> Option<Vec<u8>> {
    let inner = tok.strip_prefix('<')?.strip_suffix('>')?;
    let nibbles: Vec<u8> = inner
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(hex_val)
        .collect::<Option<Vec<_>>>()?;
    if nibbles.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(nibbles.len().div_ceil(2));
    let mut i = 0usize;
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
    Some(out)
}

fn bytes_to_u32(bytes: &[u8]) -> u32 {
    let mut acc = 0u32;
    for &b in bytes.iter().take(4) {
        acc = (acc << 8) | (b as u32);
    }
    acc
}

fn increment_be_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut().rev() {
        let (next, overflow) = b.overflowing_add(1);
        *b = next;
        if !overflow {
            break;
        }
    }
}

/// `None` when a ToUnicode CMap would expand `bytes` past `max_len`; the
/// other decodings yield at most three output bytes per input byte.
pub(super) fn decode_text_bytes(
    bytes: &[u8],
    font: Option<&FontDecoder>,
    max_len: usize,
) -> Option<String> {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Some(decode_utf16be(&bytes[2..]));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Some(decode_utf16le(&bytes[2..]));
    }
    if let Some(decoder) = font {
        if let Some(ref cmap) = decoder.cmap {
            return cmap.decode(bytes, max_len);
        }
        if decoder.identity_2byte && bytes.len() >= 2 && bytes.len().is_multiple_of(2) {
            return Some(decode_utf16be(bytes));
        }
        if !decoder.differences.is_empty() {
            let mut out = String::new();
            for &b in bytes {
                if let Some(mapped) = decoder.differences.get(&(b as u32)) {
                    out.push_str(mapped);
                } else {
                    out.push(pdf_doc_encoding_char(b));
                }
            }
            return Some(out);
        }
    }
    Some(decode_pdf_doc_encoding(bytes))
}

/// Decode a PDF text string (used in `/Info` metadata like `/Title`, `/Author`):
/// supports UTF-16BE BOM, UTF-16LE BOM, UTF-8 BOM, and PDFDocEncoding.
pub(crate) fn decode_pdf_text_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16be(&bytes[2..]);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16le(&bytes[2..]);
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    decode_pdf_doc_encoding(bytes)
}

fn decode_utf16be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_be_bytes(c))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_pdf_doc_encoding(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| pdf_doc_encoding_char(b)).collect()
}

fn pdf_doc_encoding_char(b: u8) -> char {
    match b {
        0x80 => '\u{2022}', // bullet
        0x81 => '\u{2020}', // dagger
        0x82 => '\u{2021}', // double dagger
        0x83 => '\u{2026}', // ellipsis
        0x84 => '\u{2014}', // em dash
        0x85 => '\u{2013}', // en dash
        0x86 => '\u{0192}', // florin
        0x87 => '\u{2044}', // fraction slash
        0x88 => '\u{2039}',
        0x89 => '\u{203A}',
        0x8A => '\u{2212}', // minus
        0x8B => '\u{2030}', // per mille
        0x8C => '\u{201E}',
        0x8D => '\u{201C}',
        0x8E => '\u{201D}',
        0x8F => '\u{2018}',
        0x90 => '\u{2019}',
        0x91 => '\u{201A}',
        0x92 => '\u{2122}', // trademark
        0x93 => '\u{FB01}', // fi
        0x94 => '\u{FB02}', // fl
        0x95 => '\u{0141}',
        0x96 => '\u{0152}',
        0x97 => '\u{0160}',
        0x98 => '\u{0178}',
        0x99 => '\u{017D}',
        0x9A => '\u{0131}',
        0x9B => '\u{0142}',
        0x9C => '\u{0153}',
        0x9D => '\u{0161}',
        0x9E => '\u{017E}',
        0xA0 => '\u{20AC}', // Euro
        _ => b as char,
    }
}

pub(super) fn glyph_name_to_str(name: &str) -> Option<&'static str> {
    match name {
        "space" => Some(" "),
        "exclam" => Some("!"),
        "quotedbl" => Some("\""),
        "numbersign" => Some("#"),
        "dollar" => Some("$"),
        "percent" => Some("%"),
        "ampersand" => Some("&"),
        "quotesingle" => Some("'"),
        "parenleft" => Some("("),
        "parenright" => Some(")"),
        "asterisk" => Some("*"),
        "plus" => Some("+"),
        "comma" => Some(","),
        "hyphen" | "minus" => Some("-"),
        "period" => Some("."),
        "slash" => Some("/"),
        "colon" => Some(":"),
        "semicolon" => Some(";"),
        "less" => Some("<"),
        "equal" => Some("="),
        "greater" => Some(">"),
        "question" => Some("?"),
        "at" => Some("@"),
        "bracketleft" => Some("["),
        "backslash" => Some("\\"),
        "bracketright" => Some("]"),
        "underscore" => Some("_"),
        "endash" => Some("\u{2013}"),
        "emdash" => Some("\u{2014}"),
        "quoteleft" => Some("\u{2018}"),
        "quoteright" => Some("\u{2019}"),
        "quotedblleft" => Some("\u{201C}"),
        "quotedblright" => Some("\u{201D}"),
        "bullet" => Some("\u{2022}"),
        "ellipsis" => Some("\u{2026}"),
        "fi" => Some("fi"),
        "fl" => Some("fl"),
        _ => None,
    }
}
