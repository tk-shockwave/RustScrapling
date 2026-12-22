//! The primary source named by a page's `<head>`.

use super::*;

/// Fast zero-allocation head-window pre-filter checking whether an HTML byte
/// buffer contains academic citation or Dublin Core `<meta>` markers
/// (`citation_` or `dc.`).
#[inline]
pub fn has_academic_citation_markers(bytes: &[u8]) -> bool {
    let head = head_window_bytes(bytes);
    let mut pos = 0usize;
    while pos < head.len() {
        let Some(rel) = head[pos..].iter().position(|&b| b == b'_' || b == b'.') else {
            return false;
        };
        let i = pos + rel;
        if head[i] == b'_' {
            if i >= 8 && head[i - 8..=i].eq_ignore_ascii_case(b"citation_") {
                return true;
            }
        } else if i >= 2 && head[i - 2..=i].eq_ignore_ascii_case(b"dc.") {
            let prev_ok = i == 2
                || matches!(
                    head[i - 3],
                    b'"' | b'\'' | b'=' | b' ' | b'\t' | b'\n' | b'\r'
                );
            if prev_ok {
                return true;
            }
        }
        pos = i + 1;
    }
    false
}

/// Slice the bounded `<head>` window (up to `MAX_PRIMARY_META_HEAD_BYTES`,
/// stopping at `</head` when present).
#[inline]
fn head_window_bytes(bytes: &[u8]) -> &[u8] {
    let capped = &bytes[..bytes.len().min(MAX_PRIMARY_META_HEAD_BYTES)];
    if let Some(end) = find_ascii_ci(capped, b"</head") {
        &capped[..end]
    } else {
        capped
    }
}

/// Extract structured academic / researcher primary-source metadata from HTML
/// `<head>` `<meta>` citation & Dublin Core tags (`citation_title`,
/// `citation_author`, `citation_doi`, `citation_arxiv_id`,
/// `citation_publication_date`, `citation_pdf_url`, `citation_journal_title`,
/// `DC.title`, `DC.identifier`) and `<link>` canonical / alternate
/// (`text/markdown`, `application/rss+xml`, `application/atom+xml`) elements in
/// a single zero-DOM head-window pass.
pub fn extract_primary_source_meta(html: &str, page_url: &str) -> PrimarySourceMeta {
    let mut meta = PrimarySourceMeta::default();
    let bytes = html.as_bytes();
    let mut cap = bytes.len().min(MAX_PRIMARY_META_HEAD_BYTES);
    while cap > 0 && !html.is_char_boundary(cap) {
        cap -= 1;
    }
    let window = if let Some(head_end) = find_ascii_ci(&bytes[..cap], b"</head") {
        &html[..head_end]
    } else {
        &html[..cap]
    };
    let wbytes = window.as_bytes();

    let mut base_url_cache: Option<Option<url::Url>> = None;
    let mut has_exact_pub_date = false;
    let mut has_exact_journal = false;
    let mut pos = 0usize;

    while pos < wbytes.len() {
        let Some(rel) = wbytes[pos..].iter().position(|&b| b == b'<') else {
            break;
        };
        pos += rel;
        let rest = &wbytes[pos..];

        // Skip HTML comments.
        if rest.starts_with(b"<!--") {
            if let Some(end_rel) = find_subslice(&rest[4..], b"-->") {
                pos += 4 + end_rel + 3;
                continue;
            }
            break;
        }

        // Skip inline <script> / <style> blocks inside <head>.
        if starts_with_ascii_ci(rest, b"<script")
            && rest
                .get(7)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
        {
            if let Some(close_rel) = find_ascii_ci(&rest[7..], b"</script") {
                pos += 7 + close_rel + 8;
                continue;
            }
            break;
        }
        if starts_with_ascii_ci(rest, b"<style")
            && rest
                .get(6)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
        {
            if let Some(close_rel) = find_ascii_ci(&rest[6..], b"</style") {
                pos += 6 + close_rel + 7;
                continue;
            }
            break;
        }

        // Parse `<meta ...>` tags.
        if starts_with_ascii_ci(rest, b"<meta")
            && rest.get(5).is_some_and(|b| b.is_ascii_whitespace())
        {
            let Some(tag_end_rel) = find_tag_close(&rest[5..]) else {
                break;
            };
            let attrs = &window[pos + 5..pos + 5 + tag_end_rel];
            pos += 5 + tag_end_rel + 1;

            let (name_opt, content_opt) = parse_meta_attrs(attrs);
            let (Some(name_raw), Some(content_raw)) = (name_opt, content_opt) else {
                continue;
            };
            let name = name_raw.trim();
            let content = decode_html_entities_basic(content_raw.trim());
            let content = content.trim();
            if content.is_empty() {
                continue;
            }

            if name.eq_ignore_ascii_case("citation_title") {
                if meta.title.is_none() {
                    meta.title = Some(content.to_owned());
                }
            } else if name.eq_ignore_ascii_case("citation_author") {
                if meta.authors.len() < 64 && !meta.authors.iter().any(|a| a == content) {
                    meta.authors.push(content.to_owned());
                }
            } else if name.eq_ignore_ascii_case("citation_doi") {
                if meta.doi.is_none() {
                    meta.doi = Some(normalize_doi(content));
                }
            } else if name.eq_ignore_ascii_case("citation_arxiv_id") {
                if meta.arxiv_id.is_none() {
                    meta.arxiv_id = Some(normalize_arxiv_id(content));
                }
            } else if name.eq_ignore_ascii_case("citation_publication_date") {
                meta.publication_date = Some(content.to_owned());
                has_exact_pub_date = true;
            } else if (name.eq_ignore_ascii_case("citation_date")
                || name.eq_ignore_ascii_case("citation_online_date"))
                && !has_exact_pub_date
                && meta.publication_date.is_none()
            {
                meta.publication_date = Some(content.to_owned());
            } else if name.eq_ignore_ascii_case("citation_pdf_url") {
                if meta.pdf_url.is_none() {
                    meta.pdf_url = Some(resolve_head_url(content, page_url, &mut base_url_cache));
                }
            } else if name.eq_ignore_ascii_case("citation_journal_title") {
                meta.journal_title = Some(content.to_owned());
                has_exact_journal = true;
            } else if name.eq_ignore_ascii_case("citation_conference_title")
                && !has_exact_journal
                && meta.journal_title.is_none()
            {
                meta.journal_title = Some(content.to_owned());
            } else if name.eq_ignore_ascii_case("dc.title") {
                if meta.dc_title.is_none() {
                    meta.dc_title = Some(content.to_owned());
                }
            } else if name.eq_ignore_ascii_case("dc.identifier") {
                if meta.dc_identifiers.len() < 16
                    && !meta.dc_identifiers.iter().any(|id| id == content)
                {
                    meta.dc_identifiers.push(content.to_owned());
                }
                if meta.doi.is_none()
                    && (starts_with_ascii_ci(content.as_bytes(), b"doi:")
                        || starts_with_ascii_ci(content.as_bytes(), b"10.")
                        || starts_with_ascii_ci(content.as_bytes(), b"https://doi.org/")
                        || starts_with_ascii_ci(content.as_bytes(), b"http://dx.doi.org/"))
                {
                    meta.doi = Some(normalize_doi(content));
                } else if meta.arxiv_id.is_none()
                    && starts_with_ascii_ci(content.as_bytes(), b"arxiv:")
                {
                    meta.arxiv_id = Some(normalize_arxiv_id(content));
                }
            }
            continue;
        }

        // Parse `<link ...>` tags (canonical + alternate markdown/RSS/Atom).
        if starts_with_ascii_ci(rest, b"<link")
            && rest.get(5).is_some_and(|b| b.is_ascii_whitespace())
        {
            let Some(tag_end_rel) = find_tag_close(&rest[5..]) else {
                break;
            };
            let attrs = &window[pos + 5..pos + 5 + tag_end_rel];
            pos += 5 + tag_end_rel + 1;

            let (rel_opt, type_opt, href_opt, title_opt) = parse_link_attrs(attrs);
            let (Some(rel_raw), Some(href_raw)) = (rel_opt, href_opt) else {
                continue;
            };
            let href_decoded = decode_html_entities_basic(href_raw.trim());
            let href_trimmed = href_decoded.trim();
            if href_trimmed.is_empty() {
                continue;
            }

            let mut is_canonical = false;
            let mut is_alternate = false;
            for token in rel_raw.split_ascii_whitespace() {
                if token.eq_ignore_ascii_case("canonical") {
                    is_canonical = true;
                } else if token.eq_ignore_ascii_case("alternate") {
                    is_alternate = true;
                }
            }

            if is_canonical && meta.canonical_url.is_none() {
                meta.canonical_url = Some(resolve_head_url(
                    href_trimmed,
                    page_url,
                    &mut base_url_cache,
                ));
            }
            if is_alternate {
                let media_type = type_opt
                    .unwrap_or("")
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim();
                let is_md = media_type.eq_ignore_ascii_case("text/markdown")
                    || media_type.eq_ignore_ascii_case("text/x-markdown");
                let is_feed = media_type.eq_ignore_ascii_case("application/rss+xml")
                    || media_type.eq_ignore_ascii_case("application/atom+xml");
                if is_md || is_feed {
                    let resolved = resolve_head_url(href_trimmed, page_url, &mut base_url_cache);
                    if is_md && meta.markdown_url.is_none() {
                        meta.markdown_url = Some(resolved.clone());
                    }
                    if meta.alternate_links.len() < 16
                        && !meta.alternate_links.iter().any(|l| l.href == resolved)
                    {
                        let title = title_opt
                            .map(|t| decode_html_entities_basic(t.trim()))
                            .filter(|t| !t.is_empty());
                        meta.alternate_links.push(AlternateLink {
                            href: resolved,
                            media_type: media_type.to_ascii_lowercase(),
                            title,
                        });
                    }
                }
            }
            continue;
        }

        pos += 1;
    }

    meta
}

pub(super) fn parse_meta_attrs(attrs: &str) -> (Option<&str>, Option<&str>) {
    let mut name = None;
    let mut content = None;
    for_each_html_attr(attrs, |k, v| {
        if k.eq_ignore_ascii_case("name") || (name.is_none() && k.eq_ignore_ascii_case("property"))
        {
            name = v;
        } else if k.eq_ignore_ascii_case("content") {
            content = v;
        }
    });
    (name, content)
}

fn parse_link_attrs(attrs: &str) -> (Option<&str>, Option<&str>, Option<&str>, Option<&str>) {
    let mut rel = None;
    let mut media_type = None;
    let mut href = None;
    let mut title = None;
    for_each_html_attr(attrs, |k, v| {
        if k.eq_ignore_ascii_case("rel") {
            rel = v;
        } else if k.eq_ignore_ascii_case("type") {
            media_type = v;
        } else if k.eq_ignore_ascii_case("href") {
            href = v;
        } else if k.eq_ignore_ascii_case("title") {
            title = v;
        }
    });
    (rel, media_type, href, title)
}

pub(super) fn for_each_html_attr<'a>(attrs: &'a str, mut f: impl FnMut(&'a str, Option<&'a str>)) {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let val = &attrs[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(val)
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                Some(&attrs[val_start..i])
            }
        } else {
            None
        };
        f(name, value);
    }
}

pub(super) fn normalize_doi(raw: &str) -> String {
    let s = raw.trim();
    for prefix in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi:",
        "DOI:",
    ] {
        if starts_with_ascii_ci(s.as_bytes(), prefix.as_bytes()) {
            return s[prefix.len()..].trim().to_owned();
        }
    }
    s.to_owned()
}

fn normalize_arxiv_id(raw: &str) -> String {
    let s = raw.trim();
    if starts_with_ascii_ci(s.as_bytes(), b"arxiv:") {
        s[6..].trim().to_owned()
    } else {
        s.to_owned()
    }
}

pub(super) fn resolve_head_url(
    raw: &str,
    page_url: &str,
    base_url_cache: &mut Option<Option<url::Url>>,
) -> String {
    if starts_with_ascii_ci(raw.as_bytes(), b"http://")
        || starts_with_ascii_ci(raw.as_bytes(), b"https://")
    {
        return raw.to_owned();
    }
    if page_url.is_empty() {
        return raw.to_owned();
    }
    let base = base_url_cache.get_or_insert_with(|| url::Url::parse(page_url).ok());
    if let Some(parsed_base) = base {
        if let Ok(joined) = parsed_base.join(raw) {
            return joined.into();
        }
    }
    raw.to_owned()
}

pub(super) fn decode_html_entities_basic(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = bytes[i + 1..bytes.len().min(i + 12)]
                .iter()
                .position(|&b| b == b';')
            {
                let entity = &input[i + 1..i + 1 + semi_rel];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" | "#x27" | "#X27" => Some('\''),
                    "nbsp" => Some(' '),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => {
                        entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i += semi_rel + 2;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
