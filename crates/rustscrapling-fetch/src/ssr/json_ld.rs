//! JSON-LD articles.

use super::*;

/// Parse a `<script type="application/ld+json">` body, tolerating leading/trailing
/// CDATA or JS comment wrappers (`/* ... */`, `// ...`) and raw newlines inside
/// JSON string literals occasionally emitted by CMS templates.
pub(super) fn parse_json_ld_block(trimmed: &str) -> Result<Value, serde_json::Error> {
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    let cleaned = trimmed
        .trim_start_matches("/*<![CDATA[*/")
        .trim_start_matches("//<![CDATA[")
        .trim_start_matches("<![CDATA[")
        .trim_end_matches("/*]]>*/")
        .trim_end_matches("//]]>")
        .trim_end_matches("]]>")
        .trim();
    if let Ok(v) = serde_json::from_str::<Value>(cleaned) {
        return Ok(v);
    }
    // Escape unescaped literal control chars (`\n`, `\r`, `\t`) inside strings.
    let mut escaped = String::with_capacity(cleaned.len() + 32);
    let mut in_string = false;
    let mut prev_bs = false;
    for ch in cleaned.chars() {
        if in_string {
            if prev_bs {
                escaped.push(ch);
                prev_bs = false;
            } else if ch == '\\' {
                escaped.push(ch);
                prev_bs = true;
            } else if ch == '"' {
                escaped.push(ch);
                in_string = false;
            } else if ch == '\n' {
                escaped.push_str("\\n");
            } else if ch == '\r' {
                escaped.push_str("\\r");
            } else if ch == '\t' {
                escaped.push_str("\\t");
            } else if (ch as u32) < 0x20 {
                escaped.push(' ');
            } else {
                escaped.push(ch);
            }
        } else {
            if ch == '"' {
                in_string = true;
            }
            escaped.push(ch);
        }
    }
    serde_json::from_str::<Value>(&escaped)
}

/// Fast zero-DOM extractor for Schema.org JSON-LD editorial & scholarly articles
/// (`Article`, `NewsArticle`, `ScholarlyArticle`, `BlogPosting`, `TechArticle`).
///
/// Extracts structured `title`, `authors`, `date_published`, `date_modified`,
/// `doi`, `citation_links`, `description`, and `article_body` in a single pass
/// over `<script type="application/ld+json">` tags, returning `None` immediately
/// via rare-byte `+` pre-filtering when no `ld+json` marker is present.
pub fn extract_json_ld_article(html: &str, page_url: &str) -> Option<JsonLdArticle> {
    if !has_json_ld_markers(html.as_bytes()) {
        return None;
    }
    let mut parsed: Vec<Value> = Vec::new();
    for script in iter_script_elements(html) {
        if script.body.is_empty() || script.body.len() > MAX_SSR_SCRIPT_BYTES {
            continue;
        }
        let ty = script.script_type.unwrap_or("").trim();
        if !contains_ascii_ci(ty.as_bytes(), b"ld+json") {
            continue;
        }
        if let Ok(value) = parse_json_ld_block(script.body.trim()) {
            parsed.push(value);
        }
    }
    if parsed.is_empty() {
        return None;
    }
    let refs: Vec<&Value> = parsed.iter().collect();
    extract_json_ld_article_from_values(&refs, page_url)
}

pub(super) fn extract_json_ld_article_from_values(
    values: &[&Value],
    page_url: &str,
) -> Option<JsonLdArticle> {
    let mut best: Option<(usize, JsonLdArticle)> = None;
    let mut base_url_cache: Option<Option<url::Url>> = None;
    for value in values {
        collect_json_ld_article_candidates(value, 0, page_url, &mut base_url_cache, &mut best);
    }
    best.map(|(_, article)| article)
}

fn normalize_schema_type(raw: &str) -> &str {
    let s = raw.trim();
    for prefix in [
        "https://schema.org/",
        "http://schema.org/",
        "https://www.schema.org/",
        "http://www.schema.org/",
        "schema:",
    ] {
        if starts_with_ascii_ci(s.as_bytes(), prefix.as_bytes()) {
            return &s[prefix.len()..];
        }
    }
    s
}

fn match_json_ld_article_type(value: &Value) -> Option<&'static str> {
    let check_one = |s: &str| -> Option<&'static str> {
        match normalize_schema_type(s).to_ascii_lowercase().as_str() {
            "scholarlyarticle" | "medicalscholarlyarticle" => Some("ScholarlyArticle"),
            "newsarticle" | "analysisnewsarticle" | "opinionnewsarticle" | "reviewnewsarticle" => {
                Some("NewsArticle")
            }
            "techarticle" => Some("TechArticle"),
            "blogposting" | "liveblogposting" => Some("BlogPosting"),
            "article" | "report" => Some("Article"),
            _ => None,
        }
    };
    match value {
        Value::String(s) => check_one(s),
        Value::Array(items) => items.iter().filter_map(Value::as_str).find_map(check_one),
        _ => None,
    }
}

fn collect_json_ld_article_candidates(
    value: &Value,
    depth: usize,
    page_url: &str,
    base_url_cache: &mut Option<Option<url::Url>>,
    best: &mut Option<(usize, JsonLdArticle)>,
) {
    if depth > 8 {
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items.iter().take(128) {
                collect_json_ld_article_candidates(item, depth + 1, page_url, base_url_cache, best);
            }
        }
        Value::Object(map) => {
            if let Some(schema_type) = map.get("@type").and_then(match_json_ld_article_type) {
                let candidate =
                    parse_json_ld_article_node(map, schema_type, page_url, base_url_cache);
                let body_score = candidate
                    .article_body
                    .as_deref()
                    .map(effective_text_score)
                    .unwrap_or(0);
                let desc_score = candidate
                    .description
                    .as_deref()
                    .map(effective_text_score)
                    .unwrap_or(0);
                let score = body_score.saturating_mul(2).saturating_add(desc_score)
                    + usize::from(candidate.title.is_some()) * 10
                    + usize::from(candidate.doi.is_some()) * 20;
                if score > 0
                    && best
                        .as_ref()
                        .is_none_or(|(best_score, _)| score > *best_score)
                {
                    *best = Some((score, candidate));
                }
            }
            if let Some(graph) = map.get("@graph") {
                collect_json_ld_article_candidates(
                    graph,
                    depth + 1,
                    page_url,
                    base_url_cache,
                    best,
                );
            }
            if let Some(main_entity) = map.get("mainEntity") {
                collect_json_ld_article_candidates(
                    main_entity,
                    depth + 1,
                    page_url,
                    base_url_cache,
                    best,
                );
            }
        }
        _ => {}
    }
}

fn parse_json_ld_article_node(
    map: &serde_json::Map<String, Value>,
    schema_type: &str,
    page_url: &str,
    base_url_cache: &mut Option<Option<url::Url>>,
) -> JsonLdArticle {
    let title = ["headline", "name", "alternativeHeadline"]
        .into_iter()
        .find_map(|k| map.get(k).and_then(Value::as_str))
        .map(|s| normalize_prose(&decode_html_entities_basic(s)))
        .filter(|s| !s.is_empty());

    let mut authors = Vec::new();
    for key in ["author", "creator"] {
        if let Some(v) = map.get(key) {
            extract_json_ld_authors(v, &mut authors);
        }
    }

    let date_published = map
        .get("datePublished")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let date_modified = map
        .get("dateModified")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut doi: Option<String> = None;
    let mut citation_links: Vec<String> = Vec::new();
    for key in ["identifier", "sameAs", "@id", "url"] {
        if let Some(v) = map.get(key) {
            extract_json_ld_doi(v, &mut doi);
        }
    }
    if let Some(ref d) = doi {
        let doi_url = format!("https://doi.org/{d}");
        if !citation_links.contains(&doi_url) {
            citation_links.push(doi_url);
        }
    }
    for key in ["citation", "sameAs", "isBasedOn", "mainEntityOfPage"] {
        if let Some(v) = map.get(key) {
            extract_json_ld_links(v, page_url, base_url_cache, &mut citation_links);
        }
    }

    let description = ["abstract", "description"]
        .into_iter()
        .find_map(|k| map.get(k).and_then(Value::as_str))
        .map(|s| normalize_prose(&decode_html_entities_basic(s)))
        .filter(|s| !s.is_empty());

    let article_body = ["articleBody", "text"]
        .into_iter()
        .find_map(|k| map.get(k).and_then(Value::as_str))
        .map(|s| decode_html_entities_basic(s.trim()))
        .filter(|s| !s.is_empty());

    JsonLdArticle {
        schema_type: Some(schema_type.to_owned()),
        title,
        authors,
        date_published,
        date_modified,
        doi,
        citation_links,
        description,
        article_body,
    }
}

fn extract_json_ld_authors(value: &Value, out: &mut Vec<String>) {
    if out.len() >= 64 {
        return;
    }
    match value {
        Value::String(s) => {
            let cleaned = normalize_prose(&decode_html_entities_basic(s));
            if !cleaned.is_empty() && !out.contains(&cleaned) {
                out.push(cleaned);
            }
        }
        Value::Array(items) => {
            for item in items {
                extract_json_ld_authors(item, out);
                if out.len() >= 64 {
                    break;
                }
            }
        }
        Value::Object(map) => {
            if let Some(name) = map.get("name").and_then(Value::as_str) {
                let cleaned = normalize_prose(&decode_html_entities_basic(name));
                if !cleaned.is_empty() && !out.contains(&cleaned) {
                    out.push(cleaned);
                }
            } else {
                let given = map
                    .get("givenName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let family = map
                    .get("familyName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !given.is_empty() || !family.is_empty() {
                    let full = format!("{given} {family}").trim().to_owned();
                    let cleaned = normalize_prose(&decode_html_entities_basic(&full));
                    if !cleaned.is_empty() && !out.contains(&cleaned) {
                        out.push(cleaned);
                    }
                }
            }
        }
        _ => {}
    }
}

fn looks_like_doi_value(raw: &str) -> bool {
    let s = raw.trim();
    starts_with_ascii_ci(s.as_bytes(), b"10.")
        || starts_with_ascii_ci(s.as_bytes(), b"doi:")
        || starts_with_ascii_ci(s.as_bytes(), b"https://doi.org/")
        || starts_with_ascii_ci(s.as_bytes(), b"http://doi.org/")
        || starts_with_ascii_ci(s.as_bytes(), b"https://dx.doi.org/")
        || starts_with_ascii_ci(s.as_bytes(), b"http://dx.doi.org/")
}

fn extract_json_ld_doi(value: &Value, doi: &mut Option<String>) {
    if doi.is_some() {
        return;
    }
    match value {
        Value::String(s) => {
            if looks_like_doi_value(s) {
                let normalized = normalize_doi(s);
                if !normalized.is_empty() {
                    *doi = Some(normalized);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                extract_json_ld_doi(item, doi);
                if doi.is_some() {
                    break;
                }
            }
        }
        Value::Object(map) => {
            let is_doi_prop = map
                .get("propertyID")
                .and_then(Value::as_str)
                .is_some_and(|p| p.eq_ignore_ascii_case("doi"));
            if let Some(val) = map.get("value").and_then(Value::as_str) {
                if is_doi_prop || looks_like_doi_value(val) {
                    let normalized = normalize_doi(val);
                    if !normalized.is_empty() {
                        *doi = Some(normalized);
                        return;
                    }
                }
            }
            for k in ["@id", "url", "sameAs"] {
                if let Some(v) = map.get(k) {
                    extract_json_ld_doi(v, doi);
                    if doi.is_some() {
                        return;
                    }
                }
            }
        }
        _ => {}
    }
}

fn extract_json_ld_links(
    value: &Value,
    page_url: &str,
    base_url_cache: &mut Option<Option<url::Url>>,
    out: &mut Vec<String>,
) {
    if out.len() >= 32 {
        return;
    }
    let mut push_link = |raw: &str| {
        if out.len() >= 32 {
            return;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let resolved = if looks_like_doi_value(trimmed)
            && !starts_with_ascii_ci(trimmed.as_bytes(), b"http")
        {
            format!("https://doi.org/{}", normalize_doi(trimmed))
        } else if starts_with_ascii_ci(trimmed.as_bytes(), b"http://")
            || starts_with_ascii_ci(trimmed.as_bytes(), b"https://")
        {
            trimmed.to_owned()
        } else if trimmed.starts_with('/') && !page_url.is_empty() {
            resolve_head_url(trimmed, page_url, base_url_cache)
        } else {
            return;
        };
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    };

    match value {
        Value::String(s) => push_link(s),
        Value::Array(items) => {
            for item in items {
                extract_json_ld_links(item, page_url, base_url_cache, out);
                if out.len() >= 32 {
                    break;
                }
            }
        }
        Value::Object(map) => {
            for k in ["url", "@id", "sameAs", "identifier"] {
                if let Some(v) = map.get(k) {
                    extract_json_ld_links(v, page_url, base_url_cache, out);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn build_json_ld_hydration_result(
    article: &JsonLdArticle,
    raw_json: &str,
    page_url: &str,
) -> Option<SsrHydrationResult> {
    let mut acc = ExtractedBlocks::new();
    if let Some(ref title) = article.title {
        acc.consider_title(title);
    }
    if let Some(ref desc) = article.description {
        let redundant = article
            .article_body
            .as_deref()
            .is_some_and(|b| b.contains(desc.as_str()));
        if !redundant {
            acc.push_block(desc, true);
        }
    }
    if let Some(ref body) = article.article_body {
        let mut pushed_any = false;
        for para in body.split("\n\n") {
            let trimmed = para.trim();
            if !trimmed.is_empty() {
                let before = acc.blocks.len();
                acc.push_block(trimmed, true);
                if acc.blocks.len() > before {
                    pushed_any = true;
                }
            }
        }
        if !pushed_any {
            acc.push_block(body, true);
        }
    }

    if acc.blocks.is_empty() {
        return None;
    }

    let mut combined_text = String::new();
    if let Some(title) = &acc.title {
        combined_text.push_str(title);
        combined_text.push('\n');
    }
    for block in &acc.blocks {
        combined_text.push_str(&block.text);
        combined_text.push('\n');
    }

    let text_score = effective_text_score(&combined_text);
    let threshold = useful_text_threshold(&combined_text);
    if text_score < threshold {
        return None;
    }

    let mut html = String::with_capacity(combined_text.len() + 768);
    html.push_str("<!doctype html><html><head><meta charset=\"utf-8\">");
    if let Some(title) = &acc.title {
        let _ = write!(html, "<title>{}</title>", escape_html(title));
    }
    for author in &article.authors {
        let _ = write!(
            html,
            "<meta name=\"author\" content=\"{}\">",
            escape_html(author)
        );
    }
    if let Some(ref date) = article.date_published {
        let _ = write!(
            html,
            "<meta property=\"article:published_time\" content=\"{}\">",
            escape_html(date)
        );
    }
    if let Some(ref doi) = article.doi {
        let _ = write!(
            html,
            "<meta name=\"citation_doi\" content=\"{}\">",
            escape_html(doi)
        );
    }
    if !page_url.is_empty() {
        let _ = write!(
            html,
            "<link rel=\"canonical\" href=\"{}\">",
            escape_html(page_url)
        );
    }
    let schema_attr = article.schema_type.as_deref().unwrap_or("Article");
    let _ = write!(
        html,
        "</head><body><main><article data-ssr-source=\"json_ld\" data-schema-type=\"{}\">",
        escape_html(schema_attr)
    );
    if let Some(title) = &acc.title {
        let _ = write!(html, "<h1>{}</h1>", escape_html(title));
    }
    if !article.authors.is_empty() || article.date_published.is_some() || article.doi.is_some() {
        html.push_str("<header class=\"ssr-meta\">");
        if !article.authors.is_empty() {
            let joined = article.authors.join(", ");
            let _ = write!(
                html,
                "<span class=\"author\">{}</span>",
                escape_html(&joined)
            );
        }
        if let Some(ref date) = article.date_published {
            let _ = write!(
                html,
                " <time datetime=\"{}\">{}</time>",
                escape_html(date),
                escape_html(date)
            );
        }
        if let Some(ref doi) = article.doi {
            let _ = write!(
                html,
                " <a class=\"doi\" href=\"https://doi.org/{}\">DOI: {}</a>",
                escape_html(doi),
                escape_html(doi)
            );
        }
        html.push_str("</header>");
    }
    for block in &acc.blocks {
        match block.kind {
            BlockKind::Heading(level) => {
                let _ = write!(html, "<h{level}>{}</h{level}>", escape_html(&block.text));
            }
            BlockKind::BareTitle => {
                let _ = write!(html, "<h3>{}</h3>", escape_html(&block.text));
            }
            BlockKind::Paragraph => {
                let _ = write!(html, "<p>{}</p>", escape_html(&block.text));
            }
        }
    }
    if !article.citation_links.is_empty() {
        html.push_str("<section data-ssr-citations=\"true\"><ul>");
        for link in &article.citation_links {
            let escaped = escape_html(link);
            let _ = write!(html, "<li><a href=\"{escaped}\">{escaped}</a></li>");
        }
        html.push_str("</ul></section>");
    }
    html.push_str("</article></main></body></html>");

    let bounded_json = if raw_json.len() <= MAX_SSR_CAPTURED_JSON_BYTES {
        raw_json.to_owned()
    } else {
        let mut end = MAX_SSR_CAPTURED_JSON_BYTES;
        while end > 0 && !raw_json.is_char_boundary(end) {
            end -= 1;
        }
        raw_json[..end].to_owned()
    };

    Some(SsrHydrationResult {
        kind: SsrPayloadKind::JsonLd,
        title: acc.title,
        html,
        raw_json: bounded_json,
        text_score,
        blocks: acc.blocks.len(),
    })
}
