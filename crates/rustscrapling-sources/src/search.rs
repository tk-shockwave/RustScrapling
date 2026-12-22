//! Search provider abstractions, provider JSON parsing, redirect unwrapping,
//! built-in keyless HTML search engine parsing, and block detection.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::process::Command as StdCommand;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use clap::ValueEnum;
use rustscrapling_dom::html5_backend::{parse_html as parse_html5, Html5Options};
use rustscrapling_dom::{Dom, NodeId, NodeKind};
use rustscrapling_fetch::ContentInput;
use rustscrapling_http::HttpClient;
use rustscrapling_http::HttpRequest;
use serde_json::json;
use tokio::task::JoinSet;
use url::Url;

use crate::canonical_url::{canonicalize_url, host_from_canonical, host_of_url};

mod knowledge;
mod provider_json;
mod quorum;
mod swarm;
mod web_engines;

pub use knowledge::*;
pub use provider_json::*;
pub use quorum::*;
pub use swarm::*;
pub use web_engines::*;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum SearchEngineChoice {
    /// Try built-in keyless web engines in order (ddg -> mojeek -> bing).
    #[default]
    Auto,
    /// Multi-engine swarm: concurrent Web + Academic & Primary Knowledge legs
    /// (ddg, mojeek, bing, arxiv, openalex, crossref, wikipedia, hn).
    Swarm,
    /// Academic & Primary Knowledge legs only (arxiv, openalex, crossref, wikipedia, hn).
    Academic,
    /// DuckDuckGo HTML endpoint.
    Ddg,
    /// Mojeek HTML endpoint.
    Mojeek,
    /// Bing HTML endpoint.
    Bing,
    /// arXiv Atom API (keyless).
    Arxiv,
    /// OpenAlex Works API (keyless).
    Openalex,
    /// CrossRef Works API (keyless).
    Crossref,
    /// Wikipedia OpenSearch/REST API (keyless).
    Wikipedia,
    /// Hacker News Algolia API (keyless).
    Hn,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinSearchEngine {
    Ddg,
    Mojeek,
    Bing,
    Arxiv,
    OpenAlex,
    CrossRef,
    Wikipedia,
    HackerNews,
}

impl BuiltinSearchEngine {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ddg => "ddg",
            Self::Mojeek => "mojeek",
            Self::Bing => "bing",
            Self::Arxiv => "arxiv",
            Self::OpenAlex => "openalex",
            Self::CrossRef => "crossref",
            Self::Wikipedia => "wikipedia",
            Self::HackerNews => "hn",
        }
    }

    pub fn default_endpoint(&self) -> &'static str {
        match self {
            Self::Ddg => "https://html.duckduckgo.com/html/",
            Self::Mojeek => "https://www.mojeek.com/search",
            Self::Bing => "https://www.bing.com/search",
            Self::Arxiv => "https://export.arxiv.org/api/query",
            Self::OpenAlex => "https://api.openalex.org/works",
            Self::CrossRef => "https://api.crossref.org/works",
            Self::Wikipedia => "https://en.wikipedia.org/w/api.php",
            Self::HackerNews => "https://hn.algolia.com/api/v1/search",
        }
    }

    /// Returns `true` for structured Academic / Primary Knowledge API legs.
    pub fn is_knowledge_leg(&self) -> bool {
        matches!(
            self,
            Self::Arxiv | Self::OpenAlex | Self::CrossRef | Self::Wikipedia | Self::HackerNews
        )
    }

    fn override_env_var(&self) -> &'static str {
        match self {
            Self::Ddg => "RUSTSCRAPLING_BUILTIN_SEARCH_DDG_URL",
            Self::Mojeek => "RUSTSCRAPLING_BUILTIN_SEARCH_MOJEEK_URL",
            Self::Bing => "RUSTSCRAPLING_BUILTIN_SEARCH_BING_URL",
            Self::Arxiv => "RUSTSCRAPLING_BUILTIN_SEARCH_ARXIV_URL",
            Self::OpenAlex => "RUSTSCRAPLING_BUILTIN_SEARCH_OPENALEX_URL",
            Self::CrossRef => "RUSTSCRAPLING_BUILTIN_SEARCH_CROSSREF_URL",
            Self::Wikipedia => "RUSTSCRAPLING_BUILTIN_SEARCH_WIKIPEDIA_URL",
            Self::HackerNews => "RUSTSCRAPLING_BUILTIN_SEARCH_HN_URL",
        }
    }
}

impl SearchEngineChoice {
    pub fn engines(&self) -> Vec<BuiltinSearchEngine> {
        match self {
            Self::Auto => vec![
                BuiltinSearchEngine::Ddg,
                BuiltinSearchEngine::Mojeek,
                BuiltinSearchEngine::Bing,
            ],
            Self::Swarm => vec![
                BuiltinSearchEngine::Arxiv,
                BuiltinSearchEngine::OpenAlex,
                BuiltinSearchEngine::CrossRef,
                BuiltinSearchEngine::Wikipedia,
                BuiltinSearchEngine::HackerNews,
                BuiltinSearchEngine::Ddg,
                BuiltinSearchEngine::Mojeek,
                BuiltinSearchEngine::Bing,
            ],
            Self::Academic => vec![
                BuiltinSearchEngine::Arxiv,
                BuiltinSearchEngine::OpenAlex,
                BuiltinSearchEngine::CrossRef,
                BuiltinSearchEngine::Wikipedia,
                BuiltinSearchEngine::HackerNews,
            ],
            Self::Ddg => vec![BuiltinSearchEngine::Ddg],
            Self::Mojeek => vec![BuiltinSearchEngine::Mojeek],
            Self::Bing => vec![BuiltinSearchEngine::Bing],
            Self::Arxiv => vec![BuiltinSearchEngine::Arxiv],
            Self::Openalex => vec![BuiltinSearchEngine::OpenAlex],
            Self::Crossref => vec![BuiltinSearchEngine::CrossRef],
            Self::Wikipedia => vec![BuiltinSearchEngine::Wikipedia],
            Self::Hn => vec![BuiltinSearchEngine::HackerNews],
        }
    }

    pub fn is_swarm_mode(&self) -> bool {
        matches!(self, Self::Swarm | Self::Academic)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub url: String,
    pub title: String,
    pub snippet: String,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SearchAttemptOutcome {
    Ok,
    Blocked,
    HttpStatus,
    NetworkError,
    DecodeError,
    ParseError,
    EmptyResults,
    Timeout,
    CancelledQuorum,
}

impl SearchAttemptOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Blocked => "blocked",
            Self::HttpStatus => "http_status",
            Self::NetworkError => "network_error",
            Self::DecodeError => "decode_error",
            Self::ParseError => "parse_error",
            Self::EmptyResults => "empty_results",
            Self::Timeout => "timeout",
            Self::CancelledQuorum => "cancelled_quorum",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchAttempt {
    pub engine: String,
    pub outcome: SearchAttemptOutcome,
    pub status: Option<u16>,
    pub hits: usize,
    pub reason: Option<String>,
    pub elapsed_ms: u64,
}

impl SearchAttempt {
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "engine": self.engine,
            "outcome": self.outcome.as_str(),
            "status": self.status,
            "hits": self.hits,
            "reason": self.reason,
            "elapsed_ms": self.elapsed_ms,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMetadata {
    pub engine: Option<String>,
    pub attempts: Vec<SearchAttempt>,
}

impl SearchMetadata {
    pub fn quorum_early_exit(&self) -> bool {
        self.attempts
            .iter()
            .any(|a| a.outcome == SearchAttemptOutcome::CancelledQuorum)
    }

    pub fn to_json(&self) -> serde_json::Value {
        let mut obj = json!({
            "engine": self.engine,
            "attempts": self.attempts.iter().map(SearchAttempt::to_json).collect::<Vec<_>>(),
        });
        if self.quorum_early_exit() {
            obj["quorum_early_exit"] = json!(true);
        }
        obj
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinEngineSpec {
    pub engine: BuiltinSearchEngine,
    pub endpoint: String,
}

impl BuiltinEngineSpec {
    pub fn default_for(choice: SearchEngineChoice) -> Vec<Self> {
        choice
            .engines()
            .into_iter()
            .map(|engine| {
                let endpoint = std::env::var(engine.override_env_var())
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| engine.default_endpoint().to_string());
                Self { engine, endpoint }
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinSearchResult {
    pub engine: BuiltinSearchEngine,
    pub hits: Vec<SearchHit>,
    pub attempts: Vec<SearchAttempt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinSearchError {
    pub attempts: Vec<SearchAttempt>,
}

impl fmt::Display for BuiltinSearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "all built-in search engines failed: ")?;
        for (i, attempt) in self.attempts.iter().enumerate() {
            if i > 0 {
                write!(f, "; ")?;
            }
            let detail = attempt.reason.as_deref().unwrap_or("unknown failure");
            write!(
                f,
                "{} ({}: {})",
                attempt.engine,
                attempt.outcome.as_str(),
                detail
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for BuiltinSearchError {}

pub trait SearchProvider {
    fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, String>;
}

pub struct CommandSearchProvider {
    pub cmd_template: String,
}

impl CommandSearchProvider {
    /// The provider's argv. The query is always one argument of its own (or
    /// part of one), never shell text: a query such as `$(rm -rf ~)` reaches
    /// the provider verbatim instead of being executed.
    pub fn argv(&self, query: &str) -> Result<Vec<String>, String> {
        let mut argv: Vec<String> = self
            .cmd_template
            .split_whitespace()
            .map(|part| part.replace("{query}", query))
            .collect();
        if argv.is_empty() {
            return Err("search provider command is empty".into());
        }
        if !self.cmd_template.contains("{query}") {
            argv.push(query.to_string());
        }
        Ok(argv)
    }
}

impl SearchProvider for CommandSearchProvider {
    fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
        let argv = self.argv(query)?;
        let output = StdCommand::new(&argv[0])
            .args(&argv[1..])
            .output()
            .map_err(|e| format!("running search provider command {:?}: {e}", argv[0]))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "search provider exited with {}: {err}",
                output.status
            ));
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        parse_provider_json(&raw, limit)
    }
}

#[cfg(test)]
mod tests;
