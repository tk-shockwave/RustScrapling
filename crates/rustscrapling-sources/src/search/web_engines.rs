//! Result pages of the keyless web engines, and their block pages.

use super::*;

fn push_normalized_dom_text(dom: &Dom, id: NodeId, out: &mut String, in_ws: &mut bool) {
    for &child in dom.children(id) {
        let node = dom.node(child);
        match node.kind {
            NodeKind::Text => {
                for ch in node.data.chars() {
                    if ch.is_whitespace() {
                        *in_ws = true;
                    } else {
                        if *in_ws && !out.is_empty() {
                            out.push(' ');
                        }
                        *in_ws = false;
                        out.push(ch);
                    }
                }
            }
            NodeKind::Element => push_normalized_dom_text(dom, child, out, in_ws),
            _ => {}
        }
    }
}

fn normalize_dom_text(dom: &Dom, id: NodeId) -> String {
    let mut out = String::with_capacity(64);
    let mut in_ws = true;
    push_normalized_dom_text(dom, id, &mut out, &mut in_ws);
    out
}

pub fn decode_base64url(input: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(((buf >> bits) & 0xff) as u8);
        }
    }
    String::from_utf8(bytes).ok()
}

#[inline]
fn cached_engine_base_url(engine: BuiltinSearchEngine) -> &'static Url {
    static DDG_BASE: OnceLock<Url> = OnceLock::new();
    static MOJEEK_BASE: OnceLock<Url> = OnceLock::new();
    static BING_BASE: OnceLock<Url> = OnceLock::new();
    static ARXIV_BASE: OnceLock<Url> = OnceLock::new();
    static OPENALEX_BASE: OnceLock<Url> = OnceLock::new();
    static CROSSREF_BASE: OnceLock<Url> = OnceLock::new();
    static WIKI_BASE: OnceLock<Url> = OnceLock::new();
    static HN_BASE: OnceLock<Url> = OnceLock::new();
    match engine {
        BuiltinSearchEngine::Ddg => DDG_BASE
            .get_or_init(|| Url::parse(BuiltinSearchEngine::Ddg.default_endpoint()).unwrap()),
        BuiltinSearchEngine::Mojeek => MOJEEK_BASE
            .get_or_init(|| Url::parse(BuiltinSearchEngine::Mojeek.default_endpoint()).unwrap()),
        BuiltinSearchEngine::Bing => BING_BASE
            .get_or_init(|| Url::parse(BuiltinSearchEngine::Bing.default_endpoint()).unwrap()),
        BuiltinSearchEngine::Arxiv => ARXIV_BASE
            .get_or_init(|| Url::parse(BuiltinSearchEngine::Arxiv.default_endpoint()).unwrap()),
        BuiltinSearchEngine::OpenAlex => OPENALEX_BASE
            .get_or_init(|| Url::parse(BuiltinSearchEngine::OpenAlex.default_endpoint()).unwrap()),
        BuiltinSearchEngine::CrossRef => CROSSREF_BASE
            .get_or_init(|| Url::parse(BuiltinSearchEngine::CrossRef.default_endpoint()).unwrap()),
        BuiltinSearchEngine::Wikipedia => WIKI_BASE
            .get_or_init(|| Url::parse(BuiltinSearchEngine::Wikipedia.default_endpoint()).unwrap()),
        BuiltinSearchEngine::HackerNews => HN_BASE.get_or_init(|| {
            Url::parse(BuiltinSearchEngine::HackerNews.default_endpoint()).unwrap()
        }),
    }
}

#[inline]
pub(super) fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decode a form-urlencoded query value (`+` -> space, `%XX` -> byte).
fn form_percent_decode(raw: &str) -> Option<String> {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < b.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(b[i + 1]), hex_nibble(b[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[inline]
fn find_query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

#[inline]
fn is_clean_absolute_http_url(s: &str) -> bool {
    let bytes = s.as_bytes();
    let rest = if bytes.starts_with(b"https://") {
        &s[8..]
    } else if bytes.starts_with(b"http://") {
        &s[7..]
    } else {
        return false;
    };
    let auth_end = rest
        .as_bytes()
        .iter()
        .position(|&b| matches!(b, b'/' | b'?' | b'#'))
        .unwrap_or(rest.len());
    let auth = &rest[..auth_end];
    if auth.is_empty()
        || !auth
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.'))
    {
        return false;
    }
    let tail = &rest[auth_end..];
    // Reject empty path (Url::parse appends `/` to origin-only URLs), dot segments, or non-ASCII/special chars.
    if tail.is_empty() || !tail.starts_with('/') {
        return false;
    }
    for (i, &c) in tail.as_bytes().iter().enumerate() {
        if c <= 0x20
            || c >= 0x7f
            || matches!(c, b'\\' | b'"' | b'<' | b'>' | b'`' | b'{' | b'}' | b'^')
        {
            return false;
        }
        if c == b'.' && i > 0 && tail.as_bytes()[i - 1] == b'/' {
            let next = tail.as_bytes().get(i + 1).copied();
            if matches!(next, None | Some(b'/') | Some(b'?') | Some(b'#')) {
                return false;
            }
            if next == Some(b'.')
                && matches!(
                    tail.as_bytes().get(i + 2).copied(),
                    None | Some(b'/') | Some(b'?') | Some(b'#')
                )
            {
                return false;
            }
        }
    }
    true
}

#[inline]
fn host_is_or_sub(host: &str, domain: &str) -> bool {
    host.eq_ignore_ascii_case(domain)
        || (host.len() > domain.len()
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            && host[host.len() - domain.len()..].eq_ignore_ascii_case(domain))
}

/// Unwrap search engine redirect wrappers (such as DuckDuckGo `/l/?uddg=...`
/// and Bing `/ck/a?...&u=a1...`) to their clean HTTP(S) target URL.
pub fn unwrap_search_redirect_url(engine: BuiltinSearchEngine, raw_href: &str) -> Option<String> {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("javascript:") {
        return None;
    }

    // Fast path for DDG `//duckduckgo.com/l/?uddg=...` and `https://duckduckgo.com/l/?uddg=...`
    if let Some(after_host) = trimmed
        .strip_prefix("//duckduckgo.com")
        .or_else(|| trimmed.strip_prefix("https://duckduckgo.com"))
        .or_else(|| trimmed.strip_prefix("https://html.duckduckgo.com"))
    {
        if let Some(q) = after_host
            .strip_prefix("/l/?")
            .or_else(|| after_host.strip_prefix("/l?"))
        {
            let q = q.split('#').next().unwrap_or(q);
            let raw_uddg = find_query_param(q, "uddg")?;
            let decoded = form_percent_decode(raw_uddg)?;
            if is_clean_absolute_http_url(&decoded) {
                return Some(decoded);
            }
            let target_url = Url::parse(&decoded).ok()?;
            return matches!(target_url.scheme(), "http" | "https").then(|| target_url.into());
        }
        if after_host.starts_with("/y.js") {
            return None;
        }
    }

    // Fast path for Bing `https://www.bing.com/ck/a?...&u=a1...`
    if let Some(after_host) = trimmed
        .strip_prefix("https://www.bing.com")
        .or_else(|| trimmed.strip_prefix("https://bing.com"))
    {
        if let Some(rest) = after_host.strip_prefix("/ck/a") {
            if let Some((_, q)) = rest.split_once('?') {
                let q = q.split('#').next().unwrap_or(q);
                let raw_u = find_query_param(q, "u")?;
                let decoded_param = if raw_u.as_bytes().iter().any(|&b| b == b'%' || b == b'+') {
                    form_percent_decode(raw_u)?
                } else {
                    raw_u.to_owned()
                };
                let decoded = if let Some(b64) = decoded_param.strip_prefix("a1") {
                    decode_base64url(b64)?
                } else {
                    decoded_param
                };
                if is_clean_absolute_http_url(&decoded) {
                    return Some(decoded);
                }
                let target_url = Url::parse(&decoded).ok()?;
                return matches!(target_url.scheme(), "http" | "https").then(|| target_url.into());
            }
        }
    }

    // Fast path for direct clean HTTP(S) URLs (no redirect wrapper).
    if is_clean_absolute_http_url(trimmed) {
        let rest = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .unwrap();
        let slash = rest.find('/').unwrap_or(rest.len());
        let host = &rest[..slash];
        let path_part = rest[slash..].split(['?', '#']).next().unwrap_or("");
        let is_ddg_special = (engine == BuiltinSearchEngine::Ddg
            || host_is_or_sub(host, "duckduckgo.com"))
            && (path_part == "/l/" || path_part == "/l" || path_part == "/y.js");
        let is_bing_special = (engine == BuiltinSearchEngine::Bing
            || host_is_or_sub(host, "bing.com"))
            && path_part.starts_with("/ck/a");
        if !is_ddg_special && !is_bing_special {
            return Some(trimmed.to_owned());
        }
    }

    let base = cached_engine_base_url(engine);
    let parsed = if trimmed.starts_with("//") {
        let mut normalized = String::with_capacity(6 + trimmed.len());
        normalized.push_str("https:");
        normalized.push_str(trimmed);
        Url::parse(&normalized)
            .or_else(|_| base.join(&normalized))
            .ok()?
    } else {
        Url::parse(trimmed).or_else(|_| base.join(trimmed)).ok()?
    };

    let host = parsed.host_str().unwrap_or("");
    let path = parsed.path();

    // DuckDuckGo redirect wrapper: /l/?uddg=<percent-encoded-url>
    if (engine == BuiltinSearchEngine::Ddg || host_is_or_sub(host, "duckduckgo.com"))
        && (path == "/l/" || path == "/l")
    {
        let target = parsed
            .query_pairs()
            .find(|(k, _)| k == "uddg")
            .map(|(_, v)| v.into_owned())?;
        let target_url = Url::parse(&target).ok()?;
        return matches!(target_url.scheme(), "http" | "https").then(|| target_url.into());
    }

    // Skip DuckDuckGo ad redirects.
    if host_is_or_sub(host, "duckduckgo.com") && path == "/y.js" {
        return None;
    }

    // Bing click redirect wrapper: /ck/a?...&u=a1<base64url>
    if (engine == BuiltinSearchEngine::Bing || host_is_or_sub(host, "bing.com"))
        && path.starts_with("/ck/a")
    {
        let u_val = parsed
            .query_pairs()
            .find(|(k, _)| k == "u")
            .map(|(_, v)| v.into_owned())?;
        let decoded = if let Some(b64) = u_val.strip_prefix("a1") {
            decode_base64url(b64)?
        } else {
            u_val
        };
        let target_url = Url::parse(&decoded).ok()?;
        return matches!(target_url.scheme(), "http" | "https").then(|| target_url.into());
    }

    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }

    Some(parsed.into())
}

#[inline]
fn has_class(dom: &Dom, id: NodeId, target: &str) -> bool {
    let Some(classes) = dom.attr(id, "class") else {
        return false;
    };
    classes.split_ascii_whitespace().any(|tok| tok == target)
}

fn collect_ddg_containers(dom: &Dom, root: NodeId, stack: &mut Vec<NodeId>) -> Vec<NodeId> {
    let mut containers = Vec::with_capacity(32);
    stack.clear();
    stack.push(root);
    while let Some(id) = stack.pop() {
        let node = dom.node(id);
        if node.is_element() {
            if let Some(classes) = dom.attr(id, "class") {
                let mut is_result = false;
                let mut is_ad_or_more = false;
                for tok in classes.split_ascii_whitespace() {
                    if tok == "result" {
                        is_result = true;
                    } else if tok == "result--ad" || tok == "result--more" {
                        is_ad_or_more = true;
                    }
                }
                if is_result && !is_ad_or_more {
                    containers.push(id);
                }
            }
            for &c in node.children.iter().rev() {
                if dom.node(c).is_element() {
                    stack.push(c);
                }
            }
        }
    }
    containers
}

fn collect_mojeek_containers(dom: &Dom, root: NodeId, stack: &mut Vec<NodeId>) -> Vec<NodeId> {
    // Priority 0: `ul.results-standard > li`
    // Priority 1: `.results-standard li`
    // Priority 2: `li.result`
    let mut p0 = Vec::new();
    let mut p1 = Vec::new();
    let mut p2 = Vec::new();
    stack.clear();
    stack.push(root);
    while let Some(id) = stack.pop() {
        let node = dom.node(id);
        if !node.is_element() {
            continue;
        }
        let tag: &str = &node.tag;
        if has_class(dom, id, "results-standard") {
            if tag == "ul" {
                for &c in &node.children {
                    let cn = dom.node(c);
                    if cn.is_element() && &*cn.tag == "li" {
                        p0.push(c);
                    }
                }
            }
            if p0.is_empty() {
                let mut sub_stack = Vec::with_capacity(32);
                for &c in node.children.iter().rev() {
                    if dom.node(c).is_element() {
                        sub_stack.push(c);
                    }
                }
                while let Some(sub) = sub_stack.pop() {
                    let sn = dom.node(sub);
                    if &*sn.tag == "li" {
                        p1.push(sub);
                    }
                    for &c in sn.children.iter().rev() {
                        if dom.node(c).is_element() {
                            sub_stack.push(c);
                        }
                    }
                }
            }
        } else if p0.is_empty() && p1.is_empty() && tag == "li" && has_class(dom, id, "result") {
            p2.push(id);
        }
        for &c in node.children.iter().rev() {
            if dom.node(c).is_element() {
                stack.push(c);
            }
        }
    }
    if !p0.is_empty() {
        p0
    } else if !p1.is_empty() {
        p1
    } else {
        p2
    }
}

fn collect_bing_containers(dom: &Dom, root: NodeId, stack: &mut Vec<NodeId>) -> Vec<NodeId> {
    let mut containers = Vec::with_capacity(32);
    stack.clear();
    stack.push(root);
    while let Some(id) = stack.pop() {
        let node = dom.node(id);
        if node.is_element() {
            if &*node.tag == "li" && has_class(dom, id, "b_algo") {
                containers.push(id);
            }
            for &c in node.children.iter().rev() {
                if dom.node(c).is_element() {
                    stack.push(c);
                }
            }
        }
    }
    containers
}

/// Single-pass descendant scan inside a result container that locates both the highest-priority
/// link element and highest-priority snippet element without parsing CSS selectors.
fn find_container_link_and_snippet(
    dom: &Dom,
    engine: BuiltinSearchEngine,
    container: NodeId,
    stack: &mut Vec<(NodeId, u8)>,
) -> (Option<NodeId>, Option<NodeId>) {
    // Bitflags carried down the DFS stack:
    const FLAG_IN_RESULT_TITLE: u8 = 1 << 0;
    const FLAG_IN_H2: u8 = 1 << 1;
    const FLAG_IN_B_TITLE: u8 = 1 << 2;
    const FLAG_IN_B_CAPTION: u8 = 1 << 3;

    let mut best_link: Option<(u8, NodeId)> = None;
    let mut best_snip: Option<(u8, NodeId)> = None;

    stack.clear();
    let root_node = dom.node(container);
    for &c in root_node.children.iter().rev() {
        if dom.node(c).is_element() {
            stack.push((c, 0));
        }
    }

    while let Some((id, flags)) = stack.pop() {
        let node = dom.node(id);
        let tag: &str = &node.tag;
        let classes = dom.attr(id, "class");

        let mut next_flags = flags;
        match engine {
            BuiltinSearchEngine::Ddg => {
                if let Some(cls) = classes {
                    for tok in cls.split_ascii_whitespace() {
                        match tok {
                            "result__a" if tag == "a" => {
                                if best_link.is_none_or(|(p, _)| 0 < p) {
                                    best_link = Some((0, id));
                                }
                            }
                            "result__title" => next_flags |= FLAG_IN_RESULT_TITLE,
                            "result__snippet" => {
                                if best_snip.is_none_or(|(p, _)| 0 < p) {
                                    best_snip = Some((0, id));
                                }
                            }
                            "result__body" if best_snip.is_none_or(|(p, _)| 1 < p) => {
                                best_snip = Some((1, id));
                            }
                            _ => {}
                        }
                    }
                }
                if tag == "a"
                    && (flags & FLAG_IN_RESULT_TITLE) != 0
                    && best_link.is_none_or(|(p, _)| 1 < p)
                {
                    best_link = Some((1, id));
                }
            }
            BuiltinSearchEngine::Mojeek => {
                if tag == "h2" {
                    next_flags |= FLAG_IN_H2;
                }
                if let Some(cls) = classes {
                    for tok in cls.split_ascii_whitespace() {
                        match tok {
                            "title" if tag == "a" => {
                                if best_link.is_none_or(|(p, _)| 0 < p) {
                                    best_link = Some((0, id));
                                }
                            }
                            "ob" if tag == "a" => {
                                if best_link.is_none_or(|(p, _)| 2 < p) {
                                    best_link = Some((2, id));
                                }
                            }
                            "s" => {
                                let prio = if tag == "p" { 0 } else { 1 };
                                if best_snip.is_none_or(|(p, _)| prio < p) {
                                    best_snip = Some((prio, id));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if tag == "a" && (flags & FLAG_IN_H2) != 0 && best_link.is_none_or(|(p, _)| 1 < p) {
                    best_link = Some((1, id));
                }
                if tag == "p" && best_snip.is_none_or(|(p, _)| 2 < p) {
                    best_snip = Some((2, id));
                }
            }
            BuiltinSearchEngine::Bing => {
                if tag == "h2" {
                    next_flags |= FLAG_IN_H2;
                }
                if let Some(cls) = classes {
                    for tok in cls.split_ascii_whitespace() {
                        match tok {
                            "b_title" => next_flags |= FLAG_IN_B_TITLE,
                            "b_caption" => next_flags |= FLAG_IN_B_CAPTION,
                            "b_lineclamp2" if tag == "p" => {
                                if best_snip.is_none_or(|(p, _)| 1 < p) {
                                    best_snip = Some((1, id));
                                }
                            }
                            "b_lineclamp3" if tag == "p" => {
                                if best_snip.is_none_or(|(p, _)| 2 < p) {
                                    best_snip = Some((2, id));
                                }
                            }
                            "b_lineclamp4" if tag == "p" => {
                                if best_snip.is_none_or(|(p, _)| 3 < p) {
                                    best_snip = Some((3, id));
                                }
                            }
                            "b_snippet" if best_snip.is_none_or(|(p, _)| 4 < p) => {
                                best_snip = Some((4, id));
                            }
                            _ => {}
                        }
                    }
                }
                if tag == "a" {
                    let prio = if (flags & FLAG_IN_H2) != 0 {
                        0
                    } else if (flags & FLAG_IN_B_TITLE) != 0 {
                        1
                    } else {
                        2
                    };
                    if best_link.is_none_or(|(p, _)| prio < p) {
                        best_link = Some((prio, id));
                    }
                } else if tag == "p" {
                    let prio = if (flags & FLAG_IN_B_CAPTION) != 0 {
                        0
                    } else {
                        5
                    };
                    if best_snip.is_none_or(|(p, _)| prio < p) {
                        best_snip = Some((prio, id));
                    }
                }
            }
            BuiltinSearchEngine::Arxiv
            | BuiltinSearchEngine::OpenAlex
            | BuiltinSearchEngine::CrossRef
            | BuiltinSearchEngine::Wikipedia
            | BuiltinSearchEngine::HackerNews => {}
        }

        // Stop early when both highest-priority targets are already found.
        if matches!(best_link, Some((0, _))) && matches!(best_snip, Some((0, _))) {
            break;
        }

        for &c in node.children.iter().rev() {
            if dom.node(c).is_element() {
                stack.push((c, next_flags));
            }
        }
    }

    (best_link.map(|(_, id)| id), best_snip.map(|(_, id)| id))
}

/// Extract `(url, title, snippet)` search hits from a built-in engine's HTML
/// response using direct DOM traversal.
pub fn parse_builtin_search_html(
    engine: BuiltinSearchEngine,
    html: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let dom = parse_html5(html, &Html5Options::default())?;
    let Some(root) = dom.document_element() else {
        return Ok(Vec::new());
    };

    let mut walk_stack: Vec<NodeId> = Vec::with_capacity(64);
    let containers = match engine {
        BuiltinSearchEngine::Ddg => collect_ddg_containers(&dom, root, &mut walk_stack),
        BuiltinSearchEngine::Mojeek => collect_mojeek_containers(&dom, root, &mut walk_stack),
        BuiltinSearchEngine::Bing => collect_bing_containers(&dom, root, &mut walk_stack),
        BuiltinSearchEngine::Arxiv
        | BuiltinSearchEngine::OpenAlex
        | BuiltinSearchEngine::CrossRef
        | BuiltinSearchEngine::Wikipedia
        | BuiltinSearchEngine::HackerNews => Vec::new(),
    };

    let cap = limit.min(containers.len());
    let mut seen = HashSet::with_capacity(cap);
    let mut hits = Vec::with_capacity(cap);
    let mut sub_stack: Vec<(NodeId, u8)> = Vec::with_capacity(32);

    for container in containers {
        let (Some(link_id), snip_opt) =
            find_container_link_and_snippet(&dom, engine, container, &mut sub_stack)
        else {
            continue;
        };
        let Some(raw_href) = dom.attr(link_id, "href") else {
            continue;
        };
        let Some(url) = unwrap_search_redirect_url(engine, raw_href) else {
            continue;
        };
        let key = canonicalize_url(&url);
        if !seen.insert(key) {
            continue;
        }

        let title = normalize_dom_text(&dom, link_id);
        let snippet = match snip_opt {
            Some(snip_id) => normalize_dom_text(&dom, snip_id),
            None => String::new(),
        };

        hits.push(SearchHit {
            url,
            title,
            snippet,
        });
        if hits.len() >= limit {
            break;
        }
    }

    Ok(hits)
}

pub fn build_builtin_search_url(endpoint: &str, query: &str) -> Result<String, String> {
    let mut parsed = Url::parse(endpoint)
        .map_err(|e| format!("invalid built-in search endpoint '{endpoint}': {e}"))?;
    parsed.query_pairs_mut().append_pair("q", query);
    Ok(parsed.into())
}

pub fn detect_block_reason(status: u16, html: &str) -> Option<String> {
    if status == 202 {
        return Some("HTTP 202 anti-bot challenge".to_string());
    }
    let bytes = html.as_bytes();
    const MARKERS: [(&[u8], &str); 11] = [
        (b"anomaly.js", "anti-bot anomaly challenge"),
        (b"bots use duckduckgo", "DuckDuckGo bot challenge"),
        (b"please complete the following challenge", "bot challenge"),
        (b"g-recaptcha", "reCAPTCHA challenge"),
        (b"h-captcha", "hCaptcha challenge"),
        (b"cf-chl-", "Cloudflare challenge"),
        (b"verify you are human", "human verification challenge"),
        (b"unusual traffic", "unusual traffic block"),
        (b"are you a robot", "robot verification challenge"),
        (b"captcha", "CAPTCHA challenge"),
        (b"access denied", "access denied"),
    ];
    // Single-pass 256-entry first-byte bitmask scan: preserves exact priority
    // order while reading the HTML buffer only once instead of 11 times.
    const FIRST_MASK: [u16; 256] = {
        let mut table = [0u16; 256];
        let mut idx = 0usize;
        while idx < MARKERS.len() {
            let b = MARKERS[idx].0[0];
            let bit = 1u16 << idx;
            table[b as usize] |= bit;
            if b >= b'a' && b <= b'z' {
                table[(b - 32) as usize] |= bit;
            }
            idx += 1;
        }
        table
    };
    let len = bytes.len();
    if len < 7 {
        return None;
    }
    let mut best_idx = MARKERS.len();
    let mut active_mask: u16 = (1u16 << MARKERS.len()) - 1;
    for (i, &b) in bytes.iter().enumerate() {
        let mut mask = FIRST_MASK[b as usize] & active_mask;
        if mask == 0 {
            continue;
        }
        while mask != 0 {
            let idx = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let needle = MARKERS[idx].0;
            let nlen = needle.len();
            if i + nlen <= len
                && bytes[i + 1].eq_ignore_ascii_case(&needle[1])
                && bytes[i + nlen - 1].eq_ignore_ascii_case(&needle[nlen - 1])
                && bytes[i..i + nlen].eq_ignore_ascii_case(needle)
            {
                best_idx = idx;
                if idx == 0 {
                    return Some(format!("{} detected", MARKERS[0].1));
                }
                active_mask = (1u16 << idx) - 1;
                break;
            }
        }
    }
    if best_idx < MARKERS.len() {
        Some(format!("{} detected", MARKERS[best_idx].1))
    } else {
        None
    }
}
