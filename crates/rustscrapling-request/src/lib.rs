//! The options of a `rustscrapling` request command and the output it prints:
//! the clap flags, the policies they resolve to, and the document formats.
//! The CLI and the site-specific sources share this crate; it opens no network
//! connection itself.

pub mod format;
pub mod limitbreak;
pub mod options;
pub mod output_controls;
pub mod policy;

use std::path::PathBuf;

use clap::{Args, ValueEnum};

pub use format::emit_output;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum OutputFormat {
    Json,
    #[value(alias = "jsonl")]
    Ndjson,
    Md,
    Text,
    Html,
    Csv,
}

#[derive(Clone, Debug, Args)]
pub struct RequestOptions {
    /// Response format (JSON by default).
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    pub format: OutputFormat,
    /// Save the entire response to a file, leaving only a JSON receipt on stdout.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Maximum number of Unicode characters printed to stdout.
    #[arg(long)]
    pub max_chars: Option<usize>,
    /// Filter extracted content to matching passages (with heading context) and rank JSON paragraphs.
    #[arg(long)]
    pub query: Option<String>,
    /// Browser emulation profile, e.g. chrome_147.
    #[arg(long)]
    pub impersonate: Option<String>,
    /// Explicit HTTP(S)/SOCKS proxy URL.
    #[arg(long)]
    pub proxy: Option<String>,
    /// Requests beyond the first try, when safe to retry.
    #[arg(long, default_value_t = 2)]
    pub retries: u32,
    /// Total timeout in seconds.
    #[arg(long, default_value_t = 30)]
    pub timeout: u64,
    /// Try HTTP/3 first, falling back when it fails.
    #[arg(long)]
    pub http3: bool,
    /// Do not follow HTTP redirect responses.
    #[arg(long)]
    pub no_redirects: bool,
    /// Disable environment proxy lookup and all explicit proxies.
    #[arg(long, conflicts_with = "proxy")]
    pub direct: bool,
    /// Custom PEM certificate authority bundle; TLS verification stays on.
    #[arg(long)]
    pub ca_bundle: Option<PathBuf>,
    /// Request body for POST, PUT and other HTTP methods.
    #[arg(long)]
    pub data: Option<String>,
    /// Chrome/Chromium executable. A private temporary profile is created.
    #[arg(long, conflicts_with = "obscura_path")]
    pub chrome_path: Option<PathBuf>,
    /// Obscura executable. `obscura serve --stealth` is started on a private
    /// loopback port for this run and stopped afterwards.
    #[arg(long)]
    pub obscura_path: Option<PathBuf>,
    /// Attach to an existing browser-level CDP websocket (ws://.../devtools/browser/...).
    #[arg(long)]
    pub cdp_url: Option<String>,
    /// JavaScript file run in every page this run creates, before the page's
    /// own scripts (upstream `init_script`). An absolute path; read once, so a
    /// file that changes later does not change this run.
    #[arg(long, value_name = "PATH")]
    pub init_script: Option<PathBuf>,
    /// Wait for network idle after page load in browser tiers (auto/fetch/stealth).
    #[arg(long)]
    pub network_idle: bool,
    /// Additional wait in milliseconds after page load in browser tiers.
    #[arg(long, value_name = "MS")]
    pub wait: Option<u64>,
    /// Wait for a CSS selector to become visible in browser tiers.
    #[arg(long, value_name = "CSS")]
    pub wait_selector: Option<String>,
    /// Non-destructively unfold closed <details>, aria-expanded accordions, [role="tab"] panels, and safe "Show more" controls in browser tiers.
    #[arg(long)]
    pub unfold: bool,
    /// Launch Chrome with `--no-sandbox` (unsafe; only for root or containers without a usable sandbox).
    #[arg(long)]
    pub chrome_no_sandbox: bool,
    /// Override IANA timezone ID (e.g. Asia/Tokyo, America/New_York) across HTTP and browser tiers.
    #[arg(long, value_name = "IANA_TZ")]
    pub timezone: Option<String>,
    /// Override BCP 47 locale (e.g. ja-JP, en-US) across HTTP and browser tiers.
    #[arg(long, value_name = "BCP47")]
    pub locale: Option<String>,
    /// Override HTTP Accept-Language header (and browser navigator.languages).
    #[arg(long, value_name = "VALUE")]
    pub accept_language: Option<String>,
    /// Local offline GeoIP CSV database path (overrides RUSTSCRAPLING_GEOIP_DB).
    #[arg(long, value_name = "PATH")]
    pub geoip_db: Option<PathBuf>,
    /// Probe `<origin>/llms.txt` and `<origin>/llms-full.txt` first (Rung -1), falling back to the target URL.
    #[arg(long)]
    pub llms_txt: bool,
    /// Consistent cross-layer persona preset name (e.g. chrome_mac_ja, firefox_linux_en) or JSON file path.
    #[arg(long, value_name = "NAME")]
    pub persona: Option<String>,
    /// Fall back to the latest Wayback Machine 200 snapshot on 404, 410, DNS failure, or connection refused.
    #[arg(long)]
    pub archive_fallback: bool,
    /// Proactively warm up the session with bounded same-origin read-only hops (max 3) before fetching the target.
    #[arg(long)]
    pub warmup: bool,
    /// Route supported platform URLs (X, Reddit, HN, arXiv, GitHub) through login-free public mirrors and native APIs.
    #[arg(long, conflicts_with = "no_mirror")]
    pub mirror: bool,
    /// Disable public mirror and native endpoint routing even when RUSTSCRAPLING_MIRROR_CONFIG is set.
    #[arg(long, conflicts_with = "mirror")]
    pub no_mirror: bool,
    /// Custom TOML mirror router configuration file (overrides built-in mirror URLs, priorities, and rules).
    #[arg(long, value_name = "PATH", conflicts_with = "no_mirror")]
    pub mirror_config: Option<PathBuf>,
    /// Authenticate with a Read-Only Auth Vault profile (GET/HEAD only, domain-scoped, zero secret exposure).
    #[arg(long, value_name = "PROFILE")]
    pub vault_profile: Option<String>,
    /// Path to the encrypted Auth Vault file (overrides RUSTSCRAPLING_VAULT_PATH).
    #[arg(long = "vault", value_name = "PATH")]
    pub vault_path: Option<PathBuf>,
    /// Disable automatic Ladder Rung 0 Distilled API replay even when a stored playbook matches.
    #[arg(long)]
    pub no_distill: bool,
    /// Override the Auto-API Distiller playbook store directory (default: RUSTSCRAPLING_DISTILL_DIR).
    #[arg(long, value_name = "DIR")]
    pub distill_dir: Option<PathBuf>,
    /// Disable automatic HAR-to-API site adapter execution even when a stored adapter matches.
    #[arg(long)]
    pub no_adapter: bool,
    /// Override the HAR-to-API site adapter store directory (default: RUSTSCRAPLING_ADAPTER_DIR).
    #[arg(long, value_name = "DIR")]
    pub adapter_dir: Option<PathBuf>,
    #[command(flatten)]
    pub limitbreak: crate::limitbreak::LimitBreakArgs,
    #[command(flatten)]
    pub output_controls: crate::output_controls::OutputControlArgs,
}
