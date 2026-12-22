//! Image URLs in a page: `srcset`, lazy-loading attributes, OGP and `img`.

use super::*;

// ---------------------------------------------------------------------------
// Source URL Resolution (srcset / lazy-load / OGP / Twitter / img src)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
struct SrcsetEntryRef<'a> {
    url: &'a str,
    width: Option<u32>,
    density: Option<f32>,
}

/// Zero-allocation iterator over an HTML `srcset` attribute, yielding borrowed
/// `(url, width, density)` slices while handling URLs containing commas.
struct SrcsetIter<'a> {
    raw: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SrcsetIter<'a> {
    #[inline]
    pub(super) fn new(raw: &'a str) -> Self {
        Self {
            raw,
            bytes: raw.as_bytes(),
            pos: 0,
        }
    }
}

impl<'a> Iterator for SrcsetIter<'a> {
    type Item = SrcsetEntryRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.bytes;
        let len = bytes.len();
        let mut i = self.pos;

        while i < len {
            // Skip leading whitespace and stray commas.
            while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
                i += 1;
            }
            if i >= len {
                self.pos = len;
                return None;
            }

            // Read URL token (cannot contain ASCII whitespace; trailing comma ends entry if no descriptor).
            let url_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut url_token = &self.raw[url_start..i];
            let mut ended_with_comma = false;
            if let Some(stripped) = url_token.strip_suffix(',') {
                url_token = stripped;
                ended_with_comma = true;
            }

            let mut width: Option<u32> = None;
            let mut density: Option<f32> = None;

            if !ended_with_comma {
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && bytes[i] != b',' {
                    let desc_start = i;
                    while i < len && bytes[i] != b',' {
                        i += 1;
                    }
                    let desc = self.raw[desc_start..i].trim();
                    for part in desc.split_ascii_whitespace() {
                        if let Some(w_str) =
                            part.strip_suffix('w').or_else(|| part.strip_suffix('W'))
                        {
                            if let Ok(w) = w_str.parse::<u32>() {
                                width = Some(w);
                            }
                        } else if let Some(x_str) =
                            part.strip_suffix('x').or_else(|| part.strip_suffix('X'))
                        {
                            if let Ok(x) = x_str.parse::<f32>() {
                                if x.is_finite() && x > 0.0 {
                                    density = Some(x);
                                }
                            }
                        }
                    }
                }
                if i < len && bytes[i] == b',' {
                    i += 1;
                }
            }

            self.pos = i;
            let trimmed_url = url_token.trim();
            if !trimmed_url.is_empty() {
                return Some(SrcsetEntryRef {
                    url: trimmed_url,
                    width,
                    density,
                });
            }
        }

        self.pos = len;
        None
    }
}

const MAX_SRCSET_FALLBACKS: usize = 3;

#[inline]
fn srcset_rank_metric(width: Option<u32>, density: Option<f32>) -> f64 {
    if let Some(w) = width {
        f64::from(w)
    } else if let Some(x) = density {
        f64::from(x) * 1000.0
    } else {
        1.0
    }
}

/// Zero-allocation `srcset` selection: returns the highest-resolution entry and
/// up to `MAX_SRCSET_FALLBACKS` lower-resolution fallback URL slices in
/// descending resolution order.
fn pick_best_srcset_with_fallbacks<'a>(
    raw: &'a str,
) -> Option<(SrcsetEntryRef<'a>, [Option<&'a str>; MAX_SRCSET_FALLBACKS])> {
    let mut best: Option<(f64, SrcsetEntryRef<'a>)> = None;
    let mut fallbacks: [Option<(f64, &'a str)>; MAX_SRCSET_FALLBACKS] =
        [None; MAX_SRCSET_FALLBACKS];

    let insert_fallback = |fallbacks: &mut [Option<(f64, &'a str)>; MAX_SRCSET_FALLBACKS],
                           metric: f64,
                           url: &'a str| {
        if fallbacks
            .iter()
            .any(|slot| slot.is_some_and(|(_, u)| u == url))
        {
            return;
        }
        for idx in 0..MAX_SRCSET_FALLBACKS {
            match fallbacks[idx] {
                None => {
                    fallbacks[idx] = Some((metric, url));
                    return;
                }
                Some((existing_metric, _)) if metric > existing_metric => {
                    for shift in (idx + 1..MAX_SRCSET_FALLBACKS).rev() {
                        fallbacks[shift] = fallbacks[shift - 1];
                    }
                    fallbacks[idx] = Some((metric, url));
                    return;
                }
                _ => {}
            }
        }
    };

    for entry in SrcsetIter::new(raw) {
        let metric = srcset_rank_metric(entry.width, entry.density);
        match best {
            None => best = Some((metric, entry)),
            Some((best_metric, best_entry)) if metric >= best_metric => {
                // Match Iterator::max_by tie-breaking (later equal element wins).
                if best_entry.url != entry.url {
                    insert_fallback(&mut fallbacks, best_metric, best_entry.url);
                }
                best = Some((metric, entry));
            }
            Some((_, best_entry)) => {
                if entry.url != best_entry.url {
                    insert_fallback(&mut fallbacks, metric, entry.url);
                }
            }
        }
    }

    let (_, best_entry) = best?;
    let mut urls: [Option<&'a str>; MAX_SRCSET_FALLBACKS] = [None; MAX_SRCSET_FALLBACKS];
    let mut out_idx = 0;
    for (_, u) in fallbacks.into_iter().flatten() {
        if u != best_entry.url && out_idx < MAX_SRCSET_FALLBACKS {
            urls[out_idx] = Some(u);
            out_idx += 1;
        }
    }
    Some((best_entry, urls))
}

#[inline]
fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[inline]
fn is_simple_relative_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut prev_slash = true;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Reject scheme colons, queries, fragments, backslashes, percent-escapes,
        // whitespace, control chars, non-ASCII, and reserved URL delimiters.
        if !(b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'/' | b'-' | b'_' | b'.' | b'~' | b'@' | b'+' | b'=' | b','
            ))
        {
            return false;
        }
        // Reject dot segments (`/./`, `/../`, leading `./`, `../`, trailing `/.`, `/..`).
        if prev_slash && b == b'.' {
            let next = bytes.get(i + 1).copied();
            if matches!(next, None | Some(b'/')) {
                return false;
            }
            if next == Some(b'.') && matches!(bytes.get(i + 2).copied(), None | Some(b'/')) {
                return false;
            }
        }
        prev_slash = b == b'/';
        i += 1;
    }
    true
}

struct FastUrlBase {
    url: Url,
    origin_len: Option<usize>,
    dir_len: Option<usize>,
}

impl FastUrlBase {
    pub(super) fn new(url: Url) -> Self {
        let is_http = matches!(url.scheme(), "http" | "https") && url.host_str().is_some();
        if !is_http {
            return Self {
                url,
                origin_len: None,
                dir_len: None,
            };
        }
        let s = url.as_str();
        let scheme_end = url.scheme().len() + 3; // "http://" or "https://"
        let path_start = s[scheme_end..].find('/').map(|rel| scheme_end + rel);
        let origin_len = path_start;
        let dir_len = if url.query().is_none() && url.fragment().is_none() {
            path_start.and_then(|ps| s[ps..].rfind('/').map(|rel| ps + rel + 1))
        } else {
            None
        };
        Self {
            url,
            origin_len,
            dir_len,
        }
    }

    fn resolve_http_url(&self, raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if starts_with_ignore_ascii_case(trimmed, "data:")
            || starts_with_ignore_ascii_case(trimmed, "javascript:")
            || starts_with_ignore_ascii_case(trimmed, "blob:")
            || starts_with_ignore_ascii_case(trimmed, "about:")
        {
            return None;
        }

        let bytes = trimmed.as_bytes();
        // Fast path 1: root-relative simple path (`/static/img.png`, not `//...`).
        if bytes[0] == b'/' && bytes.get(1) != Some(&b'/') {
            if let Some(origin_len) = self.origin_len {
                if is_simple_relative_path(&trimmed[1..]) {
                    let prefix = &self.url.as_str()[..origin_len];
                    let mut out = String::with_capacity(prefix.len() + trimmed.len());
                    out.push_str(prefix);
                    out.push_str(trimmed);
                    return Some(out);
                }
            }
        } else if !matches!(bytes[0], b'/' | b'.' | b'?' | b'#') {
            // Fast path 2: simple relative path (`img/42.avif`) without scheme/query/fragment/dot-segments.
            if let Some(dir_len) = self.dir_len {
                if is_simple_relative_path(trimmed) {
                    let prefix = &self.url.as_str()[..dir_len];
                    let mut out = String::with_capacity(prefix.len() + trimmed.len());
                    out.push_str(prefix);
                    out.push_str(trimmed);
                    return Some(out);
                }
            }
        }

        let resolved = self.url.join(trimmed).ok()?;
        if !matches!(resolved.scheme(), "http" | "https") || resolved.host_str().is_none() {
            return None;
        }
        Some(resolved.into())
    }
}

fn compute_candidate_score(
    source: CandidateSource,
    width_hint: Option<u32>,
    density_hint: Option<f32>,
) -> u32 {
    let mut score = source.base_score();
    if let Some(w) = width_hint {
        // Bonus up to +40 for higher width descriptors (e.g. 2000w -> +20, 4000w -> +40).
        score = score.saturating_add((w / 100).min(40));
    }
    if let Some(x) = density_hint {
        let bonus = ((x * 10.0) as u32).min(30);
        score = score.saturating_add(bonus);
    }
    score
}

/// Extract, resolve, deduplicate, and rank candidate image URLs from an HTML page.
///
/// Ranking prioritizes:
/// 1. Highest-resolution `srcset` / `data-srcset` descriptors (`<picture><source>` and `<img>`)
/// 2. Lazy-load original attributes (`data-original`, `data-hi-res-src`, `data-full-src`, `data-src`, `data-lazy-src`)
/// 3. OpenGraph `<meta property="og:image">` / `og:image:secure_url`
/// 4. Twitter Card `<meta name="twitter:image">` / `twitter:image:src`
/// 5. Standard `<img src>`
pub fn extract_image_candidates_from_html(
    html: &str,
    page_url: &str,
) -> Result<Vec<ImageCandidate>, ImageDownloadError> {
    let page_base = Url::parse(page_url).map_err(|e| ImageDownloadError::InvalidUrl {
        url: page_url.to_owned(),
        reason: e.to_string(),
    })?;

    let dom = parse_html5(html, &Html5Options::default()).map_err(|reason| {
        ImageDownloadError::NotAnImage {
            reason: format!("failed to parse HTML document: {reason}"),
            detected_hint: Some("html".to_owned()),
        }
    })?;

    let mut effective_base = FastUrlBase::new(page_base.clone());
    let mut base_seen = false;
    let init_cap = (dom.nodes.len() / 6).clamp(16, 4096);
    let mut dedup: HashMap<String, (usize, ImageCandidate)> = HashMap::with_capacity(init_cap);
    let mut order_counter = 0usize;

    // Single-pass DOM scan; only restarts in the rare case where `<base href>`
    // appears after an earlier candidate (e.g., `<meta og:image>` before `<base>`).
    let mut pass = 0u8;
    while pass < 2 {
        let mut restart_for_late_base = false;

        for node in &dom.nodes {
            if node.kind != NodeKind::Element {
                continue;
            }
            let tag = node.tag.as_ref();
            match tag {
                "base" if !base_seen => {
                    if let Some((_, href)) = node
                        .attrs
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("href"))
                    {
                        if let Ok(joined) = page_base.join(href.trim()) {
                            effective_base = FastUrlBase::new(joined);
                            base_seen = true;
                            if order_counter > 0 && pass == 0 {
                                dedup.clear();
                                order_counter = 0;
                                restart_for_late_base = true;
                                break;
                            }
                        }
                    }
                }
                "meta" => {
                    let mut prop_or_name: Option<&str> = None;
                    let mut content: Option<&str> = None;
                    for (k, v) in &node.attrs {
                        if k.eq_ignore_ascii_case("property") || k.eq_ignore_ascii_case("name") {
                            prop_or_name = Some(v.as_ref());
                        } else if k.eq_ignore_ascii_case("content") {
                            content = Some(v.as_ref());
                        }
                    }
                    if let (Some(key), Some(val)) = (prop_or_name, content) {
                        let k_trim = key.trim();
                        if k_trim.eq_ignore_ascii_case("og:image")
                            || k_trim.eq_ignore_ascii_case("og:image:secure_url")
                            || k_trim.eq_ignore_ascii_case("og:image:url")
                        {
                            record_candidate(
                                &effective_base,
                                &mut dedup,
                                &mut order_counter,
                                val,
                                CandidateSource::OgImage,
                                None,
                                None,
                                None,
                                &[None; MAX_SRCSET_FALLBACKS],
                            );
                        } else if k_trim.eq_ignore_ascii_case("twitter:image")
                            || k_trim.eq_ignore_ascii_case("twitter:image:src")
                        {
                            record_candidate(
                                &effective_base,
                                &mut dedup,
                                &mut order_counter,
                                val,
                                CandidateSource::TwitterImage,
                                None,
                                None,
                                None,
                                &[None; MAX_SRCSET_FALLBACKS],
                            );
                        }
                    }
                }
                "source" => {
                    // `<picture><source srcset="...">`
                    for (k, v) in &node.attrs {
                        if k.eq_ignore_ascii_case("srcset") || k.eq_ignore_ascii_case("data-srcset")
                        {
                            if let Some((best, fallbacks)) =
                                pick_best_srcset_with_fallbacks(v.as_ref())
                            {
                                record_candidate(
                                    &effective_base,
                                    &mut dedup,
                                    &mut order_counter,
                                    best.url,
                                    CandidateSource::Srcset,
                                    best.width,
                                    best.density,
                                    None,
                                    &fallbacks,
                                );
                            }
                        }
                    }
                }
                "img" => {
                    let mut alt: Option<&str> = None;
                    let mut src: Option<&str> = None;
                    let mut srcset: Option<&str> = None;
                    let mut srcset_is_primary = false;
                    let mut lazy: Option<&str> = None;
                    let mut width_attr: Option<u32> = None;

                    for (k, v) in &node.attrs {
                        let k_str = k.as_ref();
                        if k_str.eq_ignore_ascii_case("src") {
                            src = Some(v.as_ref());
                        } else if k_str.eq_ignore_ascii_case("srcset") {
                            srcset = Some(v.as_ref());
                            srcset_is_primary = true;
                        } else if k_str.eq_ignore_ascii_case("data-srcset") {
                            if !srcset_is_primary {
                                srcset = Some(v.as_ref());
                            }
                        } else if k_str.eq_ignore_ascii_case("alt") {
                            let t = v.trim();
                            if !t.is_empty() {
                                alt = Some(t);
                            }
                        } else if k_str.eq_ignore_ascii_case("width") {
                            if let Ok(w) = v.trim().trim_end_matches("px").parse::<u32>() {
                                width_attr = Some(w);
                            }
                        } else if lazy.is_none()
                            && (k_str.eq_ignore_ascii_case("data-original")
                                || k_str.eq_ignore_ascii_case("data-hi-res-src")
                                || k_str.eq_ignore_ascii_case("data-full-src")
                                || k_str.eq_ignore_ascii_case("data-src")
                                || k_str.eq_ignore_ascii_case("data-lazy-src")
                                || k_str.eq_ignore_ascii_case("data-url"))
                        {
                            let trimmed = v.trim();
                            if !trimmed.is_empty() {
                                lazy = Some(trimmed);
                            }
                        }
                    }

                    let mut added_higher = false;
                    if let Some(ss) = srcset {
                        if let Some((best, fallbacks)) = pick_best_srcset_with_fallbacks(ss) {
                            record_candidate(
                                &effective_base,
                                &mut dedup,
                                &mut order_counter,
                                best.url,
                                CandidateSource::Srcset,
                                best.width.or(width_attr),
                                best.density,
                                alt,
                                &fallbacks,
                            );
                            added_higher = true;
                        }
                    }
                    if let Some(lazy_url) = lazy {
                        record_candidate(
                            &effective_base,
                            &mut dedup,
                            &mut order_counter,
                            lazy_url,
                            CandidateSource::LazyAttr,
                            width_attr,
                            None,
                            alt,
                            &[None; MAX_SRCSET_FALLBACKS],
                        );
                        added_higher = true;
                    }
                    if let Some(src_url) = src {
                        let src_w = if added_higher { None } else { width_attr };
                        record_candidate(
                            &effective_base,
                            &mut dedup,
                            &mut order_counter,
                            src_url,
                            CandidateSource::ImgSrc,
                            src_w,
                            None,
                            alt,
                            &[None; MAX_SRCSET_FALLBACKS],
                        );
                    }
                }
                _ => {}
            }
        }

        if !restart_for_late_base {
            break;
        }
        pass += 1;
    }

    let mut ranked: Vec<(usize, ImageCandidate)> = dedup.into_values().collect();
    ranked.sort_by(|(idx_a, a), (idx_b, b)| b.score.cmp(&a.score).then_with(|| idx_a.cmp(idx_b)));
    Ok(ranked.into_iter().map(|(_, c)| c).collect())
}

#[allow(clippy::too_many_arguments)]
fn record_candidate(
    effective_base: &FastUrlBase,
    dedup: &mut HashMap<String, (usize, ImageCandidate)>,
    order_counter: &mut usize,
    raw_url: &str,
    source: CandidateSource,
    width_hint: Option<u32>,
    density_hint: Option<f32>,
    alt: Option<&str>,
    raw_fallbacks: &[Option<&str>; MAX_SRCSET_FALLBACKS],
) {
    let Some(resolved) = effective_base.resolve_http_url(raw_url) else {
        return;
    };
    let score = compute_candidate_score(source, width_hint, density_hint);

    if let Some((_, existing)) = dedup.get_mut(&resolved) {
        if score > existing.score {
            existing.source = source;
            existing.score = score;
            existing.width_hint = width_hint;
            existing.density_hint = density_hint;
            if let Some(a) = alt {
                existing.alt = Some(a.to_owned());
            }
            if raw_fallbacks[0].is_some() {
                let mut fbs = Vec::new();
                for fb in raw_fallbacks.iter().flatten() {
                    if let Some(fb_url) = effective_base.resolve_http_url(fb) {
                        if fb_url != existing.url && !fbs.contains(&fb_url) {
                            fbs.push(fb_url);
                        }
                    }
                }
                if !fbs.is_empty() {
                    existing.fallback_urls = fbs;
                }
            }
        } else {
            if existing.alt.is_none() {
                if let Some(a) = alt {
                    existing.alt = Some(a.to_owned());
                }
            }
            if existing.fallback_urls.is_empty() && raw_fallbacks[0].is_some() {
                for fb in raw_fallbacks.iter().flatten() {
                    if let Some(fb_url) = effective_base.resolve_http_url(fb) {
                        if fb_url != existing.url && !existing.fallback_urls.contains(&fb_url) {
                            existing.fallback_urls.push(fb_url);
                        }
                    }
                }
            }
        }
        return;
    }

    let mut fallback_urls = Vec::new();
    if raw_fallbacks[0].is_some() {
        fallback_urls.reserve(MAX_SRCSET_FALLBACKS);
        for fb in raw_fallbacks.iter().flatten() {
            if let Some(fb_url) = effective_base.resolve_http_url(fb) {
                if fb_url != resolved && !fallback_urls.contains(&fb_url) {
                    fallback_urls.push(fb_url);
                }
            }
        }
    }

    let idx = *order_counter;
    *order_counter += 1;
    let candidate = ImageCandidate {
        url: resolved.clone(),
        source,
        score,
        width_hint,
        density_hint,
        alt: alt.map(str::to_owned),
        fallback_urls,
    };
    dedup.insert(resolved, (idx, candidate));
}
