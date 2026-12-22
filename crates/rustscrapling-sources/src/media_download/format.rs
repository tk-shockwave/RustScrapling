//! The format and dimensions of an image, read from its bytes.

use super::*;

// ---------------------------------------------------------------------------
// Magic-Byte Format & Dimension Detection
// ---------------------------------------------------------------------------

/// Inspect raw bytes to determine the actual image format and pixel dimensions.
///
/// NEVER trusts file extensions or `Content-Type` headers.
pub fn detect_image_format(bytes: &[u8]) -> Result<DetectedImage, ImageDownloadError> {
    if bytes.is_empty() {
        return Err(ImageDownloadError::EmptyBody);
    }

    // 1. PNG: 89 50 4E 47 0D 0A 1A 0A
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        let (width, height) = parse_png_dimensions(bytes);
        return Ok(DetectedImage {
            format: ImageFormat::Png,
            width,
            height,
            contains_script: false,
        });
    }

    // 2. JPEG: FF D8 FF
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        let (width, height) = parse_jpeg_dimensions(bytes);
        return Ok(DetectedImage {
            format: ImageFormat::Jpeg,
            width,
            height,
            contains_script: false,
        });
    }

    // 3. GIF: GIF87a / GIF89a
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let (width, height) = parse_gif_dimensions(bytes);
        return Ok(DetectedImage {
            format: ImageFormat::Gif,
            width,
            height,
            contains_script: false,
        });
    }

    // 4. WebP: RIFF....WEBP
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let (width, height) = parse_webp_dimensions(bytes);
        return Ok(DetectedImage {
            format: ImageFormat::WebP,
            width,
            height,
            contains_script: false,
        });
    }

    // 5. AVIF: ISO BMFF ftyp box with avif / avis brand
    if is_avif_magic(bytes) {
        let (width, height) = parse_avif_dimensions(bytes);
        return Ok(DetectedImage {
            format: ImageFormat::Avif,
            width,
            height,
            contains_script: false,
        });
    }

    // 6. BMP: BM + valid DIB header size
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
        if matches!(dib_size, 12 | 40 | 52 | 56 | 108 | 124) {
            let (width, height) = parse_bmp_dimensions(bytes, dib_size);
            return Ok(DetectedImage {
                format: ImageFormat::Bmp,
                width,
                height,
                contains_script: false,
            });
        }
    }

    // 7. ICO: 00 00 01 00 + non-zero count
    if bytes.len() >= 22 && &bytes[0..4] == b"\x00\x00\x01\x00" {
        let count = u16::from_le_bytes([bytes[4], bytes[5]]);
        if count >= 1 {
            let (width, height) = parse_ico_dimensions(bytes, count as usize);
            return Ok(DetectedImage {
                format: ImageFormat::Ico,
                width,
                height,
                contains_script: false,
            });
        }
    }

    // 8. Text-based inspection: distinguish SVG from HTML/JSON/plain-text errors
    //    using a stack-allocated lowercase prefix buffer (zero heap allocation).
    let trimmed_bytes = trim_leading_bom_and_ws(bytes);
    if !trimmed_bytes.is_empty() {
        let prefix_len = trimmed_bytes.len().min(512);
        let mut lower_buf = [0u8; 512];
        for (dst, &src) in lower_buf[..prefix_len]
            .iter_mut()
            .zip(&trimmed_bytes[..prefix_len])
        {
            *dst = src.to_ascii_lowercase();
        }
        let lower_prefix = &lower_buf[..prefix_len];

        if looks_like_html_bytes(lower_prefix) && std::str::from_utf8(trimmed_bytes).is_ok() {
            return Err(ImageDownloadError::NotAnImage {
                reason: "response body is HTML (likely an error, login, or interstitial page)"
                    .to_owned(),
                detected_hint: Some("html".to_owned()),
            });
        }

        if looks_like_svg_bytes(lower_prefix) {
            if let Ok(trimmed) = std::str::from_utf8(trimmed_bytes) {
                let contains_script = svg_contains_script(trimmed);
                let (width, height) = parse_svg_dimensions(trimmed);
                return Ok(DetectedImage {
                    format: ImageFormat::Svg,
                    width,
                    height,
                    contains_script,
                });
            }
        }

        if std::str::from_utf8(trimmed_bytes).is_ok() {
            if lower_prefix[0] == b'{' || lower_prefix[0] == b'[' {
                return Err(ImageDownloadError::NotAnImage {
                    reason: "response body is JSON, not an image".to_owned(),
                    detected_hint: Some("json".to_owned()),
                });
            }

            return Err(ImageDownloadError::NotAnImage {
                reason: "response body is plain text, not an image".to_owned(),
                detected_hint: Some("text".to_owned()),
            });
        }
    } else if std::str::from_utf8(bytes).is_ok() {
        return Err(ImageDownloadError::NotAnImage {
            reason: "response body is plain text, not an image".to_owned(),
            detected_hint: Some("text".to_owned()),
        });
    }

    Err(ImageDownloadError::NotAnImage {
        reason: "unrecognized binary payload (magic bytes do not match any supported image format)"
            .to_owned(),
        detected_hint: None,
    })
}

/// Validate a raw image payload against size, magic-byte, placeholder,
/// decompression-bomb dimension, and SVG script limits.
pub fn verify_image_bytes(
    bytes: &[u8],
    limits: &DownloadLimits,
) -> Result<DetectedImage, ImageDownloadError> {
    if bytes.is_empty() {
        return Err(ImageDownloadError::EmptyBody);
    }
    if bytes.len() > limits.max_bytes_per_file {
        return Err(ImageDownloadError::FileSizeLimitExceeded {
            bytes: bytes.len(),
            max_bytes: limits.max_bytes_per_file,
        });
    }

    let detected = detect_image_format(bytes)?;

    if detected.format == ImageFormat::Svg && detected.contains_script && limits.reject_svg_scripts
    {
        return Err(ImageDownloadError::SvgScriptRejected);
    }

    if let (Some(w), Some(h)) = (detected.width, detected.height) {
        if w < limits.min_dimension || h < limits.min_dimension {
            return Err(ImageDownloadError::PlaceholderImage {
                width: w,
                height: h,
                min_dimension: limits.min_dimension,
            });
        }
        if w > limits.max_dimension || h > limits.max_dimension {
            return Err(ImageDownloadError::DimensionLimitExceeded {
                width: w,
                height: h,
                max_dimension: limits.max_dimension,
            });
        }
    }

    Ok(detected)
}

fn parse_png_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    if bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (Some(w), Some(h))
    } else {
        (None, None)
    }
}

fn parse_gif_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    if bytes.len() >= 10 {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        (Some(w), Some(h))
    } else {
        (None, None)
    }
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let mut i = 2usize;
    let len = bytes.len();
    while i < len {
        // Find next 0xFF marker prefix via slice search.
        let Some(rel) = bytes[i..].iter().position(|&b| b == 0xFF) else {
            break;
        };
        i += rel;
        // Skip fill 0xFF bytes.
        while i < len && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= len {
            break;
        }
        let marker = bytes[i];
        i += 1;

        // EOI or SOS: stop scanning frame headers.
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        // Standalone markers without length.
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }

        if i + 2 > len {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if seg_len < 2 || i + seg_len > len {
            break;
        }

        // SOF0..SOF15 excluding DHT (0xC4), JPG (0xC8), DAC (0xCC).
        if matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        ) && seg_len >= 7
        {
            let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            return (Some(w), Some(h));
        }

        i += seg_len;
    }
    (None, None)
}

fn parse_webp_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    if bytes.len() < 16 {
        return (None, None);
    }
    match &bytes[12..16] {
        b"VP8 " => {
            if bytes.len() >= 30 && bytes[23] == 0x9D && bytes[24] == 0x01 && bytes[25] == 0x2A {
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                (Some(w), Some(h))
            } else {
                (None, None)
            }
        }
        b"VP8L" => {
            if bytes.len() >= 25 && bytes[20] == 0x2F {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                (Some(w), Some(h))
            } else {
                (None, None)
            }
        }
        b"VP8X" => {
            if bytes.len() >= 30 {
                let w = (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16))
                    + 1;
                let h = (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16))
                    + 1;
                (Some(w), Some(h))
            } else {
                (None, None)
            }
        }
        _ => (None, None),
    }
}

fn is_avif_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let major = &bytes[8..12];
    if major == b"avif" || major == b"avis" {
        return true;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = box_size.min(bytes.len());
    let mut pos = 16usize;
    while pos + 4 <= end {
        let brand = &bytes[pos..pos + 4];
        if brand == b"avif" || brand == b"avis" {
            return true;
        }
        pos += 4;
    }
    false
}

fn find_ispe_in_iso_bmff(bytes: &[u8], start: usize, end: usize, depth: u8) -> Option<(u32, u32)> {
    if depth > 4 {
        return None;
    }
    let mut pos = start;
    while pos + 8 <= end {
        let raw_size =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                as usize;
        let box_type = &bytes[pos + 4..pos + 8];
        let (header_len, box_size) = if raw_size == 1 {
            if pos + 16 > end {
                break;
            }
            let ext = u64::from_be_bytes([
                bytes[pos + 8],
                bytes[pos + 9],
                bytes[pos + 10],
                bytes[pos + 11],
                bytes[pos + 12],
                bytes[pos + 13],
                bytes[pos + 14],
                bytes[pos + 15],
            ]);
            let Ok(sz) = usize::try_from(ext) else {
                break;
            };
            (16usize, sz)
        } else if raw_size == 0 {
            (8usize, end - pos)
        } else {
            (8usize, raw_size)
        };

        if box_size < header_len || pos.saturating_add(box_size) > end {
            break;
        }
        let box_end = pos + box_size;

        if box_type == b"ispe" && box_size == 20 && header_len == 8 {
            let w = u32::from_be_bytes([
                bytes[pos + 12],
                bytes[pos + 13],
                bytes[pos + 14],
                bytes[pos + 15],
            ]);
            let h = u32::from_be_bytes([
                bytes[pos + 16],
                bytes[pos + 17],
                bytes[pos + 18],
                bytes[pos + 19],
            ]);
            return Some((w, h));
        }

        // Recurse into ISO BMFF container boxes (`meta` is a FullBox with 4B version/flags).
        if box_type == b"meta" && pos + header_len + 4 <= box_end {
            if let Some(dims) =
                find_ispe_in_iso_bmff(bytes, pos + header_len + 4, box_end, depth + 1)
            {
                return Some(dims);
            }
        } else if matches!(box_type, b"iprp" | b"ipco") {
            if let Some(dims) = find_ispe_in_iso_bmff(bytes, pos + header_len, box_end, depth + 1) {
                return Some(dims);
            }
        }

        pos = box_end;
    }
    None
}

fn parse_avif_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    // Fast path: walk ISO BMFF box headers directly (O(boxes) instead of byte-by-byte).
    let scan_limit = bytes.len().min(65_536);
    if scan_limit < 20 {
        return (None, None);
    }
    if let Some((w, h)) = find_ispe_in_iso_bmff(bytes, 0, scan_limit, 0) {
        return (Some(w), Some(h));
    }

    // Fallback scan for non-standard/truncated container wrappers:
    // [4B size]["ispe"][4B version/flags][4B width BE][4B height BE]
    let limit = scan_limit.saturating_sub(16);
    let mut i = 4usize;
    while i <= limit {
        let Some(rel) = bytes[i..=limit].iter().position(|&b| b == b'i') else {
            break;
        };
        i += rel;
        if &bytes[i..i + 4] == b"ispe" {
            let box_size =
                u32::from_be_bytes([bytes[i - 4], bytes[i - 3], bytes[i - 2], bytes[i - 1]]);
            if box_size == 20 && i + 16 <= bytes.len() {
                let w =
                    u32::from_be_bytes([bytes[i + 8], bytes[i + 9], bytes[i + 10], bytes[i + 11]]);
                let h = u32::from_be_bytes([
                    bytes[i + 12],
                    bytes[i + 13],
                    bytes[i + 14],
                    bytes[i + 15],
                ]);
                return (Some(w), Some(h));
            }
        }
        i += 1;
    }
    (None, None)
}

fn parse_bmp_dimensions(bytes: &[u8], dib_size: u32) -> (Option<u32>, Option<u32>) {
    if dib_size == 12 && bytes.len() >= 22 {
        let w = u32::from(u16::from_le_bytes([bytes[18], bytes[19]]));
        let h = u32::from(u16::from_le_bytes([bytes[20], bytes[21]]));
        (Some(w), Some(h))
    } else if dib_size >= 40 && bytes.len() >= 26 {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        (Some(w), Some(h))
    } else {
        (None, None)
    }
}

fn parse_ico_dimensions(bytes: &[u8], count: usize) -> (Option<u32>, Option<u32>) {
    let available = (bytes.len().saturating_sub(6)) / 16;
    let entries = count.min(available);
    let mut best_w = 0u32;
    let mut best_h = 0u32;
    for idx in 0..entries {
        let base = 6 + idx * 16;
        let w = if bytes[base] == 0 {
            256
        } else {
            u32::from(bytes[base])
        };
        let h = if bytes[base + 1] == 0 {
            256
        } else {
            u32::from(bytes[base + 1])
        };
        if w.saturating_mul(h) > best_w.saturating_mul(best_h) {
            best_w = w;
            best_h = h;
        }
    }
    if best_w > 0 && best_h > 0 {
        (Some(best_w), Some(best_h))
    } else {
        (None, None)
    }
}

#[inline]
fn trim_leading_bom_and_ws(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        bytes = rest;
    }
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    &bytes[start..]
}

#[inline]
fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn looks_like_html_bytes(lower_prefix: &[u8]) -> bool {
    lower_prefix.starts_with(b"<!doctype html")
        || lower_prefix.starts_with(b"<html")
        || lower_prefix.starts_with(b"<head")
        || lower_prefix.starts_with(b"<body")
        || lower_prefix.starts_with(b"<title")
        || lower_prefix.starts_with(b"<script")
        || (bytes_contains(lower_prefix, b"<html")
            && !lower_prefix.starts_with(b"<svg")
            && !lower_prefix.starts_with(b"<!doctype svg"))
}

fn looks_like_svg_bytes(lower_prefix: &[u8]) -> bool {
    if let Some(rest) = lower_prefix.strip_prefix(b"<svg") {
        return rest
            .first()
            .is_some_and(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/');
    }
    if lower_prefix.starts_with(b"<?xml")
        || lower_prefix.starts_with(b"<!doctype svg")
        || lower_prefix.starts_with(b"<!--")
    {
        return bytes_contains(lower_prefix, b"<svg");
    }
    false
}

#[inline]
fn starts_with_bytes_ignore_ascii_case(haystack: &[u8], lower_needle: &[u8]) -> bool {
    haystack.len() >= lower_needle.len()
        && haystack[..lower_needle.len()].eq_ignore_ascii_case(lower_needle)
}

/// Lookup table marking only the 5 trigger bytes for `svg_contains_script`:
/// `1` = `<`, `2` = `j`/`J`, `3` = `o`/`O`.
const SVG_SCAN_TRIGGER: [u8; 256] = {
    let mut t = [0u8; 256];
    t[b'<' as usize] = 1;
    t[b'j' as usize] = 2;
    t[b'J' as usize] = 2;
    t[b'o' as usize] = 3;
    t[b'O' as usize] = 3;
    t
};

/// Single-pass, zero-allocation static inspection for active/executable content
/// in SVG payloads.
///
/// Checks case-insensitively for `<script`, `<foreignObject`, `javascript:`,
/// and inline `on*=` event handler attributes (`onload=`, `onerror=`, etc.).
pub fn svg_contains_script(svg: &str) -> bool {
    let bytes = svg.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let kind = SVG_SCAN_TRIGGER[bytes[i] as usize];
        if kind != 0 {
            match kind {
                1 => {
                    let tail = &bytes[i + 1..];
                    if starts_with_bytes_ignore_ascii_case(tail, b"script") {
                        let next = tail.get(6).copied();
                        if matches!(
                            next,
                            None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')
                        ) {
                            return true;
                        }
                    } else if starts_with_bytes_ignore_ascii_case(tail, b"foreignobject") {
                        let next = tail.get(13).copied();
                        if matches!(
                            next,
                            None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')
                        ) {
                            return true;
                        }
                    }
                }
                2 => {
                    if starts_with_bytes_ignore_ascii_case(&bytes[i + 1..], b"avascript:") {
                        return true;
                    }
                }
                _ => {
                    // `o`/`O` preceded by ASCII whitespace or `/` and followed by `n[a-zA-Z]+\s*=`.
                    if i > 0
                        && i + 3 < len
                        && (bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'/')
                        && (bytes[i + 1] | 0x20) == b'n'
                    {
                        let mut j = i + 2;
                        while j < len && bytes[j].is_ascii_alphabetic() {
                            j += 1;
                        }
                        if j > i + 2 {
                            while j < len && bytes[j].is_ascii_whitespace() {
                                j += 1;
                            }
                            if j < len && bytes[j] == b'=' {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn find_ascii_case_insensitive(haystack: &[u8], lower_needle: &[u8]) -> Option<usize> {
    if lower_needle.is_empty() || haystack.len() < lower_needle.len() {
        return None;
    }
    let first = lower_needle[0];
    let first_upper = first.to_ascii_uppercase();
    let last_start = haystack.len() - lower_needle.len();
    let mut i = 0usize;
    while i <= last_start {
        let b = haystack[i];
        if (b == first || b == first_upper)
            && haystack[i..i + lower_needle.len()].eq_ignore_ascii_case(lower_needle)
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_svg_dimensions(svg: &str) -> (Option<u32>, Option<u32>) {
    let Some(svg_start) = find_ascii_case_insensitive(svg.as_bytes(), b"<svg") else {
        return (None, None);
    };
    let rest = &svg[svg_start..];
    let Some(tag_end) = rest.find('>') else {
        return (None, None);
    };
    let open_tag = &rest[..tag_end];
    let w = extract_svg_attr(open_tag, b"width").and_then(parse_svg_len);
    let h = extract_svg_attr(open_tag, b"height").and_then(parse_svg_len);
    if w.is_some() && h.is_some() {
        return (w, h);
    }
    if let Some(vb) = extract_svg_attr(open_tag, b"viewbox") {
        let mut parts = [0.0f64; 4];
        let mut count = 0usize;
        for token in vb.split(|c: char| c.is_ascii_whitespace() || c == ',') {
            if token.is_empty() {
                continue;
            }
            if let Ok(v) = token.parse::<f64>() {
                if count < 4 {
                    parts[count] = v;
                }
                count += 1;
            }
        }
        if count == 4 && parts[2] > 0.0 && parts[3] > 0.0 {
            return (Some(parts[2].round() as u32), Some(parts[3].round() as u32));
        }
    }
    (w, h)
}

fn extract_svg_attr<'a>(open_tag: &'a str, lower_name: &[u8]) -> Option<&'a str> {
    let bytes = open_tag.as_bytes();
    let nlen = lower_name.len();
    let mut i = 0usize;
    while i + nlen + 1 < bytes.len() {
        if bytes[i].is_ascii_whitespace()
            && bytes[i + 1..i + 1 + nlen].eq_ignore_ascii_case(lower_name)
        {
            let mut j = i + 1 + nlen;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    if let Some(rel_end) = bytes[val_start..].iter().position(|&b| b == quote) {
                        return Some(&open_tag[val_start..val_start + rel_end]);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_svg_len(raw: &str) -> Option<u32> {
    let trimmed = raw.trim().trim_end_matches("px").trim();
    if trimmed.ends_with('%') {
        return None;
    }
    let val: f64 = trimmed.parse().ok()?;
    if val.is_finite() && val >= 0.0 {
        Some(val.round() as u32)
    } else {
        None
    }
}
