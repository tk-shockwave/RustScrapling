//! Search query decomposition and local re-ranking.

use super::*;

// ---------------------------------------------------------------------------
// Query Decomposition & Local Re-Ranking
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryPlan {
    pub raw: String,
    pub required_terms: Vec<String>,
    pub has_operators: bool,
    pub sub_queries: Vec<String>,
}

/// Tokenize a query into required terms (ignoring X search operators like
/// `lang:`, `since:`, `until:`, `from:`, `to:`, `filter:`, `-negated`) and
/// produce distinctive sub-queries for fallback decomposition.
pub fn build_query_plan(raw_query: &str) -> QueryPlan {
    let trimmed_raw = raw_query.trim();
    let bytes = trimmed_raw.as_bytes();
    let len = bytes.len();
    let mut terms: Vec<String> = Vec::new();
    let mut has_operators = false;
    let mut i = 0usize;

    while i < len {
        // Skip leading whitespace (ASCII fast-path + Unicode whitespace)
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let ch = trimmed_raw[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if ch == '"' {
            i += 1;
            let start = i;
            while i < len && bytes[i] != b'"' {
                i += 1;
            }
            let phrase = trimmed_raw[start..i].trim();
            if i < len && bytes[i] == b'"' {
                i += 1;
            }
            if !phrase.is_empty() {
                terms.push(phrase.to_owned());
            }
            continue;
        }
        let start = i;
        while i < len {
            let b = bytes[i];
            if b < 0x80 {
                if b.is_ascii_whitespace() {
                    break;
                }
                i += 1;
            } else {
                let c = trimmed_raw[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            }
        }
        let tok = &trimmed_raw[start..i];
        if tok.eq_ignore_ascii_case("or") || tok.eq_ignore_ascii_case("and") {
            has_operators = true;
            continue;
        }
        if tok.starts_with('-') && tok.len() > 1 {
            has_operators = true;
            continue;
        }
        if let Some((prefix, _)) = tok.split_once(':') {
            if prefix.eq_ignore_ascii_case("lang")
                || prefix.eq_ignore_ascii_case("since")
                || prefix.eq_ignore_ascii_case("until")
                || prefix.eq_ignore_ascii_case("from")
                || prefix.eq_ignore_ascii_case("to")
                || prefix.eq_ignore_ascii_case("filter")
                || prefix.eq_ignore_ascii_case("min_faves")
                || prefix.eq_ignore_ascii_case("min_retweets")
                || prefix.eq_ignore_ascii_case("site")
            {
                has_operators = true;
                continue;
            }
        }
        if !tok.is_empty() {
            terms.push(tok.to_owned());
        }
    }

    // Build distinctive sub-queries (longest/most specific terms first, up to 3)
    let mut indices: Vec<(usize, usize)> = terms
        .iter()
        .enumerate()
        .map(|(idx, t)| (t.chars().count(), idx))
        .collect();
    indices.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut sub_queries: Vec<String> = Vec::with_capacity(terms.len().min(3));
    for (_, idx) in indices {
        let term = &terms[idx];
        let dup = if term.is_ascii() {
            sub_queries.iter().any(|s| s.eq_ignore_ascii_case(term))
        } else {
            let key = term.to_lowercase();
            sub_queries.iter().any(|s| s.to_lowercase() == key)
        };
        if !dup {
            sub_queries.push(term.clone());
            if sub_queries.len() >= 3 {
                break;
            }
        }
    }

    QueryPlan {
        raw: trimmed_raw.to_owned(),
        required_terms: terms,
        has_operators,
        sub_queries,
    }
}

/// Score posts by term coverage and sort with all-terms-matched posts first,
/// then higher coverage, then native post over profile link, then recency.
pub fn rank_search_posts(posts: &mut [XPost], required_terms: &[String]) -> bool {
    let non_empty_terms: Vec<&str> = required_terms
        .iter()
        .map(String::as_str)
        .filter(|t| !t.is_empty())
        .collect();

    if non_empty_terms.is_empty() {
        for post in posts.iter_mut() {
            post.all_terms_matched = Some(true);
            post.term_coverage = Some(1.0);
            post.matched_terms.clear();
        }
    } else if non_empty_terms.iter().all(|t| t.is_ascii()) {
        // Zero-allocation ASCII fast path: scan post fields directly without building a haystack string.
        let total_terms = non_empty_terms.len();
        let inv_total = 1.0 / (total_terms as f64);
        for post in posts.iter_mut() {
            let handle = post.author_handle.as_deref().unwrap_or("");
            let name = post.author_name.as_deref().unwrap_or("");
            post.matched_terms.clear();
            for &term in &non_empty_terms {
                if contains_ascii_ci(&post.text, term)
                    || contains_ascii_ci(handle, term)
                    || contains_ascii_ci(name, term)
                    || contains_ascii_ci(&post.url, term)
                {
                    post.matched_terms.push(term.to_owned());
                }
            }
            let matched_len = post.matched_terms.len();
            let cov = (matched_len as f64) * inv_total;
            post.all_terms_matched = Some(matched_len == total_terms);
            post.term_coverage = Some((cov * 1000.0).round() / 1000.0);
        }
    } else {
        // Unicode path: pre-lowercase terms once and reuse a single scratch haystack buffer.
        let lowered_terms: Vec<String> = non_empty_terms.iter().map(|t| t.to_lowercase()).collect();
        let total_terms = lowered_terms.len();
        let inv_total = 1.0 / (total_terms as f64);
        let mut scratch = String::with_capacity(256);

        for post in posts.iter_mut() {
            scratch.clear();
            for c in post.text.chars() {
                for lc in c.to_lowercase() {
                    scratch.push(lc);
                }
            }
            scratch.push(' ');
            if let Some(h) = post.author_handle.as_deref() {
                for c in h.chars() {
                    for lc in c.to_lowercase() {
                        scratch.push(lc);
                    }
                }
            }
            scratch.push(' ');
            if let Some(n) = post.author_name.as_deref() {
                for c in n.chars() {
                    for lc in c.to_lowercase() {
                        scratch.push(lc);
                    }
                }
            }
            scratch.push(' ');
            for c in post.url.chars() {
                for lc in c.to_lowercase() {
                    scratch.push(lc);
                }
            }

            post.matched_terms.clear();
            for (&orig, low) in non_empty_terms.iter().zip(lowered_terms.iter()) {
                if scratch.contains(low.as_str()) {
                    post.matched_terms.push(orig.to_owned());
                }
            }
            let matched_len = post.matched_terms.len();
            let cov = (matched_len as f64) * inv_total;
            post.all_terms_matched = Some(matched_len == total_terms);
            post.term_coverage = Some((cov * 1000.0).round() / 1000.0);
        }
    }

    posts.sort_by(|a, b| {
        let a_all = a.all_terms_matched.unwrap_or(false);
        let b_all = b.all_terms_matched.unwrap_or(false);
        let a_cov = a.term_coverage.unwrap_or(0.0);
        let b_cov = b.term_coverage.unwrap_or(0.0);
        let a_is_post = a.kind.as_deref() != Some("profile");
        let b_is_post = b.kind.as_deref() != Some("profile");
        let a_ep = a.created_epoch.unwrap_or(0);
        let b_ep = b.created_epoch.unwrap_or(0);

        b_all
            .cmp(&a_all)
            .then_with(|| b_cov.total_cmp(&a_cov))
            .then_with(|| b_is_post.cmp(&a_is_post))
            .then_with(|| b_ep.cmp(&a_ep))
    });

    posts.iter().any(|p| p.all_terms_matched.unwrap_or(false))
}
