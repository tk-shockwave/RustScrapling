//! Text out of HTML fragments, and RSS / Atom feeds.

use super::*;

// ---------------------------------------------------------------------------
// Text / HTML / XML Helpers
// ---------------------------------------------------------------------------

/// Find the closing `>` of an HTML/XML tag starting after `<`, respecting quoted attributes.
#[inline]
pub(super) fn find_tag_close(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = start;
    let mut quote: u8 = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Single-pass HTML fragment text extractor (optionally collecting http/https `<a href>` links).
pub(super) fn html_fragment_to_text_impl(
    html: &str,
    mut collect_links: Option<&mut Vec<String>>,
) -> String {
    if collect_links.is_none() && !html.contains('<') && !html.contains('&') {
        return collapse_blank_lines(html.trim());
    }
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut raw = String::with_capacity(len);
    let mut pos = 0usize;

    while pos < len {
        let mut next = pos;
        while next < len && bytes[next] != b'<' && bytes[next] != b'&' {
            next += 1;
        }
        if next > pos {
            raw.push_str(&html[pos..next]);
        }
        if next >= len {
            break;
        }
        if bytes[next] == b'&' {
            let after = &html[next + 1..];
            let bound = after.len().min(12);
            if let Some(semi) = after.as_bytes()[..bound].iter().position(|&b| b == b';') {
                if let Some(ch) = decode_xml_entity_char(&after[..semi]) {
                    raw.push(ch);
                    pos = next + 1 + semi + 1;
                    continue;
                }
            }
            raw.push('&');
            pos = next + 1;
            continue;
        }
        let rest = &html[next..];
        if let Some(after_comment) = rest.strip_prefix("<!--") {
            if let Some(end_rel) = after_comment.find("-->") {
                pos = next + 4 + end_rel + 3;
            } else {
                break;
            }
            continue;
        }
        let Some(gt) = find_tag_close(html, next + 1) else {
            raw.push_str(&html[next..]);
            break;
        };
        let inside = &html[next + 1..gt];
        let trimmed = inside.trim_start();
        let is_close = trimmed.starts_with('/');
        let name_part = if is_close {
            trimmed[1..].trim_start()
        } else {
            trimmed
        };
        let name_end = name_part
            .as_bytes()
            .iter()
            .position(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'/'))
            .unwrap_or(name_part.len());
        let tag_name = &name_part[..name_end];

        if !is_close {
            if tag_name.eq_ignore_ascii_case("br") {
                raw.push('\n');
            } else if tag_name.eq_ignore_ascii_case("a") {
                if let Some(links) = collect_links.as_deref_mut() {
                    if let Some(href_raw) = extract_xml_attr_raw(&name_part[name_end..], "href") {
                        let href = decode_xml_entities_cow(href_raw);
                        if (href.starts_with("http://") || href.starts_with("https://"))
                            && !links.iter().any(|l| l == href.as_ref())
                        {
                            links.push(href.into_owned());
                        }
                    }
                }
            } else if !inside.trim_end().ends_with('/') {
                if tag_name.eq_ignore_ascii_case("script") {
                    if let Some(end_rel) = find_ascii_ci(&html[gt + 1..], "</script>") {
                        pos = gt + 1 + end_rel + "</script>".len();
                        continue;
                    }
                } else if tag_name.eq_ignore_ascii_case("style") {
                    if let Some(end_rel) = find_ascii_ci(&html[gt + 1..], "</style>") {
                        pos = gt + 1 + end_rel + "</style>".len();
                        continue;
                    }
                }
            }
        } else if tag_name.eq_ignore_ascii_case("p") {
            raw.push_str("\n\n");
        } else if tag_name.eq_ignore_ascii_case("li") || tag_name.eq_ignore_ascii_case("div") {
            raw.push('\n');
        }
        pos = gt + 1;
    }

    collapse_blank_lines(raw.trim())
}

/// Convert short HTML fragments (Mastodon status content, RSS descriptions, Telegram messages)
/// into clean plain text while preserving paragraph/line breaks.
pub fn html_fragment_to_text(html: &str) -> String {
    html_fragment_to_text_impl(html, None)
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut has_any = false;
    let mut pending_blank = false;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if has_any {
                pending_blank = true;
            }
        } else {
            if has_any {
                out.push('\n');
                if pending_blank {
                    out.push('\n');
                }
            }
            out.push_str(trimmed);
            has_any = true;
            pending_blank = false;
        }
    }
    out
}

#[inline]
fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Validate that a feed response looks like RSS/Atom XML rather than an HTML
/// soft-404 or error page.
pub(super) fn validate_rss_or_atom_xml(xml: &str, platform: &str) -> Result<(), String> {
    let trimmed = xml.trim_start_matches('\u{feff}').trim_start();
    let end = trimmed
        .char_indices()
        .nth(512)
        .map(|(idx, _)| idx)
        .unwrap_or(trimmed.len());
    let prefix = &trimmed[..end];
    let has_feed_root = find_ascii_ci(prefix, "<rss").is_some()
        || find_ascii_ci(prefix, "<feed").is_some()
        || find_ascii_ci(prefix, "<rdf:rdf").is_some()
        || find_ascii_ci(prefix, "<channel>").is_some();
    let is_html =
        starts_with_ascii_ci(prefix, "<!doctype html") || starts_with_ascii_ci(prefix, "<html");
    if is_html || (!has_feed_root && !starts_with_ascii_ci(prefix, "<?xml")) {
        return Err(typed_error(
            SourceErrorKind::ParseError.as_str(),
            format!(
                "{platform} feed endpoint returned non-RSS/Atom content (possible HTML soft-404)"
            ),
            "Verify the handle, topic, publication, or --base-url points to a valid RSS/Atom feed",
        ));
    }
    Ok(())
}

pub(super) fn ensure_non_empty(
    items: &[SocialItem],
    allow_empty: bool,
    platform: &str,
    hint: &str,
) -> Result<(), String> {
    if items.is_empty() && !allow_empty {
        return Err(typed_error(
            SourceErrorKind::Empty.as_str(),
            format!("{platform} returned 0 items"),
            hint,
        ));
    }
    Ok(())
}

#[inline]
#[allow(dead_code)]
fn decode_xml_raw_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix("<![CDATA[")
        .and_then(|v| v.strip_suffix("]]>"))
    {
        inner.to_owned()
    } else {
        decode_xml_entities(trimmed)
    }
}

/// Find the closing `</tag>` inside `block` starting at `content_start`, skipping over CDATA.
#[inline]
fn find_xml_tag_close_skip_cdata(block: &str, tag: &str, mut pos: usize) -> Option<usize> {
    let bytes = block.as_bytes();
    let tag_bytes = tag.as_bytes();
    let tlen = tag_bytes.len();
    while let Some(rel) = block[pos..].find('<') {
        let lt = pos + rel;
        let rem = &bytes[lt..];
        if rem.starts_with(b"<![CDATA[") {
            if let Some(cdata_end) = block[lt + 9..].find("]]>") {
                pos = lt + 9 + cdata_end + 3;
                continue;
            }
            return None;
        }
        if rem.len() > 2 + tlen
            && rem[1] == b'/'
            && &rem[2..2 + tlen] == tag_bytes
            && rem[2 + tlen] == b'>'
        {
            return Some(lt);
        }
        pos = lt + 1;
    }
    None
}

#[inline]
fn decode_xml_raw_trimmed(raw: &str) -> String {
    let inner = strip_cdata(raw).trim();
    if inner.as_bytes().contains(&b'&') {
        decode_xml_entities(inner).trim().to_owned()
    } else {
        inner.to_owned()
    }
}

/// Fused single-pass XML/CDATA + HTML-fragment to plain text converter.
/// Strips CDATA, decodes XML/HTML entities (including escaped HTML tags like `&lt;p&gt;` when
/// no literal `<` is present), strips HTML tags, and collapses whitespace/blank lines in 1 buffer.
fn xml_html_fragment_to_text(raw: &str) -> String {
    let stripped = strip_cdata(raw).trim();
    if stripped.is_empty() {
        return String::new();
    }
    // If XML-escaped HTML (`&lt;p&gt;`) was stored without CDATA, decode once into Cow.
    let html: std::borrow::Cow<'_, str> =
        if !stripped.as_bytes().contains(&b'<') && stripped.contains("&lt;") {
            std::borrow::Cow::Owned(decode_xml_entities(stripped))
        } else {
            std::borrow::Cow::Borrowed(stripped)
        };

    let bytes = html.as_bytes();
    let mut out = String::with_capacity(bytes.len().min(4096));
    let mut in_tag = false;
    let mut prev_space = false;
    let mut newline_run = 0u8;
    let mut i = 0usize;

    let push_ch = |out: &mut String, prev_space: &mut bool, newline_run: &mut u8, ch: char| {
        if ch == '\n' {
            if out.ends_with(' ') {
                out.pop();
            }
            if !out.is_empty() && *newline_run < 2 {
                out.push('\n');
                *newline_run += 1;
            }
            *prev_space = false;
        } else if ch == '\r' {
            // ignore CR
        } else if ch.is_whitespace() {
            if !*prev_space && !out.is_empty() && *newline_run == 0 {
                out.push(' ');
                *prev_space = true;
            }
        } else {
            out.push(ch);
            *prev_space = false;
            *newline_run = 0;
        }
    };

    while i < bytes.len() {
        let b = bytes[i];
        if in_tag {
            if b == b'>' {
                in_tag = false;
            }
            i += 1;
            continue;
        }
        if b == b'<' {
            in_tag = true;
            // Insert newline for block-level tags (<br, </p, </div, </li, </h1-6)
            let rem = &bytes[i + 1..bytes.len().min(i + 7)];
            let is_block = rem.starts_with(b"br")
                || rem.starts_with(b"BR")
                || rem.starts_with(b"/p>")
                || rem.starts_with(b"/P>")
                || rem.starts_with(b"/div")
                || rem.starts_with(b"/DIV")
                || rem.starts_with(b"/li>")
                || rem.starts_with(b"/LI>")
                || rem.starts_with(b"p>")
                || rem.starts_with(b"p ");
            if is_block {
                push_ch(&mut out, &mut prev_space, &mut newline_run, '\n');
            } else if !prev_space && !out.is_empty() && newline_run == 0 {
                out.push(' ');
                prev_space = true;
            }
            i += 1;
            continue;
        }
        if b == b'&' {
            if let Some(semi_rel) = bytes[i + 1..bytes.len().min(i + 12)]
                .iter()
                .position(|&c| c == b';')
            {
                let entity = &html[i + 1..i + 1 + semi_rel];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" | "#x27" => Some('\''),
                    "nbsp" | "#160" | "#xA0" | "#xa0" => Some(' '),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(ch) = decoded {
                    push_ch(&mut out, &mut prev_space, &mut newline_run, ch);
                    i += semi_rel + 2;
                    continue;
                }
            }
        }
        if b < 0x80 {
            push_ch(&mut out, &mut prev_space, &mut newline_run, b as char);
            i += 1;
        } else {
            let ch = html[i..].chars().next().unwrap();
            push_ch(&mut out, &mut prev_space, &mut newline_run, ch);
            i += ch.len_utf8();
        }
    }

    while out.ends_with([' ', '\n']) {
        out.pop();
    }
    out
}

/// Parse RSS 2.0 (`<item>`) or Atom (`<entry>`) feeds into unified `SocialItem` records.
pub fn parse_rss_or_atom_feed(xml: &str, platform: &str, limit: usize) -> Vec<SocialItem> {
    if limit == 0 {
        return Vec::new();
    }
    let rss_blocks = extract_xml_blocks_limit(xml, "item", limit);
    if !rss_blocks.is_empty() {
        let mut items = Vec::with_capacity(rss_blocks.len());
        for (idx, block) in rss_blocks.into_iter().enumerate() {
            let mut title: Option<&str> = None;
            let mut link: Option<&str> = None;
            let mut guid: Option<&str> = None;
            let mut note_creator: Option<&str> = None;
            let mut dc_creator: Option<&str> = None;
            let mut author_tag: Option<&str> = None;
            let mut pub_date: Option<&str> = None;
            let mut dc_date: Option<&str> = None;
            let mut content_encoded: Option<&str> = None;
            let mut description: Option<&str> = None;
            let mut tags = Vec::new();

            let bytes = block.as_bytes();
            let mut pos = 0usize;
            while let Some(rel) = block[pos..].find('<') {
                let lt = pos + rel;
                let rem = &block[lt..];
                if let Some(after_cdata) = rem.strip_prefix("<![CDATA[") {
                    if let Some(end) = after_cdata.find("]]>") {
                        pos = lt + 9 + end + 3;
                        continue;
                    }
                    break;
                }
                if let Some(after_comment) = rem.strip_prefix("<!--") {
                    if let Some(end) = after_comment.find("-->") {
                        pos = lt + 4 + end + 3;
                        continue;
                    }
                    break;
                }
                if bytes.get(lt + 1) == Some(&b'/') {
                    if let Some(gt) = block[lt + 2..].find('>') {
                        pos = lt + 2 + gt + 1;
                        continue;
                    }
                    break;
                }
                let Some(gt_rel) = block[lt + 1..].find('>') else {
                    break;
                };
                let gt = lt + 1 + gt_rel;
                let header = &block[lt + 1..gt];
                let name_end = header
                    .as_bytes()
                    .iter()
                    .position(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'/'))
                    .unwrap_or(header.len());
                let tag_name = &header[..name_end];
                let self_closing = bytes[gt - 1] == b'/';
                let content_start = gt + 1;

                let is_interesting = matches!(
                    tag_name,
                    "title"
                        | "link"
                        | "guid"
                        | "note:creatorName"
                        | "dc:creator"
                        | "author"
                        | "pubDate"
                        | "dc:date"
                        | "content:encoded"
                        | "description"
                        | "category"
                );
                if !is_interesting {
                    pos = content_start;
                    continue;
                }
                let (raw_val, next_pos) = if self_closing {
                    ("", content_start)
                } else if let Some(close_pos) =
                    find_xml_tag_close_skip_cdata(block, tag_name, content_start)
                {
                    (
                        &block[content_start..close_pos],
                        close_pos + tag_name.len() + 3,
                    )
                } else {
                    pos = content_start;
                    continue;
                };
                match tag_name {
                    "title" if title.is_none() => title = Some(raw_val),
                    "link" if link.is_none() => link = Some(raw_val),
                    "guid" if guid.is_none() => guid = Some(raw_val),
                    "note:creatorName" if note_creator.is_none() => note_creator = Some(raw_val),
                    "dc:creator" if dc_creator.is_none() => dc_creator = Some(raw_val),
                    "author" if author_tag.is_none() => author_tag = Some(raw_val),
                    "pubDate" if pub_date.is_none() => pub_date = Some(raw_val),
                    "dc:date" if dc_date.is_none() => dc_date = Some(raw_val),
                    "content:encoded" if content_encoded.is_none() => {
                        content_encoded = Some(raw_val)
                    }
                    "description" if description.is_none() => description = Some(raw_val),
                    "category" if !self_closing => {
                        let clean = decode_xml_entities(strip_cdata(raw_val)).trim().to_owned();
                        if !clean.is_empty() && !tags.contains(&clean) {
                            tags.push(clean);
                        }
                    }
                    _ => {}
                }
                pos = next_pos;
            }

            let title = title.map(decode_xml_raw_trimmed).filter(|s| !s.is_empty());
            let link = link.map(decode_xml_raw_trimmed).unwrap_or_default();
            let guid = guid
                .map(decode_xml_raw_trimmed)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if !link.is_empty() {
                        link.clone()
                    } else {
                        format!("{platform}-{}", idx + 1)
                    }
                });
            let author = note_creator
                .or(dc_creator)
                .or(author_tag)
                .map(decode_xml_raw_trimmed)
                .filter(|s| !s.is_empty());
            let created_at = pub_date
                .or(dc_date)
                .map(decode_xml_raw_trimmed)
                .filter(|s| !s.is_empty());
            let text = content_encoded
                .or(description)
                .map(xml_html_fragment_to_text)
                .unwrap_or_default();
            items.push(SocialItem {
                id: guid,
                platform: platform.to_owned(),
                url: link,
                author,
                author_handle: None,
                title,
                text,
                created_at,
                tags,
                metrics: BTreeMap::new(),
                links: Vec::new(),
                ..Default::default()
            });
        }
        return items;
    }

    // Fallback to Atom `<entry>`
    let atom_blocks = extract_xml_blocks_limit(xml, "entry", limit);
    let mut items = Vec::with_capacity(atom_blocks.len());
    for (idx, block) in atom_blocks.into_iter().enumerate() {
        let mut title: Option<&str> = None;
        let mut atom_link: Option<String> = None;
        let mut atom_link_fallback: Option<String> = None;
        let mut url_tag: Option<&str> = None;
        let mut id_tag: Option<&str> = None;
        let mut author_raw: Option<&str> = None;
        let mut published: Option<&str> = None;
        let mut updated: Option<&str> = None;
        let mut content: Option<&str> = None;
        let mut summary: Option<&str> = None;

        let bytes = block.as_bytes();
        let mut pos = 0usize;
        while let Some(rel) = block[pos..].find('<') {
            let lt = pos + rel;
            let rem = &block[lt..];
            if let Some(after_cdata) = rem.strip_prefix("<![CDATA[") {
                if let Some(end) = after_cdata.find("]]>") {
                    pos = lt + 9 + end + 3;
                    continue;
                }
                break;
            }
            if let Some(after_comment) = rem.strip_prefix("<!--") {
                if let Some(end) = after_comment.find("-->") {
                    pos = lt + 4 + end + 3;
                    continue;
                }
                break;
            }
            if bytes.get(lt + 1) == Some(&b'/') {
                if let Some(gt) = block[lt + 2..].find('>') {
                    pos = lt + 2 + gt + 1;
                    continue;
                }
                break;
            }
            let Some(gt_rel) = block[lt + 1..].find('>') else {
                break;
            };
            let gt = lt + 1 + gt_rel;
            let header = &block[lt + 1..gt];
            let name_end = header
                .as_bytes()
                .iter()
                .position(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'/'))
                .unwrap_or(header.len());
            let tag_name = &header[..name_end];
            let self_closing = bytes[gt - 1] == b'/';
            let content_start = gt + 1;

            if tag_name == "link" {
                if atom_link.is_none() {
                    if let Some(href_raw) = extract_xml_attr_raw(&header[name_end..], "href") {
                        let rel_raw = extract_xml_attr_raw(&header[name_end..], "rel");
                        let rel_dec = rel_raw.map(decode_xml_entities_cow);
                        if rel_dec.as_deref().is_none() || rel_dec.as_deref() == Some("alternate") {
                            atom_link = Some(decode_xml_entities(href_raw));
                        } else if atom_link_fallback.is_none() {
                            atom_link_fallback = Some(decode_xml_entities(href_raw));
                        }
                    }
                }
                pos = content_start;
                continue;
            }

            let is_interesting = matches!(
                tag_name,
                "title" | "url" | "id" | "author" | "published" | "updated" | "content" | "summary"
            );
            if !is_interesting {
                pos = content_start;
                continue;
            }
            let (raw_val, next_pos) = if self_closing {
                ("", content_start)
            } else if let Some(close_pos) =
                find_xml_tag_close_skip_cdata(block, tag_name, content_start)
            {
                (
                    &block[content_start..close_pos],
                    close_pos + tag_name.len() + 3,
                )
            } else {
                pos = content_start;
                continue;
            };
            match tag_name {
                "title" if title.is_none() => title = Some(raw_val),
                "url" if url_tag.is_none() => url_tag = Some(raw_val),
                "id" if id_tag.is_none() => id_tag = Some(raw_val),
                "author" if author_raw.is_none() => author_raw = Some(raw_val),
                "published" if published.is_none() => published = Some(raw_val),
                "updated" if updated.is_none() => updated = Some(raw_val),
                "content" if content.is_none() => content = Some(raw_val),
                "summary" if summary.is_none() => summary = Some(raw_val),
                _ => {}
            }
            pos = next_pos;
        }

        let title = title.map(decode_xml_raw_trimmed).filter(|s| !s.is_empty());
        let link = atom_link
            .or(atom_link_fallback)
            .or_else(|| url_tag.map(decode_xml_raw_trimmed))
            .unwrap_or_default();
        let id = id_tag
            .map(decode_xml_raw_trimmed)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if !link.is_empty() {
                    link.clone()
                } else {
                    format!("{platform}-{}", idx + 1)
                }
            });
        let author = author_raw
            .and_then(|a| extract_xml_tag(a, "name").or_else(|| Some(decode_xml_raw_trimmed(a))))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let created_at = published
            .or(updated)
            .map(decode_xml_raw_trimmed)
            .filter(|s| !s.is_empty());
        let text = content
            .or(summary)
            .map(xml_html_fragment_to_text)
            .unwrap_or_default();
        items.push(SocialItem {
            id,
            platform: platform.to_owned(),
            url: link,
            author,
            author_handle: None,
            title,
            text,
            created_at,
            tags: Vec::new(),
            metrics: BTreeMap::new(),
            links: Vec::new(),
            ..Default::default()
        });
    }
    items
}
