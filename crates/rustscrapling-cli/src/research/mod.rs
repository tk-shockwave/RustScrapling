//! `rustscrapling research` (§4.4): pluggable search provider (native RustXNG / SearXNG
//! HTTP JSON, external CLI plugin, or built-in keyless HTML search engines with sequential
//! fallback) -> concurrent bounded fetch -> URL canonicalization & SHA-256 content
//! deduplication -> optional WARC archive -> mechanically cited Markdown / JSONL output
//! from §4.1 provenance.

pub(crate) mod citations;
pub(crate) mod conflict;
mod fetch;
pub(crate) mod fusion;
pub(crate) mod query_expand;
pub(crate) mod runner;
mod url_select;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use clap::{Args, ValueEnum};

pub use runner::run;
pub(crate) use rustscrapling_sources::search::{
    build_search_endpoint_url, parse_provider_json, search_builtin_engines, BuiltinEngineSpec,
    CommandSearchProvider, SearchAttempt, SearchAttemptOutcome, SearchEngineChoice, SearchHit,
    SearchMetadata, SearchProvider, DEFAULT_SEARCH_PROVIDER_TIMEOUT, DEFAULT_SEARCH_QUORUM_GRACE,
};

pub(crate) use fetch::{format_provider_http_error, format_provider_status_error};
pub(crate) use url_select::{
    canonicalize_url, extract_host_slice_fast, host_from_canonical, host_of_url,
};

#[cfg(test)]
use fetch::*;
#[cfg(test)]
use rustscrapling_extract::{PrimaryLinkCandidate, ProvenanceDocument, SourceSignal};
#[cfg(test)]
use rustscrapling_fetch::FetchTier;
#[cfg(test)]
use rustscrapling_fetch::{FetchOptions, Fetcher};
#[cfg(test)]
use rustscrapling_http::{HttpClient, HttpOptions};
#[cfg(test)]
use rustscrapling_sources::search::*;
#[cfg(test)]
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use url_select::*;

const DEFAULT_RESEARCH_TIMEOUT_SECS: u64 = 15;
/// Default per-source timeout applied by `--preset jp-news` when `--timeout`
/// is not explicitly overridden (#285).
const DEFAULT_JP_NEWS_TIMEOUT_SECS: u64 = 25;

/// Ergonomic opt-in research presets (#285).
#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum ResearchPreset {
    /// Japanese domestic news & primary-source preset: sets `ja-JP` language,
    /// `general,news` categories (keeping general web engines alongside news
    /// when RustXNG/SearXNG news engines are sparse), primary-source preference
    /// (`--follow-primary`), and a 25s per-source timeout budget unless overridden.
    #[value(name = "jp-news")]
    JpNews,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum ResearchFormat {
    /// Markdown with numbered, mechanically generated footnotes.
    #[default]
    Md,
    /// One provenance block per line.
    Jsonl,
}

#[derive(Copy, Clone, Debug, Default, ValueEnum)]
pub enum ResearchTier {
    Http,
    #[default]
    Auto,
}

#[derive(Args, Debug, Clone)]
pub struct ResearchArgs {
    /// Research question / query passed to the search provider and BM25 ranker.
    pub query: String,
    /// External search provider command (or set RUSTSCRAPLING_SEARCH_PROVIDER_CMD).
    /// It is split on whitespace and run without a shell; `{query}` inside an
    /// argument is replaced by the query, otherwise the query is the last argument.
    #[arg(long)]
    pub provider_cmd: Option<String>,
    /// RustXNG / SearXNG or generic JSON search endpoint (or set RUSTXNG_ENDPOINT / RUSTSCRAPLING_SEARCH_PROVIDER_URL).
    #[arg(long)]
    pub provider_url: Option<String>,
    /// Built-in keyless search engine to use when no external provider is configured
    /// (default: auto, which tries ddg -> mojeek -> bing in order).
    #[arg(long, value_enum)]
    pub search_engine: Option<SearchEngineChoice>,
    /// Optional search categories passed to RustXNG/SearXNG (e.g. "general,it,science").
    #[arg(long)]
    pub categories: Option<String>,
    /// Optional language code passed to RustXNG/SearXNG (e.g. "ja-JP", "en-US").
    #[arg(long)]
    pub language: Option<String>,
    /// Opt-in research preset (e.g. `jp-news` for Japanese news queries with
    /// RustXNG/SearXNG: defaults to `ja-JP`, `general,news`, primary-source
    /// preference, and a generous timeout budget without overriding explicit flags).
    #[arg(long, value_enum)]
    pub preset: Option<ResearchPreset>,
    /// Explicit seed URLs (combinable with or used without a search provider).
    #[arg(long = "url")]
    pub urls: Vec<String>,
    /// Maximum number of unique URLs to fetch.
    #[arg(long, default_value_t = 8)]
    pub max_urls: usize,
    /// Maximum concurrent fetch tasks.
    #[arg(long, default_value_t = 6)]
    pub concurrency: usize,
    /// Acquisition tier: "auto" (default; escalates to Obscura or Chrome when
    /// one is installed, as `rustscrapling auto` does) or "http".
    #[arg(long, value_enum, default_value_t = ResearchTier::Auto)]
    pub tier: ResearchTier,
    /// Optional WARC/1.1 archive path (.warc or .warc.gz) to record fetched pages for replay.
    #[arg(long)]
    pub warc: Option<PathBuf>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = ResearchFormat::Md)]
    pub format: ResearchFormat,
    /// Per-source character budget in `--format md` (0 = unlimited).
    #[arg(long, default_value_t = 1200)]
    pub max_chars_per_url: usize,
    /// Optional total character budget across all sources in `--format md`.
    #[arg(long)]
    pub max_chars: Option<usize>,
    /// Follow 1 hop from secondary articles to cited primary sources (PDFs, official
    /// docs, papers, specs, releases) within --max-urls, token budget, max_per_host,
    /// and SSRF guards.
    #[arg(long)]
    pub follow_primary: bool,
    /// Expand the base query into multiple complementary angles (definition, timeline,
    /// comparison, primary sources, counter-evidence) and search them in parallel with
    /// round-robin URL deduplication.
    #[arg(long)]
    pub expand: bool,
    /// Enable Multi-Engine Knowledge Swarm fan-out (arXiv, OpenAlex, CrossRef,
    /// Wikipedia, Hacker News Algolia) alongside Web search with per-leg timeouts
    /// and early-return quorum.
    #[arg(long)]
    pub swarm: bool,
    /// Direct HTTP without environment proxies.
    #[arg(long)]
    pub direct: bool,
    /// Request timeout in seconds.
    #[arg(long, default_value_t = DEFAULT_RESEARCH_TIMEOUT_SECS)]
    pub timeout: u64,
    /// Fall back to the latest Wayback Machine 200 snapshot on 404, 410, DNS failure, or connection refused.
    #[arg(long)]
    pub archive_fallback: bool,
    #[command(flatten)]
    pub filters: crate::research_filters::ResearchFilterArgs,
    #[command(flatten)]
    pub limitbreak: rustscrapling_request::limitbreak::LimitBreakArgs,
}

/// Apply opt-in preset defaults without overriding any explicit user flags (#285).
pub(crate) fn apply_research_preset(args: &mut ResearchArgs) {
    let Some(preset) = args.preset else {
        return;
    };
    match preset {
        ResearchPreset::JpNews => {
            if args.language.is_none() && args.filters.langs.is_empty() {
                args.language = Some("ja-JP".to_string());
            }
            if args.categories.is_none() {
                args.categories = Some("general,news".to_string());
            }
            args.follow_primary = true;
            if args.timeout == DEFAULT_RESEARCH_TIMEOUT_SECS {
                args.timeout = DEFAULT_JP_NEWS_TIMEOUT_SECS;
            }
        }
    }
}

/// Compute the per-source HTTP tier budget for `rscr research` in `auto` mode (#285).
///
/// Heavy domestic news portals routinely take 6-10 s on cold TLS/proxy hops,
/// so the default 1/3 share (5 s out of 15 s) drops primary sources too
/// aggressively. Give HTTP 2/3 of the per-source `--timeout` budget (10 s at
/// the 15 s default), capped at `AUTO_HTTP_TIER_CAP` (15 s), while preserving
/// at least 1/3 headroom for browser fallback.
pub(crate) fn research_http_tier_budget(overall: std::time::Duration) -> std::time::Duration {
    let two_thirds = overall.saturating_mul(2) / 3;
    let bounded = two_thirds.min(rustscrapling_fetch::AUTO_HTTP_TIER_CAP);
    if bounded.is_zero() && !overall.is_zero() {
        std::time::Duration::from_millis(1)
    } else {
        bounded
    }
}

/// Do not silently ignore transport options that the daemon cannot represent
/// in its typed request (matching `network::daemon_compatible`).
pub(crate) fn daemon_compatible(args: &ResearchArgs) -> bool {
    !args.direct
        && args.timeout == DEFAULT_RESEARCH_TIMEOUT_SECS
        && !args.archive_fallback
        && args.preset.is_none()
}
