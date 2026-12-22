//! Pure-Rust Tier 1.5 embedded SSR hydration payload extraction.
//!
//! Many modern SPA / SSR frameworks (Next.js, Nuxt, Redux/Apollo initial state,
//! and rich Schema.org JSON-LD pages) ship a thin HTML shell whose visible body
//! is empty or minimal while embedding the full structured page content inside
//! `<script>` tags. Extracting substantive prose directly from these payloads
//! avoids unnecessary headless-browser launches on static-data shells.

use crate::content::{effective_text_score, useful_text_threshold};
use crate::util::{contains_ascii_ci, escape_html, find_ascii_ci, starts_with_ascii_ci};
use base64::Engine as _;
use regex::bytes::Regex as BytesRegex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::OnceLock;

mod blocks;
mod frameworks;
mod head_meta;
mod json_ld;
mod nuxt;
mod rsc;
mod scripts;
mod text_rules;

use blocks::*;
use frameworks::*;
pub use head_meta::*;
pub use json_ld::*;
use nuxt::*;
use rsc::*;
use scripts::*;
use text_rules::*;

#[cfg(test)]
mod tests;

/// Maximum size of a single `<script>` payload inspected for SSR hydration (4 MiB).
pub const MAX_SSR_SCRIPT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum JSON recursion depth when walking an SSR payload (DoS / stack guard).
pub const MAX_SSR_JSON_DEPTH: usize = 32;
/// Maximum number of distinct content blocks extracted from one payload.
pub const MAX_SSR_TEXT_BLOCKS: usize = 256;
/// Maximum raw JSON bytes retained in `FetchResponse::captured_json`.
pub const MAX_SSR_CAPTURED_JSON_BYTES: usize = 512 * 1024;
/// Weighted length a list entry's title needs to be kept as a heading.
const MIN_ENTRY_TITLE_SCORE: usize = 12;
/// Entry titles without text kept per page, so that a long list cannot use up
/// [`MAX_SSR_TEXT_BLOCKS`] before the article.
const MAX_BARE_TITLES: usize = MAX_SSR_TEXT_BLOCKS / 2;
/// Maximum number of `self.__next_f.push([1, "..."])` calls accumulated per page.
pub const MAX_RSC_PUSH_CALLS: usize = 512;
/// Maximum total unescaped bytes accumulated across RSC flight payloads (2 MiB).
pub const MAX_RSC_FLIGHT_BYTES: usize = 2 * 1024 * 1024;
/// Maximum number of flight stream records processed per page.
pub const MAX_RSC_LINES: usize = 2048;
/// Maximum number of entries in a Nuxt 3 `__NUXT_DATA__` flat devalue array (DoS guard).
pub const MAX_NUXT_TABLE_LEN: usize = 65_536;
/// Maximum dereference steps walked in a Nuxt 3 `__NUXT_DATA__` graph (cycle/DAG guard).
pub const MAX_NUXT_STEPS: usize = 16_384;
/// Maximum `<head>` byte window scanned for academic primary-source metadata (128 KiB).
pub const MAX_PRIMARY_META_HEAD_BYTES: usize = 128 * 1024;

/// Embedded SSR hydration payload format detected on the HTTP tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SsrPayloadKind {
    NextData,
    NextFlight,
    NuxtData,
    RemixContext,
    SvelteKitData,
    VitePressData,
    InitialState,
    JsonLd,
}

impl SsrPayloadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NextData => "next_data",
            Self::NextFlight => "next_flight",
            Self::NuxtData => "nuxt_data",
            Self::RemixContext => "remix_context",
            Self::SvelteKitData => "sveltekit_data",
            Self::VitePressData => "vitepress_data",
            Self::InitialState => "initial_state",
            Self::JsonLd => "json_ld",
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::NextData => 5,
            Self::NextFlight => 5,
            Self::RemixContext => 4,
            Self::SvelteKitData => 4,
            Self::VitePressData => 4,
            Self::NuxtData => 3,
            Self::InitialState => 2,
            Self::JsonLd => 1,
        }
    }
}

/// Structured editorial / scholarly article metadata and primary body extracted
/// directly from `<script type="application/ld+json">` (`Article`, `NewsArticle`,
/// `ScholarlyArticle`, `BlogPosting`, `TechArticle`) without building a DOM.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonLdArticle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_published: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_modified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citation_links: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub article_body: Option<String>,
}

/// Alternate machine-readable link discovered in the HTML `<head>`
/// (e.g. `text/markdown`, `application/rss+xml`, `application/atom+xml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlternateLink {
    pub href: String,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Structured academic and researcher primary-source metadata extracted from
/// HTML `<head>` `<meta>` citation / Dublin Core tags and `<link>` canonical /
/// alternate elements in a single zero-DOM head-window pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimarySourceMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arxiv_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dc_title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dc_identifiers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternate_links: Vec<AlternateLink>,
}

impl PrimarySourceMeta {
    /// Returns `true` when no primary-source metadata fields were discovered.
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.authors.is_empty()
            && self.doi.is_none()
            && self.arxiv_id.is_none()
            && self.publication_date.is_none()
            && self.pdf_url.is_none()
            && self.journal_title.is_none()
            && self.dc_title.is_none()
            && self.dc_identifiers.is_empty()
            && self.canonical_url.is_none()
            && self.markdown_url.is_none()
            && self.alternate_links.is_empty()
    }

    /// Best available title (`citation_title` preferred over `DC.title`).
    pub fn effective_title(&self) -> Option<&str> {
        self.title.as_deref().or(self.dc_title.as_deref())
    }

    /// Returns `true` when structured academic / scholarly citation metadata
    /// (DOI, arXiv ID, PDF link, journal, or citation title + authors) is present.
    pub fn has_academic_citation(&self) -> bool {
        self.doi.is_some()
            || self.arxiv_id.is_some()
            || self.pdf_url.is_some()
            || self.journal_title.is_some()
            || (self.title.is_some() && !self.authors.is_empty())
            || (self.dc_title.is_some() && !self.dc_identifiers.is_empty())
    }
}

/// Synthesized HTML document and structured payload extracted from an embedded
/// SSR hydration block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsrHydrationResult {
    pub kind: SsrPayloadKind,
    pub title: Option<String>,
    pub html: String,
    pub raw_json: String,
    pub text_score: usize,
    pub blocks: usize,
}

impl SsrHydrationResult {
    /// Every paragraph is one of `summaries` (sorted, without duplicates).
    fn only_repeats(&self, summaries: &[String]) -> bool {
        let repeated = summaries
            .iter()
            .filter(|text| self.html.contains(&format!("<p>{}</p>", escape_html(text))))
            .count();
        repeated > 0 && repeated >= self.html.matches("<p>").count()
    }
}

/// Fast zero-allocation single-pass SIMD pre-filter checking whether `bytes`
/// contains any known SSR hydration marker (`__NEXT_DATA__`, `__next_f`,
/// `__NUXT*`, `__remixContext`, `__sveltekit_`, `data-sveltekit-fetched`,
/// `__VP_*` / `__VITEPRESS*` / `__VUEPRESS*`, `__DOCUSAURUS*`,
/// `__INITIAL_STATE__`, `__PRELOADED_STATE__`, `__APOLLO_STATE__`,
/// `<astro-island`, `ld+json`).
///
/// Backed by a compiled ASCII-only (`(?i-u)`) multi-literal `regex::bytes::Regex`
/// (Teddy/memmem SIMD) so non-matching HTML skips in tens of microseconds with
/// zero per-call allocations.
#[inline]
pub fn has_ssr_markers(bytes: &[u8]) -> bool {
    static SSR_MARKER_RE: OnceLock<BytesRegex> = OnceLock::new();
    SSR_MARKER_RE
        .get_or_init(|| {
            BytesRegex::new(
                r"(?i-u)__next_data__|__next_f|__nuxt|__remixcontext|__sveltekit_|__vp_|__vitepress|__vuepress|__docusaurus|__initial_state__|__preloaded_state__|__apollo_state__|ld\+json|<astro-island|data-sveltekit-fetched",
            )
            .expect("valid static SSR marker regex")
        })
        .is_match(bytes)
}

/// Fast zero-allocation SIMD pre-filter specifically for Schema.org
/// `<script type="application/ld+json">` blocks (`ld+json`).
#[inline]
pub fn has_json_ld_markers(bytes: &[u8]) -> bool {
    static JSON_LD_RE: OnceLock<BytesRegex> = OnceLock::new();
    JSON_LD_RE
        .get_or_init(|| BytesRegex::new(r"(?i-u)ld\+json").expect("valid static JSON-LD regex"))
        .is_match(bytes)
}

/// Fast zero-allocation rare-byte pre-filter specifically for Next.js App Router
/// React Server Components streaming flight payloads (`__next_f`).
#[inline]
pub fn has_rsc_flight_markers(bytes: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(rel) = bytes[pos..].iter().position(|&b| b == b'_') else {
            return false;
        };
        let i = pos + rel;
        if bytes.get(i + 1) == Some(&b'_') && starts_with_ascii_ci(&bytes[i..], b"__next_f") {
            return true;
        }
        pos = i + 1;
    }
    false
}

/// Extract substantive page content from Next.js App Router React Server
/// Components streaming flight payloads (`self.__next_f.push([1,"..."])`).
///
/// Uses a zero-allocation rare-byte pre-filter (`__next_f`) and strict DoS
/// bounds (`MAX_RSC_PUSH_CALLS`, `MAX_RSC_FLIGHT_BYTES`, `MAX_RSC_LINES`,
/// `MAX_SSR_JSON_DEPTH`, `MAX_SSR_TEXT_BLOCKS`).
pub fn extract_rsc_flight(html: &str, page_url: &str) -> Option<SsrHydrationResult> {
    if !has_rsc_flight_markers(html.as_bytes()) {
        return None;
    }
    let mut stream = String::new();
    let mut push_count = 0usize;
    for script in iter_script_elements(html) {
        if script.body.is_empty()
            || script.body.len() > MAX_SSR_SCRIPT_BYTES
            || script.has_src
            || !is_js_script_type(script.script_type.unwrap_or("").trim())
        {
            continue;
        }
        if has_rsc_flight_markers(script.body.as_bytes()) {
            collect_rsc_flight_chunks(script.body, &mut stream, &mut push_count);
            if push_count >= MAX_RSC_PUSH_CALLS || stream.len() >= MAX_RSC_FLIGHT_BYTES {
                break;
            }
        }
    }
    if stream.is_empty() {
        return None;
    }
    build_rsc_hydration_result(&stream, page_url)
}

/// Extract substantive page content from embedded SSR hydration payloads
/// (`__NEXT_DATA__`, Next.js App Router `self.__next_f.push([1,"..."])`,
/// `__NUXT__` / `__NUXT_DATA__`, Remix `window.__remixContext`, SvelteKit
/// `__sveltekit_*` / `data-sveltekit-fetched`, VitePress / VuePress
/// (`__VP_PAGE_DATA__`, `__VP_SITE_DATA__`, `__VUEPRESS*`),
/// `window.__INITIAL_STATE__`, `window.__PRELOADED_STATE__`,
/// `window.__APOLLO_STATE__`, and `application/ld+json`).
///
/// Returns `None` when no SSR marker is present, JSON parsing fails, or the
/// extracted prose does not meet the calibrated usefulness threshold (ensuring
/// tiny metadata-only scripts still fall back to the browser tier).
pub fn extract_ssr_hydration(html: &str, page_url: &str) -> Option<SsrHydrationResult> {
    let bytes = html.as_bytes();
    if !has_ssr_markers(bytes) {
        return None;
    }

    let head_summary = head_summary_texts(html);
    let mut best: Option<SsrHydrationResult> = None;
    let mut json_ld_values: Vec<(Value, &str)> = Vec::new();
    let mut sveltekit_fetched_values: Vec<(Value, String)> = Vec::new();
    let mut rsc_stream = String::new();
    let mut rsc_push_count = 0usize;

    for script in iter_script_elements(html) {
        if script.body.is_empty() || script.body.len() > MAX_SSR_SCRIPT_BYTES {
            continue;
        }
        let id = script.id.unwrap_or("").trim();
        let ty = script.script_type.unwrap_or("").trim();

        // 1. Next.js `<script id="__NEXT_DATA__" type="application/json">`
        if id.eq_ignore_ascii_case("__NEXT_DATA__") {
            let trimmed = script.body.trim();
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                if let Some(candidate) =
                    build_hydration_result(SsrPayloadKind::NextData, &value, trimmed, page_url)
                {
                    maybe_replace_best(&mut best, candidate);
                }
            }
            continue;
        }

        // 2. Nuxt 3 `<script id="__NUXT_DATA__" type="application/json">`
        if id.eq_ignore_ascii_case("__NUXT_DATA__") {
            let trimmed = script.body.trim();
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                if let Some(candidate) =
                    build_hydration_result(SsrPayloadKind::NuxtData, &value, trimmed, page_url)
                {
                    maybe_replace_best(&mut best, candidate);
                }
            }
            continue;
        }

        // 2b. Docusaurus `<script id="__DOCUSAURUS_DATA__" type="application/json">`
        if id.eq_ignore_ascii_case("__DOCUSAURUS_DATA__") {
            let trimmed = script.body.trim();
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                if let Some(candidate) =
                    build_hydration_result(SsrPayloadKind::InitialState, &value, trimmed, page_url)
                {
                    maybe_replace_best(&mut best, candidate);
                }
            }
            continue;
        }

        // 2c. VitePress / VuePress JSON `<script id="__VP_PAGE_DATA__" ...>` etc.
        if is_vitepress_or_vuepress_script_id(id) {
            let trimmed = script.body.trim();
            if let Ok(value) = parse_json_lenient_js(trimmed) {
                if let Some(candidate) =
                    build_hydration_result(SsrPayloadKind::VitePressData, &value, trimmed, page_url)
                {
                    maybe_replace_best(&mut best, candidate);
                }
            }
            continue;
        }

        // 2d. SvelteKit `<script type="application/json" data-sveltekit-fetched data-url="...">`
        if script.is_sveltekit_fetched && sveltekit_fetched_values.len() < 32 {
            let trimmed = script.body.trim();
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                let unwrapped = unwrap_sveltekit_fetched_envelope(value);
                sveltekit_fetched_values.push((unwrapped, trimmed.to_owned()));
            }
            continue;
        }

        // 3. Schema.org `<script type="application/ld+json">`
        if contains_ascii_ci(ty.as_bytes(), b"ld+json") {
            let trimmed = script.body.trim();
            if let Ok(value) = parse_json_ld_block(trimmed) {
                json_ld_values.push((value, trimmed));
            }
            continue;
        }

        // 4. Inline JS state assignments (`self.__next_f.push`, `window.__remixContext`,
        //    `__sveltekit_*`, `window.__VP_*`, `window.__VUEPRESS*`, `window.__NUXT__`,
        //    `window.__INITIAL_STATE__`, `window.__PRELOADED_STATE__`,
        //    `window.__APOLLO_STATE__`)
        if !script.has_src && is_js_script_type(ty) {
            if rsc_push_count < MAX_RSC_PUSH_CALLS
                && rsc_stream.len() < MAX_RSC_FLIGHT_BYTES
                && has_rsc_flight_markers(script.body.as_bytes())
            {
                collect_rsc_flight_chunks(script.body, &mut rsc_stream, &mut rsc_push_count);
            }
            if let Some((kind, raw_json, value)) = extract_inline_state_json(script.body) {
                if kind == SsrPayloadKind::SvelteKitData && sveltekit_fetched_values.len() < 32 {
                    sveltekit_fetched_values.push((value.clone(), raw_json.clone()));
                }
                if let Some(candidate) = build_hydration_result(kind, &value, &raw_json, page_url) {
                    maybe_replace_best(&mut best, candidate);
                }
            }
        }
    }

    // Evaluate accumulated SvelteKit `data-sveltekit-fetched` script payloads.
    if !sveltekit_fetched_values.is_empty() {
        let combined_value = if sveltekit_fetched_values.len() == 1 {
            sveltekit_fetched_values[0].0.clone()
        } else {
            Value::Array(
                sveltekit_fetched_values
                    .iter()
                    .map(|(v, _)| v.clone())
                    .collect(),
            )
        };
        let raw_json = if sveltekit_fetched_values.len() == 1 {
            sveltekit_fetched_values[0].1.clone()
        } else {
            serde_json::to_string(&combined_value).unwrap_or_default()
        };
        if let Some(candidate) = build_hydration_result(
            SsrPayloadKind::SvelteKitData,
            &combined_value,
            &raw_json,
            page_url,
        ) {
            maybe_replace_best(&mut best, candidate);
        }
    }

    // Evaluate accumulated Next.js App Router RSC flight stream.
    if !rsc_stream.is_empty() {
        if let Some(candidate) = build_rsc_hydration_result(&rsc_stream, page_url) {
            maybe_replace_best(&mut best, candidate);
        }
    }

    // Evaluate Astro `<astro-island props="...">` hydration payloads when no
    // higher-priority framework payload already won.
    if best
        .as_ref()
        .is_none_or(|b| b.kind.priority() <= SsrPayloadKind::InitialState.priority())
        && contains_ascii_ci(bytes, b"<astro-island")
    {
        if let Some(candidate) = extract_astro_island_hydration(html, page_url) {
            maybe_replace_best(&mut best, candidate);
        }
    }

    // Evaluate combined JSON-LD blocks when no richer framework payload already won.
    if !json_ld_values.is_empty()
        && best
            .as_ref()
            .is_none_or(|b| b.kind.priority() <= SsrPayloadKind::JsonLd.priority())
    {
        let value_refs: Vec<&Value> = json_ld_values.iter().map(|(v, _)| v).collect();
        let raw_json = if json_ld_values.len() == 1 {
            json_ld_values[0].1.to_owned()
        } else {
            serde_json::to_string(&value_refs).unwrap_or_default()
        };
        if let Some(article) = extract_json_ld_article_from_values(&value_refs, page_url) {
            if let Some(candidate) = build_json_ld_hydration_result(&article, &raw_json, page_url) {
                maybe_replace_best(&mut best, candidate);
            }
        }
        if best.is_none() {
            let combined_value = if json_ld_values.len() == 1 {
                json_ld_values[0].0.clone()
            } else {
                Value::Array(json_ld_values.iter().map(|(v, _)| v.clone()).collect())
            };
            if let Some(candidate) =
                build_hydration_result(SsrPayloadKind::JsonLd, &combined_value, &raw_json, page_url)
            {
                maybe_replace_best(&mut best, candidate);
            }
        }
    }

    // A payload that only repeats the `<head>` description says what the site
    // is, not what the page shows (nhk.or.jp: a `WebSite` node over an empty
    // `<div id="app">`). The page still has to be rendered.
    best.filter(|result| !result.only_repeats(&head_summary))
}

/// `<meta>` descriptions of the page, normalized like extracted blocks.
fn head_summary_texts(html: &str) -> Vec<String> {
    let mut texts = Vec::new();
    let mut rest = html;
    while let Some(start) = find_ascii_ci(rest.as_bytes(), b"<meta") {
        rest = &rest[start + 5..];
        let Some(end) = find_tag_close(rest.as_bytes()) else {
            break;
        };
        let (name, content) = parse_meta_attrs(&rest[..end]);
        let is_description = name.is_some_and(|name| {
            let name = name.rsplit(':').next().unwrap_or(name);
            name.trim().eq_ignore_ascii_case("description")
        });
        if let (true, Some(content)) = (is_description, content) {
            texts.push(normalize_prose(&decode_html_entities_basic(content)));
        }
        rest = &rest[end..];
    }
    texts.sort();
    texts.dedup();
    texts
}

fn maybe_replace_best(best: &mut Option<SsrHydrationResult>, candidate: SsrHydrationResult) {
    let replace = match best {
        None => true,
        Some(existing) => {
            candidate.kind.priority() > existing.kind.priority()
                || (candidate.kind.priority() == existing.kind.priority()
                    && candidate.text_score > existing.text_score)
        }
    };
    if replace {
        *best = Some(candidate);
    }
}
