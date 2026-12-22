//! arXiv, OpenAlex, CrossRef, Wikipedia and Hacker News.

use super::*;

// ---------------------------------------------------------------------------
// Academic & Primary Knowledge Swarm Legs (pure HTTP, zero API keys)
// ---------------------------------------------------------------------------

/// Default strict per-leg timeout budget for Multi-Engine Swarm legs.
pub const DEFAULT_SWARM_LEG_TIMEOUT: Duration = Duration::from_millis(2500);

/// Tight grace window after Swarm quorum is reached before cancelling slow stragglers.
pub const DEFAULT_SWARM_QUORUM_GRACE: Duration = Duration::from_millis(80);

/// Build the request URL for any built-in Web or Knowledge Swarm leg.
pub fn build_swarm_leg_url(
    engine: BuiltinSearchEngine,
    endpoint: &str,
    query: &str,
    language: Option<&str>,
    limit: usize,
) -> Result<String, String> {
    let lim = limit.clamp(1, 25);
    match engine {
        BuiltinSearchEngine::Ddg | BuiltinSearchEngine::Mojeek | BuiltinSearchEngine::Bing => {
            build_builtin_search_url(endpoint, query)
        }
        BuiltinSearchEngine::Arxiv => {
            let mut parsed = Url::parse(endpoint)
                .map_err(|e| format!("invalid arXiv endpoint '{endpoint}': {e}"))?;
            parsed
                .query_pairs_mut()
                .append_pair("search_query", &format!("all:{query}"))
                .append_pair("start", "0")
                .append_pair("max_results", &lim.to_string())
                .append_pair("sortBy", "relevance");
            Ok(parsed.into())
        }
        BuiltinSearchEngine::OpenAlex => {
            let mut parsed = Url::parse(endpoint)
                .map_err(|e| format!("invalid OpenAlex endpoint '{endpoint}': {e}"))?;
            parsed
                .query_pairs_mut()
                .append_pair("search", query)
                .append_pair("per-page", &lim.to_string())
                .append_pair(
                    "select",
                    "id,doi,title,publication_year,primary_location,open_access,abstract_inverted_index",
                );
            Ok(parsed.into())
        }
        BuiltinSearchEngine::CrossRef => {
            let mut parsed = Url::parse(endpoint)
                .map_err(|e| format!("invalid CrossRef endpoint '{endpoint}': {e}"))?;
            parsed
                .query_pairs_mut()
                .append_pair("query", query)
                .append_pair("rows", &lim.to_string())
                .append_pair("select", "DOI,URL,title,abstract,container-title,published");
            Ok(parsed.into())
        }
        BuiltinSearchEngine::Wikipedia => {
            // Route default en.wikipedia.org endpoint to language-specific Wikipedia when requested.
            let effective_endpoint =
                if endpoint == BuiltinSearchEngine::Wikipedia.default_endpoint() {
                    if let Some(lang) = language.and_then(extract_wiki_lang_code) {
                        format!("https://{lang}.wikipedia.org/w/api.php")
                    } else {
                        endpoint.to_string()
                    }
                } else {
                    endpoint.to_string()
                };
            let mut parsed = Url::parse(&effective_endpoint)
                .map_err(|e| format!("invalid Wikipedia endpoint '{effective_endpoint}': {e}"))?;
            if parsed.path().contains("/rest.php/") {
                parsed
                    .query_pairs_mut()
                    .append_pair("q", query)
                    .append_pair("limit", &lim.to_string());
            } else {
                parsed
                    .query_pairs_mut()
                    .append_pair("action", "opensearch")
                    .append_pair("search", query)
                    .append_pair("limit", &lim.to_string())
                    .append_pair("namespace", "0")
                    .append_pair("format", "json");
            }
            Ok(parsed.into())
        }
        BuiltinSearchEngine::HackerNews => {
            let mut parsed = Url::parse(endpoint)
                .map_err(|e| format!("invalid HN Algolia endpoint '{endpoint}': {e}"))?;
            parsed
                .query_pairs_mut()
                .append_pair("query", query)
                .append_pair("tags", "story")
                .append_pair("hitsPerPage", &lim.to_string());
            Ok(parsed.into())
        }
    }
}

fn extract_wiki_lang_code(lang: &str) -> Option<&str> {
    let primary = lang
        .split([',', ';'])
        .next()?
        .trim()
        .split(['-', '_'])
        .next()?;
    if (2..=3).contains(&primary.len()) && primary.bytes().all(|b| b.is_ascii_alphabetic()) {
        Some(primary)
    } else {
        None
    }
}

/// Dispatch response parsing by engine type (HTML web engines vs Atom/JSON knowledge legs).
pub fn parse_builtin_search_response(
    engine: BuiltinSearchEngine,
    body: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    match engine {
        BuiltinSearchEngine::Ddg | BuiltinSearchEngine::Mojeek | BuiltinSearchEngine::Bing => {
            parse_builtin_search_html(engine, body, limit)
        }
        BuiltinSearchEngine::Arxiv => parse_arxiv_atom_xml(body, limit),
        BuiltinSearchEngine::OpenAlex => parse_openalex_works_json(body, limit),
        BuiltinSearchEngine::CrossRef => parse_crossref_works_json(body, limit),
        BuiltinSearchEngine::Wikipedia => parse_wikipedia_search_json(body, limit),
        BuiltinSearchEngine::HackerNews => parse_hn_algolia_json(body, limit),
    }
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(256));
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            prev_ws = true;
        } else {
            if prev_ws && !out.is_empty() {
                out.push(' ');
            }
            prev_ws = false;
            out.push(ch);
        }
    }
    out
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    if let Ok(cp) = u32::from_str_radix(&entity[2..], 16) {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                }
                _ if entity.starts_with('#') => {
                    if let Ok(cp) = entity[1..].parse::<u32>() {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            rest = &after[semi + 1..];
        } else {
            out.push_str(&rest[amp..]);
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_simple_xml_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    collapse_whitespace(&decode_xml_entities(&out))
}

fn extract_xml_tag_value<'a>(chunk: &'a str, tag: &str) -> Option<&'a str> {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let start = chunk.find(&open_prefix)?;
    let after_open = &chunk[start + open_prefix.len()..];
    // Ensure tag boundary (`>` or whitespace).
    let first = after_open.as_bytes().first().copied()?;
    if first != b'>' && !first.is_ascii_whitespace() {
        return None;
    }
    let gt = after_open.find('>')?;
    let body_start = start + open_prefix.len() + gt + 1;
    let end_rel = chunk[body_start..].find(&close_tag)?;
    Some(&chunk[body_start..body_start + end_rel])
}

fn truncate_snippet(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars * 2));
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

/// Parse arXiv Atom XML (`export.arxiv.org/api/query`) into [`SearchHit`]s.
pub fn parse_arxiv_atom_xml(xml: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut hits = Vec::with_capacity(limit.min(25));
    let mut seen = HashSet::with_capacity(limit.min(25));
    let mut rest = xml;

    while let Some(entry_start) = rest.find("<entry") {
        let after_start = &rest[entry_start..];
        let Some(entry_end) = after_start.find("</entry>") else {
            break;
        };
        let entry = &after_start[..entry_end + "</entry>".len()];
        rest = &after_start[entry_end + "</entry>".len()..];

        let Some(raw_id) = extract_xml_tag_value(entry, "id") else {
            continue;
        };
        let mut url = decode_xml_entities(raw_id).trim().to_owned();
        if let Some(suffix) = url.strip_prefix("http://arxiv.org/") {
            url = format!("https://arxiv.org/{suffix}");
        }
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            continue;
        }
        let canon = canonicalize_url(&url);
        if !seen.insert(canon) {
            continue;
        }

        let title = extract_xml_tag_value(entry, "title")
            .map(|t| collapse_whitespace(&decode_xml_entities(t)))
            .unwrap_or_default();
        let summary = extract_xml_tag_value(entry, "summary")
            .map(|s| truncate_snippet(&collapse_whitespace(&decode_xml_entities(s)), 280))
            .unwrap_or_default();

        hits.push(SearchHit {
            url,
            title,
            snippet: summary,
        });
        if hits.len() >= limit {
            break;
        }
    }
    Ok(hits)
}

/// Reconstruct a readable snippet from OpenAlex's `abstract_inverted_index`.
fn reconstruct_openalex_abstract(inv: &serde_json::Value, max_words: usize) -> String {
    let Some(map) = inv.as_object() else {
        return String::new();
    };
    let mut pairs: Vec<(usize, &str)> = Vec::new();
    for (word, positions) in map {
        if let Some(arr) = positions.as_array() {
            for pos in arr {
                if let Some(p) = pos.as_u64() {
                    let idx = p as usize;
                    if idx < max_words {
                        pairs.push((idx, word.as_str()));
                    }
                }
            }
        }
    }
    if pairs.is_empty() {
        return String::new();
    }
    pairs.sort_unstable_by_key(|(idx, _)| *idx);
    let mut out = String::with_capacity(256);
    for (_, word) in pairs {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() >= 280 {
            break;
        }
    }
    truncate_snippet(&out, 280)
}

/// Parse OpenAlex Works API JSON (`api.openalex.org/works`) into [`SearchHit`]s.
pub fn parse_openalex_works_json(raw: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid OpenAlex JSON: {e}"))?;
    let Some(results) = val.get("results").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut hits = Vec::with_capacity(limit.min(results.len()));
    let mut seen = HashSet::with_capacity(limit.min(results.len()));
    for item in results {
        let url_opt = item
            .pointer("/open_access/oa_url")
            .and_then(|v| v.as_str())
            .filter(|s| s.starts_with("http"))
            .or_else(|| {
                item.pointer("/primary_location/landing_page_url")
                    .and_then(|v| v.as_str())
                    .filter(|s| s.starts_with("http"))
            })
            .or_else(|| {
                item.get("doi")
                    .and_then(|v| v.as_str())
                    .filter(|s| s.starts_with("http"))
            })
            .or_else(|| {
                item.get("id")
                    .and_then(|v| v.as_str())
                    .filter(|s| s.starts_with("http"))
            });
        let Some(url) = url_opt else {
            continue;
        };
        let canon = canonicalize_url(url);
        if !seen.insert(canon) {
            continue;
        }
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(collapse_whitespace)
            .unwrap_or_default();
        let mut snippet = item
            .get("abstract_inverted_index")
            .map(|inv| reconstruct_openalex_abstract(inv, 60))
            .unwrap_or_default();
        if snippet.is_empty() {
            if let Some(year) = item.get("publication_year").and_then(|v| v.as_u64()) {
                snippet = format!("OpenAlex work ({year})");
            }
        }
        hits.push(SearchHit {
            url: url.to_owned(),
            title,
            snippet,
        });
        if hits.len() >= limit {
            break;
        }
    }
    Ok(hits)
}

/// Parse CrossRef Works API JSON (`api.crossref.org/works`) into [`SearchHit`]s.
pub fn parse_crossref_works_json(raw: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid CrossRef JSON: {e}"))?;
    let Some(items) = val.pointer("/message/items").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut hits = Vec::with_capacity(limit.min(items.len()));
    let mut seen = HashSet::with_capacity(limit.min(items.len()));
    for item in items {
        let url = item
            .get("URL")
            .and_then(|v| v.as_str())
            .filter(|s| s.starts_with("http"))
            .map(str::to_owned)
            .or_else(|| {
                item.get("DOI")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(|doi| format!("https://doi.org/{}", doi.trim()))
            });
        let Some(url) = url else {
            continue;
        };
        let canon = canonicalize_url(&url);
        if !seen.insert(canon) {
            continue;
        }
        let title = item
            .get("title")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .map(collapse_whitespace)
            .unwrap_or_default();
        let snippet = item
            .get("abstract")
            .and_then(|v| v.as_str())
            .map(|a| truncate_snippet(&strip_simple_xml_tags(a), 280))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                item.get("container-title")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                    .map(|j| format!("Published in {j}"))
            })
            .unwrap_or_default();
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

/// Parse Wikipedia OpenSearch (`[query, titles, descriptions, urls]`) or
/// Wikipedia REST search (`{"pages": [...]}`) JSON into [`SearchHit`]s.
pub fn parse_wikipedia_search_json(raw: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid Wikipedia JSON: {e}"))?;
    let mut hits = Vec::with_capacity(limit.min(20));
    let mut seen = HashSet::with_capacity(limit.min(20));

    // OpenSearch 4-element tuple format: [query, [titles], [descriptions], [urls]]
    if let Some(arr) = val.as_array() {
        if arr.len() >= 4 {
            let titles = arr[1].as_array();
            let descs = arr[2].as_array();
            let urls = arr[3].as_array();
            if let Some(urls) = urls {
                for (i, u_val) in urls.iter().enumerate() {
                    let Some(url) = u_val.as_str().filter(|s| s.starts_with("http")) else {
                        continue;
                    };
                    if !seen.insert(canonicalize_url(url)) {
                        continue;
                    }
                    let title = titles
                        .and_then(|t| t.get(i))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_owned();
                    let snippet = descs
                        .and_then(|d| d.get(i))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_owned();
                    hits.push(SearchHit {
                        url: url.to_owned(),
                        title,
                        snippet,
                    });
                    if hits.len() >= limit {
                        break;
                    }
                }
            }
        }
        return Ok(hits);
    }

    // REST v1 search format: { "pages": [ { "key": "...", "title": "...", "description": "...", "excerpt": "..." } ] }
    if let Some(pages) = val.get("pages").and_then(|v| v.as_array()) {
        for page in pages {
            let Some(key) = page.get("key").and_then(|v| v.as_str()) else {
                continue;
            };
            let url = format!("https://en.wikipedia.org/wiki/{key}");
            if !seen.insert(canonicalize_url(&url)) {
                continue;
            }
            let title = page
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(key)
                .to_owned();
            let snippet = page
                .get("description")
                .and_then(|v| v.as_str())
                .or_else(|| page.get("excerpt").and_then(|v| v.as_str()))
                .map(|s| truncate_snippet(&strip_simple_xml_tags(s), 280))
                .unwrap_or_default();
            hits.push(SearchHit {
                url,
                title,
                snippet,
            });
            if hits.len() >= limit {
                break;
            }
        }
    }
    Ok(hits)
}

/// Parse Hacker News Algolia API JSON (`hn.algolia.com/api/v1/search`) into [`SearchHit`]s.
pub fn parse_hn_algolia_json(raw: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid HN Algolia JSON: {e}"))?;
    let Some(items) = val.get("hits").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut hits = Vec::with_capacity(limit.min(items.len()));
    let mut seen = HashSet::with_capacity(limit.min(items.len()));
    for item in items {
        let url = item
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| s.starts_with("http"))
            .map(str::to_owned)
            .or_else(|| {
                item.get("objectID")
                    .and_then(|v| v.as_str())
                    .map(|id| format!("https://news.ycombinator.com/item?id={id}"))
            });
        let Some(url) = url else {
            continue;
        };
        if !seen.insert(canonicalize_url(&url)) {
            continue;
        }
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(collapse_whitespace)
            .unwrap_or_default();
        let points = item.get("points").and_then(|v| v.as_u64()).unwrap_or(0);
        let comments = item
            .get("num_comments")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let story_text = item
            .get("story_text")
            .and_then(|v| v.as_str())
            .map(|s| truncate_snippet(&strip_simple_xml_tags(s), 200))
            .filter(|s| !s.is_empty());
        let snippet = match story_text {
            Some(body) => format!("HN ({points} pts, {comments} comments): {body}"),
            None => format!("Hacker News discussion ({points} points, {comments} comments)"),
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
