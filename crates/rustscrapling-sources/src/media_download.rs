//! Magic-byte verified image acquisition, content-hash storage, and provenance
//! (`rscr source images <URL>`, Issue #388 / Roadmap #380 P3).
//!
//! Design invariants:
//! - NEVER trust URL file extensions or HTTP `Content-Type` headers. Format and
//!   dimensions are always verified directly from raw response magic bytes and
//!   binary headers.
//! - Rejects HTML error pages, JSON/plain-text error payloads, zero-byte bodies,
//!   tiny 1x1 tracking pixels / placeholders, and decompression-bomb dimensions
//!   with typed [`ImageDownloadError`] variants.
//! - Classifies SVGs explicitly as [`ImageFormat::Svg`] with static inspection
//!   for active content (`<script`, `on*=`, `javascript:`, `<foreignObject`)
//!   without ever executing or rendering SVG.
//! - Stores verified images by SHA-256 content hash (`<sha256_prefix>.<ext>`)
//!   using atomic `.part.<pid>.<seq>` writes + POSIX `hard_link` so partial
//!   files never appear at final paths and different existing files are never
//!   silently overwritten.
//! - Emits structured provenance metadata (`manifest.json`, optional per-image
//!   `.meta.json` sidecars, and optional ledger provenance JSONL).

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clap::Args;
use rustscrapling_dom::html5_backend::{parse_html as parse_html5, Html5Options};
use rustscrapling_dom::NodeKind;
use rustscrapling_http::{HttpClient, HttpOptions, HttpRequest};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use url::Url;

use crate::common::{
    atomic_write_bytes, decode_response_text, now_unix_secs, typed_error, unix_secs_to_iso_utc,
    validate_base_url,
};

mod candidates;
mod format;
mod manifest;
mod storage;

pub use candidates::*;
pub use format::*;
pub use manifest::*;
pub use storage::*;

#[cfg(test)]
mod tests;

const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub const DEFAULT_MAX_BYTES_PER_FILE: usize = 25 * 1024 * 1024; // 25 MiB
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 100 * 1024 * 1024; // 100 MiB
pub const DEFAULT_MAX_DIMENSION: u32 = 16_384;
pub const DEFAULT_MIN_DIMENSION: u32 = 2;
pub const DEFAULT_MAX_CONCURRENCY: usize = 4;
pub const DEFAULT_MAX_IMAGES: usize = 20;
const CONTENT_HASH_PREFIX_LEN: usize = 16;

static PART_COUNTER: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// CLI Arguments
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Args)]
pub struct ImagesArgs {
    /// Page URL (extracts and ranks candidate images) or direct image URL.
    pub url: String,
    /// Download and magic-byte verify discovered images (enabled automatically when --out is set).
    #[arg(long)]
    pub download: bool,
    /// Output directory for content-addressed images and manifest.json (defaults to ./images with --download).
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Also write per-image `<filename>.meta.json` provenance sidecars.
    #[arg(long)]
    pub sidecar: bool,
    /// Maximum number of candidate images to download from an HTML page.
    #[arg(long, default_value_t = DEFAULT_MAX_IMAGES)]
    pub max_images: usize,
    /// Maximum allowed size in bytes for a single image file (default: 25 MiB).
    #[arg(long, default_value_t = DEFAULT_MAX_BYTES_PER_FILE)]
    pub max_bytes: usize,
    /// Maximum cumulative bytes across all downloaded images in one run (default: 100 MiB).
    #[arg(long, default_value_t = DEFAULT_MAX_TOTAL_BYTES)]
    pub max_total_bytes: usize,
    /// Maximum allowed image width or height in pixels (blocks decompression bombs).
    #[arg(long, default_value_t = DEFAULT_MAX_DIMENSION)]
    pub max_dimension: u32,
    /// Minimum allowed image width and height in pixels (rejects 1x1 tracking pixels).
    #[arg(long, default_value_t = DEFAULT_MIN_DIMENSION)]
    pub min_dimension: u32,
    /// Maximum concurrent image downloads.
    #[arg(long, default_value_t = DEFAULT_MAX_CONCURRENCY)]
    pub concurrency: usize,
    /// Reject SVG files containing `<script>`, `on*=`, `javascript:`, or `<foreignObject>`.
    #[arg(long)]
    pub reject_svg_scripts: bool,
    /// HTTP timeout per request in seconds.
    #[arg(long, default_value_t = 20)]
    pub timeout: u64,
    /// Disable environment proxy lookup and all explicit proxies.
    #[arg(long, conflicts_with = "proxy")]
    pub direct: bool,
    /// Explicit HTTP(S)/SOCKS proxy URL.
    #[arg(long)]
    pub proxy: Option<String>,
    /// Custom PEM certificate authority bundle; TLS verification stays on.
    #[arg(long)]
    pub ca_bundle: Option<PathBuf>,
}

// ---------------------------------------------------------------------------
// Core Types & Typed Errors
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
    Avif,
    Bmp,
    Ico,
    Svg,
}

impl ImageFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Gif => "gif",
            Self::WebP => "webp",
            Self::Avif => "avif",
            Self::Bmp => "bmp",
            Self::Ico => "ico",
            Self::Svg => "svg",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::WebP => "webp",
            Self::Avif => "avif",
            Self::Bmp => "bmp",
            Self::Ico => "ico",
            Self::Svg => "svg",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::WebP => "image/webp",
            Self::Avif => "image/avif",
            Self::Bmp => "image/bmp",
            Self::Ico => "image/x-icon",
            Self::Svg => "image/svg+xml",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedImage {
    pub format: ImageFormat,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub contains_script: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageDownloadError {
    EmptyBody,
    NotAnImage {
        reason: String,
        detected_hint: Option<String>,
    },
    PlaceholderImage {
        width: u32,
        height: u32,
        min_dimension: u32,
    },
    FileSizeLimitExceeded {
        bytes: usize,
        max_bytes: usize,
    },
    TotalSizeLimitExceeded {
        total_bytes: usize,
        max_total_bytes: usize,
    },
    DimensionLimitExceeded {
        width: u32,
        height: u32,
        max_dimension: u32,
    },
    SvgScriptRejected,
    PathConflict {
        path: PathBuf,
    },
    InvalidUrl {
        url: String,
        reason: String,
    },
    HttpStatus {
        url: String,
        status: u16,
    },
    Transport {
        url: String,
        message: String,
    },
    Io {
        path: PathBuf,
        message: String,
    },
}

impl ImageDownloadError {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::EmptyBody => "empty_body",
            Self::NotAnImage { .. } => "not_an_image",
            Self::PlaceholderImage { .. } => "placeholder_image",
            Self::FileSizeLimitExceeded { .. } => "file_size_limit_exceeded",
            Self::TotalSizeLimitExceeded { .. } => "total_size_limit_exceeded",
            Self::DimensionLimitExceeded { .. } => "dimension_limit_exceeded",
            Self::SvgScriptRejected => "svg_script_rejected",
            Self::PathConflict { .. } => "path_conflict",
            Self::InvalidUrl { .. } => "invalid_url",
            Self::HttpStatus { .. } => "http_status",
            Self::Transport { .. } => "transport",
            Self::Io { .. } => "io_error",
        }
    }

    pub fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("kind".to_owned(), json!(self.kind()));
        obj.insert("message".to_owned(), json!(self.to_string()));
        match self {
            Self::NotAnImage {
                detected_hint: Some(hint),
                ..
            } => {
                obj.insert("detected_hint".to_owned(), json!(hint));
            }
            Self::PlaceholderImage {
                width,
                height,
                min_dimension,
            } => {
                obj.insert("width".to_owned(), json!(width));
                obj.insert("height".to_owned(), json!(height));
                obj.insert("min_dimension".to_owned(), json!(min_dimension));
            }
            Self::FileSizeLimitExceeded { bytes, max_bytes } => {
                obj.insert("bytes".to_owned(), json!(bytes));
                obj.insert("max_bytes".to_owned(), json!(max_bytes));
            }
            Self::TotalSizeLimitExceeded {
                total_bytes,
                max_total_bytes,
            } => {
                obj.insert("total_bytes".to_owned(), json!(total_bytes));
                obj.insert("max_total_bytes".to_owned(), json!(max_total_bytes));
            }
            Self::DimensionLimitExceeded {
                width,
                height,
                max_dimension,
            } => {
                obj.insert("width".to_owned(), json!(width));
                obj.insert("height".to_owned(), json!(height));
                obj.insert("max_dimension".to_owned(), json!(max_dimension));
            }
            Self::PathConflict { path } => {
                obj.insert("path".to_owned(), json!(path.display().to_string()));
            }
            Self::HttpStatus { status, .. } => {
                obj.insert("status".to_owned(), json!(status));
            }
            _ => {}
        }
        Value::Object(obj)
    }
}

impl fmt::Display for ImageDownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyBody => write!(f, "response body is empty (0 bytes)"),
            Self::NotAnImage {
                reason,
                detected_hint,
            } => {
                if let Some(hint) = detected_hint {
                    write!(f, "not an image ({hint}): {reason}")
                } else {
                    write!(f, "not an image: {reason}")
                }
            }
            Self::PlaceholderImage {
                width,
                height,
                min_dimension,
            } => write!(
                f,
                "placeholder or tracking pixel rejected ({width}x{height} < min {min_dimension}px)"
            ),
            Self::FileSizeLimitExceeded { bytes, max_bytes } => {
                write!(f, "image size {bytes} bytes exceeds per-file limit {max_bytes} bytes")
            }
            Self::TotalSizeLimitExceeded {
                total_bytes,
                max_total_bytes,
            } => write!(
                f,
                "cumulative download size {total_bytes} bytes exceeds total limit {max_total_bytes} bytes"
            ),
            Self::DimensionLimitExceeded {
                width,
                height,
                max_dimension,
            } => write!(
                f,
                "image dimensions {width}x{height} exceed max_dimension {max_dimension}px"
            ),
            Self::SvgScriptRejected => {
                write!(f, "SVG rejected because it contains active script or event handler content")
            }
            Self::PathConflict { path } => write!(
                f,
                "refusing to overwrite existing different file at {}",
                path.display()
            ),
            Self::InvalidUrl { url, reason } => write!(f, "invalid URL '{url}': {reason}"),
            Self::HttpStatus { url, status } => write!(f, "HTTP {status} fetching {url}"),
            Self::Transport { url, message } => write!(f, "transport error fetching {url}: {message}"),
            Self::Io { path, message } => write!(f, "I/O error at {}: {message}", path.display()),
        }
    }
}

impl std::error::Error for ImageDownloadError {}

#[derive(Clone, Debug)]
pub struct DownloadLimits {
    pub max_bytes_per_file: usize,
    pub max_total_bytes: usize,
    pub max_dimension: u32,
    pub min_dimension: u32,
    pub max_concurrency: usize,
    pub max_images: usize,
    pub reject_svg_scripts: bool,
}

impl Default for DownloadLimits {
    fn default() -> Self {
        Self {
            max_bytes_per_file: DEFAULT_MAX_BYTES_PER_FILE,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_dimension: DEFAULT_MAX_DIMENSION,
            min_dimension: DEFAULT_MIN_DIMENSION,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            max_images: DEFAULT_MAX_IMAGES,
            reject_svg_scripts: false,
        }
    }
}

impl DownloadLimits {
    #[allow(dead_code)]
    pub fn to_json(&self) -> Value {
        json!({
            "max_bytes_per_file": self.max_bytes_per_file,
            "max_total_bytes": self.max_total_bytes,
            "max_dimension": self.max_dimension,
            "min_dimension": self.min_dimension,
            "max_concurrency": self.max_concurrency,
            "max_images": self.max_images,
            "reject_svg_scripts": self.reject_svg_scripts,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateSource {
    Direct,
    Srcset,
    LazyAttr,
    OgImage,
    TwitterImage,
    ImgSrc,
}

impl CandidateSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Srcset => "srcset",
            Self::LazyAttr => "lazy_attr",
            Self::OgImage => "og:image",
            Self::TwitterImage => "twitter:image",
            Self::ImgSrc => "img_src",
        }
    }

    const fn base_score(self) -> u32 {
        match self {
            Self::Direct => 1000,
            Self::Srcset => 90,
            Self::LazyAttr => 85,
            Self::OgImage => 80,
            Self::TwitterImage => 75,
            Self::ImgSrc => 60,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageCandidate {
    pub url: String,
    pub source: CandidateSource,
    pub score: u32,
    pub width_hint: Option<u32>,
    pub density_hint: Option<f32>,
    pub alt: Option<String>,
    /// Lower-resolution `srcset` fallback URLs tried in order if the primary `url` fails.
    pub fallback_urls: Vec<String>,
}

impl ImageCandidate {
    pub fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::with_capacity(7);
        obj.insert("url".to_owned(), json!(self.url));
        obj.insert("source".to_owned(), json!(self.source.as_str()));
        obj.insert("score".to_owned(), json!(self.score));
        obj.insert("width_hint".to_owned(), json!(self.width_hint));
        obj.insert("density_hint".to_owned(), json!(self.density_hint));
        obj.insert("alt".to_owned(), json!(self.alt));
        if !self.fallback_urls.is_empty() {
            obj.insert("fallback_urls".to_owned(), json!(self.fallback_urls));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedImage {
    pub source_url: String,
    pub final_url: String,
    pub page_url: Option<String>,
    pub fetched_at: String,
    pub format: ImageFormat,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bytes: usize,
    pub sha256: String,
    pub path: PathBuf,
    pub deduplicated: bool,
    pub svg_has_script: bool,
}

impl DownloadedImage {
    pub fn to_json(&self) -> Value {
        json!({
            "source_url": self.source_url,
            "final_url": self.final_url,
            "page_url": self.page_url,
            "fetched_at": self.fetched_at,
            "format": self.format.as_str(),
            "mime_type": self.format.mime_type(),
            "width": self.width,
            "height": self.height,
            "bytes": self.bytes,
            "sha256": self.sha256,
            "path": self.path.display().to_string(),
            "deduplicated": self.deduplicated,
            "svg_has_script": self.svg_has_script,
        })
    }
}

#[derive(Clone, Debug)]
pub struct FailedImage {
    pub source_url: String,
    pub error: ImageDownloadError,
}

impl FailedImage {
    pub fn to_json(&self) -> Value {
        json!({
            "source_url": self.source_url,
            "error": self.error.to_json(),
        })
    }
}

// ---------------------------------------------------------------------------
// Async Download Execution & CLI Entrypoint
// ---------------------------------------------------------------------------

async fn try_fetch_url(
    client: &HttpClient,
    source_url: &str,
    page_url: Option<&str>,
    out_dir: &Path,
    limits: &DownloadLimits,
    total_bytes_used: &AtomicUsize,
    write_sidecar: bool,
) -> Result<DownloadedImage, FailedImage> {
    let mut req = HttpRequest::new("GET", source_url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .header(
            "Accept",
            "image/avif,image/webp,image/png,image/jpeg,image/gif,image/svg+xml,*/*;q=0.5",
        );
    if let Some(referer) = page_url {
        req = req.header("Referer", referer);
    }

    let resp = client.request(req).await.map_err(|err| FailedImage {
        source_url: source_url.to_owned(),
        error: ImageDownloadError::Transport {
            url: source_url.to_owned(),
            message: err.message,
        },
    })?;

    if !(200..300).contains(&resp.status) {
        return Err(FailedImage {
            source_url: source_url.to_owned(),
            error: ImageDownloadError::HttpStatus {
                url: source_url.to_owned(),
                status: resp.status,
            },
        });
    }

    let downloaded = verify_and_store_image(
        out_dir,
        &resp.body,
        source_url,
        &resp.final_url,
        page_url,
        limits,
        total_bytes_used,
    )
    .map_err(|error| FailedImage {
        source_url: source_url.to_owned(),
        error,
    })?;

    if write_sidecar {
        write_image_sidecar(&downloaded).map_err(|error| FailedImage {
            source_url: source_url.to_owned(),
            error,
        })?;
    }

    Ok(downloaded)
}

#[allow(clippy::too_many_arguments)]
async fn fetch_single_image(
    client: Arc<HttpClient>,
    source_url: String,
    fallback_urls: Vec<String>,
    page_url: Arc<Option<String>>,
    out_dir: Arc<PathBuf>,
    limits: Arc<DownloadLimits>,
    total_bytes_used: Arc<AtomicUsize>,
    write_sidecar: bool,
) -> Result<DownloadedImage, FailedImage> {
    let primary_err = match try_fetch_url(
        &client,
        &source_url,
        page_url.as_deref(),
        &out_dir,
        &limits,
        &total_bytes_used,
        write_sidecar,
    )
    .await
    {
        Ok(img) => return Ok(img),
        Err(err) => err,
    };

    // Never bypass hard policy/budget errors with fallbacks.
    if matches!(
        primary_err.error,
        ImageDownloadError::TotalSizeLimitExceeded { .. }
            | ImageDownloadError::SvgScriptRejected
            | ImageDownloadError::PathConflict { .. }
    ) {
        return Err(primary_err);
    }

    for fb_url in &fallback_urls {
        if let Ok(img) = try_fetch_url(
            &client,
            fb_url,
            page_url.as_deref(),
            &out_dir,
            &limits,
            &total_bytes_used,
            write_sidecar,
        )
        .await
        {
            return Ok(img);
        }
    }

    Err(primary_err)
}

/// Entry point for `rscr source images <URL>`.
pub fn run(args: ImagesArgs) -> Result<(), String> {
    validate_base_url(&args.url, "url")?;
    if args.timeout == 0 {
        return Err(typed_error(
            "invalid_request",
            "timeout must be positive",
            "Set --timeout to a positive number of seconds",
        ));
    }
    if args.concurrency == 0 {
        return Err(typed_error(
            "invalid_request",
            "concurrency must be at least 1",
            "Set --concurrency to a positive integer",
        ));
    }
    if args.max_bytes == 0 || args.max_total_bytes == 0 || args.max_dimension == 0 {
        return Err(typed_error(
            "invalid_request",
            "size and dimension limits must be positive",
            "Pass positive values for --max-bytes, --max-total-bytes, and --max-dimension",
        ));
    }

    let limits = Arc::new(DownloadLimits {
        max_bytes_per_file: args.max_bytes,
        max_total_bytes: args.max_total_bytes,
        max_dimension: args.max_dimension,
        min_dimension: args.min_dimension,
        max_concurrency: args.concurrency,
        max_images: args.max_images,
        reject_svg_scripts: args.reject_svg_scripts,
    });

    let should_download = args.download || args.out.is_some();
    let out_dir = args.out.unwrap_or_else(|| PathBuf::from("images"));

    let mut http_opts = HttpOptions {
        direct: args.direct,
        proxy: args.proxy.clone(),
        ca_bundle: args.ca_bundle.clone(),
        timeout: Duration::from_secs(args.timeout),
        // Allow 1 extra byte so oversized payloads trigger FileSizeLimitExceeded cleanly.
        max_body_bytes: limits.max_bytes_per_file.saturating_add(1),
        ..Default::default()
    };
    rustscrapling_request::policy::guard_http(&mut http_opts);

    let client = Arc::new(HttpClient::new(http_opts).map_err(|err| {
        typed_error(
            err.kind.as_str(),
            &err.message,
            "Check network/proxy/TLS settings",
        )
    })?);

    let rt = if limits.max_concurrency > 1 && should_download {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(limits.max_concurrency.clamp(2, 4))
            .enable_all()
            .build()
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    }
    .map_err(|e| typed_error("transport", e.to_string(), "Check async runtime"))?;

    let output = rt.block_on(async {
        let req = HttpRequest::new("GET", &args.url)
            .header("User-Agent", DEFAULT_USER_AGENT)
            .header(
                "Accept",
                "text/html,application/xhtml+xml,image/avif,image/webp,image/png,image/jpeg,image/gif,image/svg+xml,*/*;q=0.8",
            );
        let resp = client.request(req).await.map_err(|err| {
            typed_error(
                err.kind.as_str(),
                &err.message,
                "Verify the target URL is reachable",
            )
        })?;

        if !(200..300).contains(&resp.status) {
            return Err(typed_error(
                "http_status",
                format!("target URL returned HTTP {}", resp.status),
                "Verify the URL is public and reachable",
            ));
        }

        // Case 1: Target URL itself returned a verified image directly.
        if let Ok(detected) = detect_image_format(&resp.body) {
            if !should_download {
                return Ok(json!({
                    "schema_version": 1,
                    "url": resp.final_url,
                    "mode": "discover",
                    "direct_image": true,
                    "format": detected.format.as_str(),
                    "width": detected.width,
                    "height": detected.height,
                    "bytes": resp.body.len(),
                    "svg_has_script": detected.contains_script,
                    "candidates": [
                        ImageCandidate {
                            url: resp.final_url.clone(),
                            source: CandidateSource::Direct,
                            score: CandidateSource::Direct.base_score(),
                            width_hint: detected.width,
                            density_hint: None,
                            alt: None,
                            fallback_urls: Vec::new(),
                        }.to_json()
                    ]
                }));
            }

            let total_bytes = Arc::new(AtomicUsize::new(0));
            let img = verify_and_store_image(
                &out_dir,
                &resp.body,
                &args.url,
                &resp.final_url,
                None,
                &limits,
                &total_bytes,
            )
            .map_err(|e| {
                typed_error(
                    e.kind(),
                    e.to_string(),
                    "Check image format, dimensions, and configured limits",
                )
            })?;
            if args.sidecar {
                write_image_sidecar(&img)
                    .map_err(|e| typed_error(e.kind(), e.to_string(), "Check output directory"))?;
            }
            let images = vec![img];
            let errors = Vec::new();
            let manifest_path = write_manifest(&out_dir, &resp.final_url, &limits, &images, &errors)
                .map_err(|e| typed_error(e.kind(), e.to_string(), "Check output directory"))?;
            return Ok(json!({
                "schema_version": 1,
                "url": resp.final_url,
                "mode": "download",
                "out_dir": out_dir.display().to_string(),
                "manifest": manifest_path.display().to_string(),
                "summary": {
                    "downloaded": images.len(),
                    "deduplicated": images.iter().filter(|i| i.deduplicated).count(),
                    "failed": 0,
                    "total_bytes": images.iter().map(|i| i.bytes).sum::<usize>(),
                },
                "images": images.iter().map(DownloadedImage::to_json).collect::<Vec<_>>(),
                "errors": [],
            }));
        }

        // Case 2: HTML page -> extract and rank candidate image URLs.
        let html = decode_response_text(&resp);
        let candidates = extract_image_candidates_from_html(&html, &resp.final_url).map_err(|e| {
            typed_error(
                e.kind(),
                e.to_string(),
                "Provide a valid HTTP(S) webpage or direct image URL",
            )
        })?;

        if !should_download {
            return Ok(json!({
                "schema_version": 1,
                "url": resp.final_url,
                "mode": "discover",
                "direct_image": false,
                "count": candidates.len(),
                "candidates": candidates.iter().map(ImageCandidate::to_json).collect::<Vec<_>>(),
            }));
        }

        if !out_dir.is_dir() {
            fs::create_dir_all(&out_dir)
                .map_err(|e| typed_error("io_error", e.to_string(), "Check output directory"))?;
        }

        let selected: Vec<ImageCandidate> = candidates.into_iter().take(limits.max_images).collect();
        let semaphore = Arc::new(Semaphore::new(limits.max_concurrency));
        let total_bytes = Arc::new(AtomicUsize::new(0));
        let shared_out_dir = Arc::new(out_dir.clone());
        let shared_page_url = Arc::new(Some(resp.final_url.clone()));
        let mut handles = Vec::with_capacity(selected.len());

        for cand in selected {
            let sem = Arc::clone(&semaphore);
            let client = Arc::clone(&client);
            let limits = Arc::clone(&limits);
            let total_bytes = Arc::clone(&total_bytes);
            let out_dir = Arc::clone(&shared_out_dir);
            let page_url = Arc::clone(&shared_page_url);
            let write_sidecar = args.sidecar;

            handles.push(tokio::spawn(async move {
                let _permit = sem.acquire_owned().await.expect("semaphore closed");
                fetch_single_image(
                    client,
                    cand.url,
                    cand.fallback_urls,
                    page_url,
                    out_dir,
                    limits,
                    total_bytes,
                    write_sidecar,
                )
                .await
            }));
        }

        let mut images = Vec::new();
        let mut errors = Vec::new();
        for handle in handles {
            match handle.await {
                Ok(Ok(img)) => images.push(img),
                Ok(Err(failed)) => errors.push(failed),
                Err(join_err) => errors.push(FailedImage {
                    source_url: String::new(),
                    error: ImageDownloadError::Transport {
                        url: String::new(),
                        message: join_err.to_string(),
                    },
                }),
            }
        }

        let manifest_path = write_manifest(&out_dir, &resp.final_url, &limits, &images, &errors)
            .map_err(|e| typed_error(e.kind(), e.to_string(), "Check output directory"))?;

        Ok(json!({
            "schema_version": 1,
            "url": resp.final_url,
            "mode": "download",
            "out_dir": out_dir.display().to_string(),
            "manifest": manifest_path.display().to_string(),
            "summary": {
                "downloaded": images.len(),
                "deduplicated": images.iter().filter(|i| i.deduplicated).count(),
                "failed": errors.len(),
                "total_bytes": images.iter().map(|i| i.bytes).sum::<usize>(),
            },
            "images": images.iter().map(DownloadedImage::to_json).collect::<Vec<_>>(),
            "errors": errors.iter().map(FailedImage::to_json).collect::<Vec<_>>(),
        }))
    })?;

    println!(
        "{}",
        serde_json::to_string_pretty(&output).unwrap_or_else(|_| output.to_string())
    );
    Ok(())
}
