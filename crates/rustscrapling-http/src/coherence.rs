//! HTTP header & TLS fingerprint coherence validation (#393) and
//! browser-to-HTTP session cookie handoff (L4-04).
//!
//! Verifies that outgoing or observed HTTP headers are mutually consistent
//! across `User-Agent`, `Sec-CH-UA`, `Sec-CH-UA-Platform`, `Sec-CH-UA-Mobile`,
//! `Accept-Language`, and the active `wreq` TLS/HTTP2 impersonation profile so
//! transport profiles and persona/locale overrides never drift into
//! contradictory combinations.
//!
//! Also provides [`CoherentFingerprintProfile`] and [`SessionHandoffJar`] so
//! browser-earned cookies (e.g. after clearing a WAF/Cloudflare challenge on
//! page 1) can be replayed directly on the fast `wreq` HTTP tier for pages
//! 2..N of the same origin with an identical TLS+header fingerprint and
//! strict RFC 6265 `Secure`/`HttpOnly`/`Path`/domain-suffix/TTL enforcement.

use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::OpenOptions;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;
use wreq::header::{HeaderMap, HeaderName, HeaderValue};
use wreq::IntoEmulation;
use wreq_util::Emulation;

use crate::{ErrorKind, HttpError, HttpRequest};

mod handoff_jar;

pub use handoff_jar::*;

#[cfg(test)]
mod tests;

/// Schema version for persisted [`SessionHandoffJar`] files (L6-03).
pub const SESSION_HANDOFF_JAR_SCHEMA_VERSION: u32 = 1;

/// Maximum persisted [`SessionHandoffJar`] file size accepted on load (16 MiB).
const MAX_PERSISTED_JAR_BYTES: u64 = 16 * 1024 * 1024;

/// Exact Chrome document navigation header order.
///
/// Optional contextual headers (`referer`, `priority`, `cookie`) follow in
/// [`crate::canonical_header_order`].
pub const CHROME_NAVIGATION_HEADER_ORDER: [&str; 12] = [
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "upgrade-insecure-requests",
    "user-agent",
    "accept",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-user",
    "sec-fetch-dest",
    "accept-encoding",
    "accept-language",
];

/// Canonical Chrome document navigation `Accept` header value.
pub const CHROME_NAVIGATION_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7";
/// Canonical Chrome / Firefox `Accept-Encoding` header value.
pub const CHROME_ACCEPT_ENCODING: &str = "gzip, deflate, br, zstd";
const FIREFOX_NAVIGATION_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const SAFARI_NAVIGATION_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const SAFARI_ACCEPT_ENCODING: &str = "gzip, deflate, br";

/// Single header coherence contradiction detected by [`validate_header_coherence`].
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct HeaderCoherenceIssue {
    pub code: String,
    pub message: String,
}

/// Structured coherence verdict for a set of HTTP request headers.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct HeaderCoherenceReport {
    pub ok: bool,
    pub issues: Vec<HeaderCoherenceIssue>,
}

impl HeaderCoherenceReport {
    pub fn has_issue(&self, code: &str) -> bool {
        self.issues.iter().any(|issue| issue.code == code)
    }
}

/// Zero-allocation error code returned by fast pre-flight coherence checks
/// ([`check_header_coherence_zero_alloc`] and
/// [`CoherentFingerprintProfile::check_headers_zero_alloc`]).
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoherenceMismatch {
    SecChUaOnNonChromium,
    SecChUaVersionMismatch,
    SecChUaEdgeVersionMismatch,
    SecChUaPlatformMismatch,
    SecChUaMobileUaMismatch,
    SecChUaMobileViewportMismatch,
    SecChUaMobileInvalid,
    UaMobileViewportMismatch,
    AcceptLanguageMissing,
    AcceptLanguageLocaleMismatch,
    AcceptLanguageRegionMismatch,
    TlsFamilyMismatch,
    TlsVersionMismatch,
    TlsPlatformMismatch,
}

impl CoherenceMismatch {
    /// Canonical machine-readable issue code matching [`HeaderCoherenceIssue::code`].
    pub const fn code(self) -> &'static str {
        match self {
            Self::SecChUaOnNonChromium => "sec_ch_ua_on_non_chromium",
            Self::SecChUaVersionMismatch => "sec_ch_ua_version_mismatch",
            Self::SecChUaEdgeVersionMismatch => "sec_ch_ua_edge_version_mismatch",
            Self::SecChUaPlatformMismatch => "sec_ch_ua_platform_mismatch",
            Self::SecChUaMobileUaMismatch => "sec_ch_ua_mobile_ua_mismatch",
            Self::SecChUaMobileViewportMismatch => "sec_ch_ua_mobile_viewport_mismatch",
            Self::SecChUaMobileInvalid => "sec_ch_ua_mobile_invalid",
            Self::UaMobileViewportMismatch => "ua_mobile_viewport_mismatch",
            Self::AcceptLanguageMissing => "accept_language_missing",
            Self::AcceptLanguageLocaleMismatch => "accept_language_locale_mismatch",
            Self::AcceptLanguageRegionMismatch => "accept_language_region_mismatch",
            Self::TlsFamilyMismatch => "tls_family_mismatch",
            Self::TlsVersionMismatch => "tls_version_mismatch",
            Self::TlsPlatformMismatch => "tls_platform_mismatch",
        }
    }
}

impl fmt::Display for CoherenceMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for CoherenceMismatch {}

/// Canonical browser family associated with a TLS/HTTP2 impersonation profile.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserFamily {
    Chrome,
    Edge,
    Opera,
    Firefox,
    Safari,
    Other,
}

impl BrowserFamily {
    /// Infer browser family from a normalized `wreq` impersonation profile key.
    pub fn from_profile_key(key: &str) -> Self {
        let lower = key.trim();
        if starts_with_ignore_ascii_case(lower, "chrome") {
            Self::Chrome
        } else if starts_with_ignore_ascii_case(lower, "edge") {
            Self::Edge
        } else if starts_with_ignore_ascii_case(lower, "opera") {
            Self::Opera
        } else if starts_with_ignore_ascii_case(lower, "firefox") {
            Self::Firefox
        } else if starts_with_ignore_ascii_case(lower, "safari") {
            Self::Safari
        } else {
            Self::Other
        }
    }

    /// Infer browser family from a `User-Agent` header value (zero-alloc).
    pub fn from_user_agent(ua: &str) -> Option<Self> {
        if ua.contains("Edg/") || ua.contains("EdgA/") || ua.contains("EdgiOS/") {
            Some(Self::Edge)
        } else if ua.contains("OPR/") || ua.contains("Opera/") {
            Some(Self::Opera)
        } else if ua.contains("Chrome/") || ua.contains("Chromium/") || ua.contains("CriOS/") {
            Some(Self::Chrome)
        } else if ua.contains("Firefox/") || ua.contains("FxiOS/") {
            Some(Self::Firefox)
        } else if ua.contains("Safari/") && ua.contains("Version/") {
            Some(Self::Safari)
        } else {
            None
        }
    }

    /// Whether this browser family is Chromium-based and emits `Sec-CH-UA*` Client Hints.
    pub const fn is_chromium(self) -> bool {
        matches!(self, Self::Chrome | Self::Edge | Self::Opera)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Opera => "opera",
            Self::Firefox => "firefox",
            Self::Safari => "safari",
            Self::Other => "other",
        }
    }
}

/// Platform and device metadata derived from a coherent TLS + HTTP fingerprint profile.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlatformMetadata {
    /// Canonical `Sec-CH-UA-Platform` OS name (`"Windows"`, `"macOS"`, `"Linux"`, `"Android"`, `"iOS"`).
    pub platform: String,
    /// CPU architecture hint (`"x86"` or `"arm"`).
    pub architecture: String,
    /// Pointer width hint (`"64"`).
    pub bitness: String,
    /// Whether the profile represents a mobile viewport/device class.
    pub mobile: bool,
    /// Primary BCP 47 locale tag derived from `Accept-Language` (e.g. `"en-US"`, `"ja-JP"`).
    pub locale: String,
}

/// Unified TLS ↔ Chrome/Browser fingerprint profile.
///
/// Deterministically binds a `wreq` HTTP/2+TLS impersonation profile key (e.g.
/// `"chrome149"`, `"edge148"`, `"firefox151"`, `"safari26"`) to its matching
/// `User-Agent`, `Sec-CH-UA*` Client Hints, `Accept-Language`, and
/// [`PlatformMetadata`] so HTTP requests and browser sessions never drift.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct CoherentFingerprintProfile {
    /// Canonical normalized `wreq` impersonation profile key (e.g. `"chrome149"`).
    pub impersonate_profile: String,
    /// Browser family corresponding to the TLS/HTTP2 profile.
    pub family: BrowserFamily,
    /// Major browser version extracted from the profile / `User-Agent` (e.g. `Some(149)`).
    pub major_version: Option<u32>,
    /// Coherent `User-Agent` header value.
    pub user_agent: String,
    /// Coherent `Sec-CH-UA` header value (`None` for Firefox/Safari).
    pub sec_ch_ua: Option<String>,
    /// Coherent `Sec-CH-UA-Platform` header value (e.g. `"\"macOS\""`; `None` for Firefox/Safari).
    pub sec_ch_ua_platform: Option<String>,
    /// Coherent `Sec-CH-UA-Mobile` header value (`"?0"` or `"?1"`; `None` for Firefox/Safari).
    pub sec_ch_ua_mobile: Option<String>,
    /// Coherent `Accept-Language` header value (e.g. `"en-US,en;q=0.9"`).
    pub accept_language: String,
    /// Derived platform & device metadata.
    pub platform: PlatformMetadata,
}

fn profile_cache() -> &'static RwLock<HashMap<String, Arc<CoherentFingerprintProfile>>> {
    static CACHE: OnceLock<RwLock<HashMap<String, Arc<CoherentFingerprintProfile>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

impl CoherentFingerprintProfile {
    /// Deterministically derive a coherent fingerprint profile from a `wreq`
    /// impersonation profile name (e.g. `"chrome"`, `"chrome_149"`, `"edge"`,
    /// `"firefox"`, `"safari"`).
    pub fn from_impersonate(profile: &str) -> Result<Self, HttpError> {
        Self::from_impersonate_arc(profile).map(|arc| (*arc).clone())
    }

    /// Cached `Arc`-backed variant of [`Self::from_impersonate`] that avoids
    /// cloning the profile's header `String`s on hot lookup paths.
    pub fn from_impersonate_arc(profile: &str) -> Result<Arc<Self>, HttpError> {
        let (canonical_key, wreq_profile) = crate::resolve_impersonate_profile_ref(profile)?;

        if let Ok(guard) = profile_cache().read() {
            if let Some(cached) = guard.get(canonical_key.as_ref()) {
                return Ok(Arc::clone(cached));
            }
        }

        let emu = Emulation::builder()
            .profile(wreq_profile)
            .headers(true)
            .build()
            .into_emulation();

        let header_str = |name: &str| -> Option<String> {
            emu.headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };

        let family = BrowserFamily::from_profile_key(canonical_key.as_ref());
        let raw_ua = header_str("user-agent").unwrap_or_else(|| {
            synthesize_fallback_ua(family, extract_trailing_version(canonical_key.as_ref()))
        });

        let major_version = extract_ua_major_for_family(&raw_ua, family)
            .or_else(|| extract_trailing_version(canonical_key.as_ref()));

        let accept_language =
            header_str("accept-language").unwrap_or_else(|| "en-US,en;q=0.9".to_owned());

        let (sec_ch_ua, sec_ch_ua_platform, sec_ch_ua_mobile) = if family.is_chromium() {
            let platform_name = header_str("sec-ch-ua-platform")
                .map(|p| unquote_sf_string(&p).to_owned())
                .or_else(|| infer_ua_platform(&raw_ua).map(str::to_owned))
                .unwrap_or_else(|| "macOS".to_owned());
            let mobile_flag = header_str("sec-ch-ua-mobile")
                .and_then(|m| parse_sf_bool(&m))
                .unwrap_or_else(|| infer_ua_mobile(&raw_ua));

            let ch_ua = header_str("sec-ch-ua").unwrap_or_else(|| {
                let maj = major_version.unwrap_or(149);
                synthesize_sec_ch_ua(family, maj)
            });
            let ch_platform = format!("\"{platform_name}\"");
            let ch_mobile = if mobile_flag { "?1" } else { "?0" }.to_owned();
            (Some(ch_ua), Some(ch_platform), Some(ch_mobile))
        } else {
            (None, None, None)
        };

        let platform_name = sec_ch_ua_platform
            .as_deref()
            .map(unquote_sf_string)
            .or_else(|| infer_ua_platform(&raw_ua))
            .unwrap_or("macOS")
            .to_owned();
        let mobile = sec_ch_ua_mobile
            .as_deref()
            .and_then(parse_sf_bool)
            .unwrap_or_else(|| infer_ua_mobile(&raw_ua));
        let architecture = infer_architecture(&raw_ua, &platform_name).to_owned();
        let locale = primary_locale_from_accept_language(&accept_language)
            .unwrap_or("en-US")
            .to_owned();

        let key_owned = canonical_key.into_owned();
        let derived = Arc::new(Self {
            impersonate_profile: key_owned.clone(),
            family,
            major_version,
            user_agent: raw_ua,
            sec_ch_ua,
            sec_ch_ua_platform,
            sec_ch_ua_mobile,
            accept_language,
            platform: PlatformMetadata {
                platform: platform_name,
                architecture,
                bitness: "64".to_owned(),
                mobile,
                locale,
            },
        });

        if let Ok(mut guard) = profile_cache().write() {
            guard.insert(key_owned, Arc::clone(&derived));
        }

        Ok(derived)
    }

    /// Return the default coherent Chrome profile (`"chrome"` / `chrome149`).
    pub fn chrome_default() -> Self {
        Self::from_impersonate("chrome").expect("built-in chrome profile must resolve")
    }

    /// Return a copy of this profile with `Accept-Language` and `platform.locale`
    /// updated coherently for the given BCP 47 locale (e.g. `"ja-JP"`, `"en-GB"`).
    pub fn with_locale(mut self, locale: &str) -> Self {
        let trimmed = locale.trim();
        if trimmed.is_empty() {
            return self;
        }
        self.platform.locale = trimmed.to_owned();
        self.accept_language = format_accept_language_for_locale(trimmed);
        self
    }

    /// Return a copy of this profile with an explicit `Accept-Language` header,
    /// keeping `platform.locale` synchronized to its primary language tag.
    pub fn with_accept_language(mut self, accept_language: impl Into<String>) -> Self {
        let value = accept_language.into();
        if let Some(primary) = primary_locale_from_accept_language(&value) {
            self.platform.locale = primary.to_owned();
        }
        self.accept_language = value;
        self
    }

    /// Return a copy of this profile adjusted to the requested OS platform
    /// (`"Windows"`, `"macOS"`, `"Linux"`, `"Android"`, `"iOS"`) and `mobile`
    /// class while keeping `User-Agent`, `Sec-CH-UA-Platform`, and
    /// `Sec-CH-UA-Mobile` mutually coherent.
    pub fn with_platform(mut self, platform: &str, mobile: bool) -> Self {
        let canonical_platform = canonicalize_platform_name(platform);
        self.platform.platform = canonical_platform.to_owned();
        self.platform.mobile = mobile;
        self.platform.architecture = if matches!(canonical_platform, "Android" | "iOS") {
            "arm"
        } else {
            "x86"
        }
        .to_owned();
        self.platform.bitness = "64".to_owned();

        if self.family.is_chromium() {
            self.sec_ch_ua_platform = Some(format!("\"{canonical_platform}\""));
            self.sec_ch_ua_mobile = Some(if mobile { "?1" } else { "?0" }.to_owned());
        } else {
            self.sec_ch_ua = None;
            self.sec_ch_ua_platform = None;
            self.sec_ch_ua_mobile = None;
        }

        self.user_agent = rewrite_ua_for_platform(
            &self.user_agent,
            self.family,
            self.major_version,
            canonical_platform,
            mobile,
        );
        self
    }

    /// Zero-allocation iterator over this profile's coherent identity headers
    /// in canonical browser wire order.
    #[inline]
    pub fn for_each_identity_header<'a, F>(&'a self, mut emit: F)
    where
        F: FnMut(&'static str, &'a str),
    {
        if self.family.is_chromium() {
            if let Some(ref ch_ua) = self.sec_ch_ua {
                emit("sec-ch-ua", ch_ua.as_str());
            }
            if let Some(ref ch_mobile) = self.sec_ch_ua_mobile {
                emit("sec-ch-ua-mobile", ch_mobile.as_str());
            }
            if let Some(ref ch_platform) = self.sec_ch_ua_platform {
                emit("sec-ch-ua-platform", ch_platform.as_str());
            }
        }
        emit("user-agent", self.user_agent.as_str());
        emit("accept-language", self.accept_language.as_str());
    }

    /// Zero-allocation fast path emitting full document navigation headers in
    /// exact canonical browser order without duplicates.
    ///
    /// For Chromium families (Chrome, Edge, Opera), emits the exact 12-header
    /// [`CHROME_NAVIGATION_HEADER_ORDER`]: `sec-ch-ua`, `sec-ch-ua-mobile`,
    /// `sec-ch-ua-platform`, `upgrade-insecure-requests`, `user-agent`,
    /// `accept`, `sec-fetch-site`, `sec-fetch-mode`, `sec-fetch-user`,
    /// `sec-fetch-dest`, `accept-encoding`, `accept-language`.
    /// For Firefox and Safari, emits their native navigation order with zero
    /// `sec-ch-ua*` client-hint leakage.
    #[inline]
    pub fn apply_navigation_headers<'a, F>(&'a self, mut emit: F)
    where
        F: FnMut(&'static str, &'a str),
    {
        match self.family {
            BrowserFamily::Firefox => {
                emit("user-agent", self.user_agent.as_str());
                emit("accept", FIREFOX_NAVIGATION_ACCEPT);
                emit("accept-language", self.accept_language.as_str());
                emit("accept-encoding", CHROME_ACCEPT_ENCODING);
                emit("upgrade-insecure-requests", "1");
                emit("sec-fetch-dest", "document");
                emit("sec-fetch-mode", "navigate");
                emit("sec-fetch-site", "none");
                emit("sec-fetch-user", "?1");
            }
            BrowserFamily::Safari => {
                emit("sec-fetch-dest", "document");
                emit("user-agent", self.user_agent.as_str());
                emit("accept", SAFARI_NAVIGATION_ACCEPT);
                emit("sec-fetch-site", "none");
                emit("sec-fetch-mode", "navigate");
                emit("accept-language", self.accept_language.as_str());
                emit("accept-encoding", SAFARI_ACCEPT_ENCODING);
            }
            BrowserFamily::Chrome
            | BrowserFamily::Edge
            | BrowserFamily::Opera
            | BrowserFamily::Other => {
                if let Some(ref ch_ua) = self.sec_ch_ua {
                    emit("sec-ch-ua", ch_ua.as_str());
                }
                if let Some(ref ch_mobile) = self.sec_ch_ua_mobile {
                    emit("sec-ch-ua-mobile", ch_mobile.as_str());
                }
                if let Some(ref ch_platform) = self.sec_ch_ua_platform {
                    emit("sec-ch-ua-platform", ch_platform.as_str());
                }
                emit("upgrade-insecure-requests", "1");
                emit("user-agent", self.user_agent.as_str());
                emit("accept", CHROME_NAVIGATION_ACCEPT);
                emit("sec-fetch-site", "none");
                emit("sec-fetch-mode", "navigate");
                emit("sec-fetch-user", "?1");
                emit("sec-fetch-dest", "document");
                emit("accept-encoding", CHROME_ACCEPT_ENCODING);
                emit("accept-language", self.accept_language.as_str());
            }
        }
    }

    /// Apply canonical browser navigation headers into a [`HeaderMap`] without
    /// duplicating existing caller headers (e.g. an explicit `Accept` override)
    /// and stripping `sec-ch-ua*` headers for non-Chromium families.
    pub fn apply_navigation_headers_to_map(&self, headers: &mut HeaderMap) {
        if !self.family.is_chromium() {
            headers.remove(HeaderName::from_static("sec-ch-ua"));
            headers.remove(HeaderName::from_static("sec-ch-ua-mobile"));
            headers.remove(HeaderName::from_static("sec-ch-ua-platform"));
        }
        self.apply_navigation_headers(|name, value| {
            let header_name = HeaderName::from_static(name);
            if !headers.contains_key(&header_name) {
                if let Ok(header_val) = HeaderValue::from_str(value) {
                    headers.insert(header_name, header_val);
                }
            }
        });
    }

    /// Apply canonical browser navigation headers to an [`HttpRequest`],
    /// removing case-insensitive duplicates of identity headers, preserving
    /// explicit caller `Accept` overrides, and stripping `sec-ch-ua*` for
    /// non-Chromium families.
    pub fn apply_navigation_headers_to_request(&self, request: &mut HttpRequest) {
        self.apply_to_headers(&mut request.headers);
        let mut has_accept = false;
        let mut has_accept_encoding = false;
        let mut has_upgrade = false;
        let mut has_fetch_site = false;
        let mut has_fetch_mode = false;
        let mut has_fetch_user = false;
        let mut has_fetch_dest = false;
        for key in request.headers.keys() {
            if key.eq_ignore_ascii_case("accept") {
                has_accept = true;
            } else if key.eq_ignore_ascii_case("accept-encoding") {
                has_accept_encoding = true;
            } else if key.eq_ignore_ascii_case("upgrade-insecure-requests") {
                has_upgrade = true;
            } else if key.eq_ignore_ascii_case("sec-fetch-site") {
                has_fetch_site = true;
            } else if key.eq_ignore_ascii_case("sec-fetch-mode") {
                has_fetch_mode = true;
            } else if key.eq_ignore_ascii_case("sec-fetch-user") {
                has_fetch_user = true;
            } else if key.eq_ignore_ascii_case("sec-fetch-dest") {
                has_fetch_dest = true;
            }
        }
        self.apply_navigation_headers(|name, value| {
            let should_insert = match name {
                "accept" => !has_accept,
                "accept-encoding" => !has_accept_encoding,
                "upgrade-insecure-requests" => !has_upgrade,
                "sec-fetch-site" => !has_fetch_site,
                "sec-fetch-mode" => !has_fetch_mode,
                "sec-fetch-user" => !has_fetch_user,
                "sec-fetch-dest" => !has_fetch_dest,
                _ => false, // Identity headers already applied above.
            };
            if should_insert {
                request.headers.insert(name.to_owned(), value.to_owned());
            }
        });
    }

    /// Return a zero-String-allocation view of this profile's coherent headers
    /// in canonical browser wire order.
    pub fn to_header_pairs(&self) -> Vec<(&'static str, &str)> {
        let mut pairs = Vec::with_capacity(5);
        if let Some(ref ch_ua) = self.sec_ch_ua {
            pairs.push(("Sec-CH-UA", ch_ua.as_str()));
        }
        if let Some(ref ch_mobile) = self.sec_ch_ua_mobile {
            pairs.push(("Sec-CH-UA-Mobile", ch_mobile.as_str()));
        }
        if let Some(ref ch_platform) = self.sec_ch_ua_platform {
            pairs.push(("Sec-CH-UA-Platform", ch_platform.as_str()));
        }
        pairs.push(("User-Agent", self.user_agent.as_str()));
        pairs.push(("Accept-Language", self.accept_language.as_str()));
        pairs
    }

    /// Apply this profile's coherent headers to a mutable header map, removing
    /// any case-insensitive duplicates and stripping `Sec-CH-UA*` headers for
    /// non-Chromium families.
    pub fn apply_to_headers(&self, headers: &mut BTreeMap<String, String>) {
        if !headers.is_empty() {
            headers.retain(|k, _| {
                !k.eq_ignore_ascii_case("user-agent")
                    && !k.eq_ignore_ascii_case("sec-ch-ua")
                    && !k.eq_ignore_ascii_case("sec-ch-ua-platform")
                    && !k.eq_ignore_ascii_case("sec-ch-ua-mobile")
                    && !k.eq_ignore_ascii_case("accept-language")
            });
        }
        if let Some(ref ch_ua) = self.sec_ch_ua {
            headers.insert("Sec-CH-UA".to_owned(), ch_ua.clone());
        }
        if let Some(ref ch_mobile) = self.sec_ch_ua_mobile {
            headers.insert("Sec-CH-UA-Mobile".to_owned(), ch_mobile.clone());
        }
        if let Some(ref ch_platform) = self.sec_ch_ua_platform {
            headers.insert("Sec-CH-UA-Platform".to_owned(), ch_platform.clone());
        }
        headers.insert("User-Agent".to_owned(), self.user_agent.clone());
        headers.insert("Accept-Language".to_owned(), self.accept_language.clone());
    }

    /// Apply this profile's coherent headers to an [`HttpRequest`].
    pub fn apply_to_request(&self, request: &mut HttpRequest) {
        self.apply_to_headers(&mut request.headers);
    }

    /// Zero-allocation pre-flight coherence check verifying that outgoing
    /// headers match both each other and this TLS impersonation profile
    /// (family, major version, platform, mobile class, and locale).
    pub fn check_headers_zero_alloc<'a, I>(&self, headers: I) -> Result<(), CoherenceMismatch>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut ua: Option<&str> = None;
        let mut sec_ch_ua: Option<&str> = None;
        let mut sec_ch_ua_platform: Option<&str> = None;
        let mut sec_ch_ua_mobile: Option<&str> = None;
        let mut accept_language: Option<&str> = None;

        for (k, v) in headers {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                continue;
            }
            match k.len() {
                9 if sec_ch_ua.is_none() && k.eq_ignore_ascii_case("sec-ch-ua") => {
                    sec_ch_ua = Some(trimmed);
                }
                10 if ua.is_none() && k.eq_ignore_ascii_case("user-agent") => {
                    ua = Some(trimmed);
                }
                15 if accept_language.is_none() && k.eq_ignore_ascii_case("accept-language") => {
                    accept_language = Some(trimmed);
                }
                16 if sec_ch_ua_mobile.is_none() && k.eq_ignore_ascii_case("sec-ch-ua-mobile") => {
                    sec_ch_ua_mobile = Some(trimmed);
                }
                18 if sec_ch_ua_platform.is_none()
                    && k.eq_ignore_ascii_case("sec-ch-ua-platform") =>
                {
                    sec_ch_ua_platform = Some(trimmed);
                }
                _ => {}
            }
        }

        // 1. Non-Chromium client-hint leak check.
        if !self.family.is_chromium()
            && (sec_ch_ua.is_some() || sec_ch_ua_platform.is_some() || sec_ch_ua_mobile.is_some())
        {
            return Err(CoherenceMismatch::SecChUaOnNonChromium);
        }

        // Fast path: when all present identity headers match this profile's own
        // strings verbatim, skip redundant UA/Sec-CH-UA/locale parsing completely.
        let ua_exact = ua.is_some_and(|v| v == self.user_agent);
        let ch_ua_exact = match (sec_ch_ua, self.sec_ch_ua.as_deref()) {
            (Some(v), Some(p)) => v == p,
            (None, _) => true,
            _ => false,
        };
        let ch_plat_exact = match (sec_ch_ua_platform, self.sec_ch_ua_platform.as_deref()) {
            (Some(v), Some(p)) => v == p,
            (None, _) => true,
            _ => false,
        };
        let ch_mob_exact = match (sec_ch_ua_mobile, self.sec_ch_ua_mobile.as_deref()) {
            (Some(v), Some(p)) => v == p,
            (None, _) => true,
            _ => false,
        };
        let lang_exact = accept_language.is_none_or(|v| v == self.accept_language);
        if ua_exact && ch_ua_exact && ch_plat_exact && ch_mob_exact && lang_exact {
            return Ok(());
        }

        // 2. Single-pass UA family / major / platform / mobile checks against TLS profile.
        let mut ua_platform_cached: Option<Option<&'static str>> = None;
        if let Some(ua_val) = ua {
            if !ua_exact {
                if let Some(ua_family) = BrowserFamily::from_user_agent(ua_val) {
                    if self.family != BrowserFamily::Other && ua_family != self.family {
                        return Err(CoherenceMismatch::TlsFamilyMismatch);
                    }
                }
                if let Some(expected_major) = self.major_version {
                    if let Some(ua_major) = extract_ua_major_for_family(ua_val, self.family) {
                        if ua_major != expected_major {
                            return Err(CoherenceMismatch::TlsVersionMismatch);
                        }
                    }
                }
                let ua_plat = infer_ua_platform(ua_val);
                ua_platform_cached = Some(ua_plat);
                if let Some(ua_platform) = ua_plat {
                    if !ua_platform.eq_ignore_ascii_case(&self.platform.platform) {
                        return Err(CoherenceMismatch::TlsPlatformMismatch);
                    }
                }
            }
        }

        // 3. TLS major version vs Sec-CH-UA brands (even when UA is omitted).
        if !ch_ua_exact {
            if let (Some(ch_ua), Some(expected_major)) = (sec_ch_ua, self.major_version) {
                if self.family.is_chromium() {
                    let mut matched = false;
                    let mut mismatched = false;
                    for_each_sec_ch_ua_brand(ch_ua, |brand, ver| {
                        let is_primary = match self.family {
                            BrowserFamily::Edge => brand.eq_ignore_ascii_case("Microsoft Edge"),
                            BrowserFamily::Opera => brand.eq_ignore_ascii_case("Opera"),
                            _ => {
                                brand.eq_ignore_ascii_case("Chromium")
                                    || brand.eq_ignore_ascii_case("Google Chrome")
                            }
                        };
                        if is_primary {
                            if parse_u32_ascii(major_part(ver)) == Some(expected_major) {
                                matched = true;
                            } else {
                                mismatched = true;
                            }
                        }
                    });
                    if mismatched || !matched {
                        return Err(CoherenceMismatch::TlsVersionMismatch);
                    }
                }
            }
        }

        if !ch_plat_exact {
            if let Some(ch_platform) = sec_ch_ua_platform {
                if !unquote_sf_string(ch_platform).eq_ignore_ascii_case(&self.platform.platform) {
                    return Err(CoherenceMismatch::TlsPlatformMismatch);
                }
            }
        }

        // 4. Full mutual header coherence check (zero-alloc).
        let _ = ua_platform_cached;
        check_extracted_headers_zero_alloc(
            ua,
            sec_ch_ua,
            sec_ch_ua_platform,
            sec_ch_ua_mobile,
            accept_language,
            if accept_language.is_some() {
                Some(self.platform.locale.as_str())
            } else {
                None
            },
            Some(self.platform.mobile),
        )
    }

    /// Zero-allocation pre-flight coherence check on an [`HttpRequest`].
    pub fn check_request_zero_alloc(&self, request: &HttpRequest) -> Result<(), CoherenceMismatch> {
        self.check_headers_zero_alloc(
            request
                .headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
        )
    }

    /// Full structured coherence report validating an [`HttpRequest`] against
    /// both mutual header rules and this TLS profile.
    pub fn validate_request(&self, request: &HttpRequest) -> HeaderCoherenceReport {
        let has_accept_lang = request
            .headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("accept-language"));
        let mut report = validate_request_coherence(
            request,
            has_accept_lang.then_some(self.platform.locale.as_str()),
            Some(self.platform.mobile),
        );
        if let Err(mismatch) = self.check_request_zero_alloc(request) {
            let code = mismatch.code();
            if !report.has_issue(code) {
                report.issues.push(HeaderCoherenceIssue {
                    code: code.to_owned(),
                    message: format!(
                        "request headers contradict bound TLS profile '{}' ({code})",
                        self.impersonate_profile
                    ),
                });
                report.ok = false;
            }
        }
        report
    }
}

/// Zero-allocation header coherence check mirroring [`validate_header_coherence`].
/// Returns `Ok(())` when coherent or the first detected [`CoherenceMismatch`].
pub fn check_header_coherence_zero_alloc<'a, I>(
    headers: I,
    expected_locale: Option<&str>,
    expected_mobile: Option<bool>,
) -> Result<(), CoherenceMismatch>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut ua: Option<&str> = None;
    let mut sec_ch_ua: Option<&str> = None;
    let mut sec_ch_ua_platform: Option<&str> = None;
    let mut sec_ch_ua_mobile: Option<&str> = None;
    let mut accept_language: Option<&str> = None;

    for (k, v) in headers {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            continue;
        }
        if ua.is_none() && k.eq_ignore_ascii_case("user-agent") {
            ua = Some(trimmed);
        } else if sec_ch_ua.is_none() && k.eq_ignore_ascii_case("sec-ch-ua") {
            sec_ch_ua = Some(trimmed);
        } else if sec_ch_ua_platform.is_none() && k.eq_ignore_ascii_case("sec-ch-ua-platform") {
            sec_ch_ua_platform = Some(trimmed);
        } else if sec_ch_ua_mobile.is_none() && k.eq_ignore_ascii_case("sec-ch-ua-mobile") {
            sec_ch_ua_mobile = Some(trimmed);
        } else if accept_language.is_none() && k.eq_ignore_ascii_case("accept-language") {
            accept_language = Some(trimmed);
        }
    }

    check_extracted_headers_zero_alloc(
        ua,
        sec_ch_ua,
        sec_ch_ua_platform,
        sec_ch_ua_mobile,
        accept_language,
        expected_locale,
        expected_mobile,
    )
}

fn check_extracted_headers_zero_alloc(
    ua: Option<&str>,
    sec_ch_ua: Option<&str>,
    sec_ch_ua_platform: Option<&str>,
    sec_ch_ua_mobile: Option<&str>,
    accept_language: Option<&str>,
    expected_locale: Option<&str>,
    expected_mobile: Option<bool>,
) -> Result<(), CoherenceMismatch> {
    if let Some(ua_val) = ua {
        let is_non_chromium = is_non_chromium_browser_ua(ua_val);

        if is_non_chromium {
            if sec_ch_ua.is_some() || sec_ch_ua_platform.is_some() || sec_ch_ua_mobile.is_some() {
                return Err(CoherenceMismatch::SecChUaOnNonChromium);
            }
        } else if let Some(ch_ua) = sec_ch_ua {
            let chrome_major = parse_ua_token_major(ua_val, "Chrome/");
            let edge_major = parse_ua_token_major(ua_val, "Edg/")
                .or_else(|| parse_ua_token_major(ua_val, "EdgA/"));
            if chrome_major.is_some() || edge_major.is_some() {
                let mut chromium_brand_matches = false;
                let mut chromium_brand_mismatches = false;
                let mut edge_matches = false;
                for_each_sec_ch_ua_brand(ch_ua, |brand, ver| {
                    let maj = major_part(ver);
                    if let Some(cm) = chrome_major {
                        if brand.eq_ignore_ascii_case("Chromium")
                            || brand.eq_ignore_ascii_case("Google Chrome")
                        {
                            if maj == cm {
                                chromium_brand_matches = true;
                            } else {
                                chromium_brand_mismatches = true;
                            }
                        }
                    }
                    if let Some(em) = edge_major {
                        if brand.eq_ignore_ascii_case("Microsoft Edge") && maj == em {
                            edge_matches = true;
                        }
                    }
                });
                if chrome_major.is_some() && (chromium_brand_mismatches || !chromium_brand_matches)
                {
                    return Err(CoherenceMismatch::SecChUaVersionMismatch);
                }
                if edge_major.is_some() && !edge_matches {
                    return Err(CoherenceMismatch::SecChUaEdgeVersionMismatch);
                }
            }
        }

        if let (Some(ch_platform), Some(ua_platform)) =
            (sec_ch_ua_platform, infer_ua_platform(ua_val))
        {
            if !unquote_sf_string(ch_platform).eq_ignore_ascii_case(ua_platform) {
                return Err(CoherenceMismatch::SecChUaPlatformMismatch);
            }
        }

        let ua_mobile = infer_ua_mobile(ua_val);
        if let Some(ch_mobile) = sec_ch_ua_mobile {
            match parse_sf_bool(ch_mobile) {
                Some(hint_mobile) => {
                    if hint_mobile != ua_mobile {
                        return Err(CoherenceMismatch::SecChUaMobileUaMismatch);
                    }
                    if let Some(exp_mobile) = expected_mobile {
                        if hint_mobile != exp_mobile {
                            return Err(CoherenceMismatch::SecChUaMobileViewportMismatch);
                        }
                    }
                }
                None => return Err(CoherenceMismatch::SecChUaMobileInvalid),
            }
        }
        if let Some(exp_mobile) = expected_mobile {
            if ua_mobile != exp_mobile {
                return Err(CoherenceMismatch::UaMobileViewportMismatch);
            }
        }
    } else if let Some(ch_mobile) = sec_ch_ua_mobile {
        if parse_sf_bool(ch_mobile).is_none() {
            return Err(CoherenceMismatch::SecChUaMobileInvalid);
        }
    }

    if let Some(expected_loc) = expected_locale.map(str::trim).filter(|s| !s.is_empty()) {
        let (exp_lang, exp_region) = split_locale_tag(expected_loc);
        match accept_language {
            None => return Err(CoherenceMismatch::AcceptLanguageMissing),
            Some(al_val) => {
                let first_tag = primary_locale_from_accept_language(al_val).unwrap_or("");
                let (al_lang, al_region) = split_locale_tag(first_tag);
                if al_lang.is_empty() || !al_lang.eq_ignore_ascii_case(exp_lang) {
                    return Err(CoherenceMismatch::AcceptLanguageLocaleMismatch);
                } else if let (Some(er), Some(ar)) = (exp_region, al_region) {
                    if !er.eq_ignore_ascii_case(ar) {
                        return Err(CoherenceMismatch::AcceptLanguageRegionMismatch);
                    }
                }
            }
        }
    }

    Ok(())
}

/// Validate mutual coherence of `User-Agent`, `Sec-CH-UA*`, and `Accept-Language`
/// headers, optionally anchored to an expected BCP 47 `expected_locale` (e.g.
/// `"ja-JP"`, `"en-GB"`) and `expected_mobile` viewport/device class.
pub fn validate_header_coherence(
    headers: &[(String, String)],
    expected_locale: Option<&str>,
    expected_mobile: Option<bool>,
) -> HeaderCoherenceReport {
    validate_header_coherence_iter(
        headers.iter().map(|(k, v)| (k.as_str(), v.as_str())),
        expected_locale,
        expected_mobile,
    )
}

fn validate_header_coherence_iter<'a, I>(
    headers: I,
    expected_locale: Option<&str>,
    expected_mobile: Option<bool>,
) -> HeaderCoherenceReport
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut issues = Vec::new();
    let mut ua: Option<&str> = None;
    let mut sec_ch_ua: Option<&str> = None;
    let mut sec_ch_ua_platform: Option<&str> = None;
    let mut sec_ch_ua_mobile: Option<&str> = None;
    let mut accept_language: Option<&str> = None;

    for (k, v) in headers {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            continue;
        }
        if ua.is_none() && k.eq_ignore_ascii_case("user-agent") {
            ua = Some(trimmed);
        } else if sec_ch_ua.is_none() && k.eq_ignore_ascii_case("sec-ch-ua") {
            sec_ch_ua = Some(trimmed);
        } else if sec_ch_ua_platform.is_none() && k.eq_ignore_ascii_case("sec-ch-ua-platform") {
            sec_ch_ua_platform = Some(trimmed);
        } else if sec_ch_ua_mobile.is_none() && k.eq_ignore_ascii_case("sec-ch-ua-mobile") {
            sec_ch_ua_mobile = Some(trimmed);
        } else if accept_language.is_none() && k.eq_ignore_ascii_case("accept-language") {
            accept_language = Some(trimmed);
        }
    }

    if let Some(ua_val) = ua {
        let is_non_chromium = is_non_chromium_browser_ua(ua_val);

        // 1. Non-Chromium browsers (Firefox / Safari) must never emit Sec-CH-UA* headers.
        if is_non_chromium {
            for (hdr, val) in [
                ("sec-ch-ua", sec_ch_ua),
                ("sec-ch-ua-platform", sec_ch_ua_platform),
                ("sec-ch-ua-mobile", sec_ch_ua_mobile),
            ] {
                if let Some(v) = val {
                    issues.push(HeaderCoherenceIssue {
                        code: "sec_ch_ua_on_non_chromium".into(),
                        message: format!(
                            "non-Chromium User-Agent '{ua_val}' must not send {hdr}: '{v}'"
                        ),
                    });
                }
            }
        } else {
            // 2. Sec-CH-UA major Chrome/Chromium/Edge version must match User-Agent major version.
            if let Some(ch_ua) = sec_ch_ua {
                let chrome_major = parse_ua_token_major(ua_val, "Chrome/");
                let edge_major = parse_ua_token_major(ua_val, "Edg/")
                    .or_else(|| parse_ua_token_major(ua_val, "EdgA/"));
                if chrome_major.is_some() || edge_major.is_some() {
                    let mut chromium_brand_matches = false;
                    let mut chromium_brand_mismatches = false;
                    let mut edge_matches = false;
                    for_each_sec_ch_ua_brand(ch_ua, |brand, ver| {
                        let maj = major_part(ver);
                        if let Some(cm) = chrome_major {
                            if brand.eq_ignore_ascii_case("Chromium")
                                || brand.eq_ignore_ascii_case("Google Chrome")
                            {
                                if maj == cm {
                                    chromium_brand_matches = true;
                                } else {
                                    chromium_brand_mismatches = true;
                                }
                            }
                        }
                        if let Some(em) = edge_major {
                            if brand.eq_ignore_ascii_case("Microsoft Edge") && maj == em {
                                edge_matches = true;
                            }
                        }
                    });
                    if let Some(cm) = chrome_major {
                        if chromium_brand_mismatches || !chromium_brand_matches {
                            issues.push(HeaderCoherenceIssue {
                                code: "sec_ch_ua_version_mismatch".into(),
                                message: format!(
                                    "Sec-CH-UA '{ch_ua}' does not match User-Agent Chrome major version {cm}"
                                ),
                            });
                        }
                    }
                    if let Some(em) = edge_major {
                        if !edge_matches {
                            issues.push(HeaderCoherenceIssue {
                                code: "sec_ch_ua_edge_version_mismatch".into(),
                                message: format!(
                                    "Sec-CH-UA '{ch_ua}' does not match User-Agent Edge major version {em}"
                                ),
                            });
                        }
                    }
                }
            }
        }

        // 3. Sec-CH-UA-Platform must match OS token in User-Agent (Windows, macOS, Linux, Android).
        if let (Some(ch_platform), Some(ua_platform)) =
            (sec_ch_ua_platform, infer_ua_platform(ua_val))
        {
            let unquoted = unquote_sf_string(ch_platform);
            if !unquoted.eq_ignore_ascii_case(ua_platform) {
                issues.push(HeaderCoherenceIssue {
                    code: "sec_ch_ua_platform_mismatch".into(),
                    message: format!(
                        "Sec-CH-UA-Platform '{ch_platform}' contradicts User-Agent OS '{ua_platform}'"
                    ),
                });
            }
        }

        // 4. Sec-CH-UA-Mobile (?0 vs ?1) must match mobile vs desktop UA and viewport.
        let ua_mobile = infer_ua_mobile(ua_val);
        if let Some(ch_mobile) = sec_ch_ua_mobile {
            match parse_sf_bool(ch_mobile) {
                Some(hint_mobile) => {
                    if hint_mobile != ua_mobile {
                        issues.push(HeaderCoherenceIssue {
                            code: "sec_ch_ua_mobile_ua_mismatch".into(),
                            message: format!(
                                "Sec-CH-UA-Mobile '{ch_mobile}' contradicts {} User-Agent",
                                if ua_mobile { "mobile" } else { "desktop" }
                            ),
                        });
                    }
                    if let Some(exp_mobile) = expected_mobile {
                        if hint_mobile != exp_mobile {
                            issues.push(HeaderCoherenceIssue {
                                code: "sec_ch_ua_mobile_viewport_mismatch".into(),
                                message: format!(
                                    "Sec-CH-UA-Mobile '{ch_mobile}' contradicts expected {} viewport/persona",
                                    if exp_mobile { "mobile" } else { "desktop" }
                                ),
                            });
                        }
                    }
                }
                None => {
                    issues.push(HeaderCoherenceIssue {
                        code: "sec_ch_ua_mobile_invalid".into(),
                        message: format!(
                            "Sec-CH-UA-Mobile must be '?0' or '?1', got '{ch_mobile}'"
                        ),
                    });
                }
            }
        }
        if let Some(exp_mobile) = expected_mobile {
            if ua_mobile != exp_mobile {
                issues.push(HeaderCoherenceIssue {
                    code: "ua_mobile_viewport_mismatch".into(),
                    message: format!(
                        "{} User-Agent contradicts expected {} viewport/persona",
                        if ua_mobile { "mobile" } else { "desktop" },
                        if exp_mobile { "mobile" } else { "desktop" }
                    ),
                });
            }
        }
    } else if let Some(ch_mobile) = sec_ch_ua_mobile {
        if parse_sf_bool(ch_mobile).is_none() {
            issues.push(HeaderCoherenceIssue {
                code: "sec_ch_ua_mobile_invalid".into(),
                message: format!("Sec-CH-UA-Mobile must be '?0' or '?1', got '{ch_mobile}'"),
            });
        }
    }

    // 5. Accept-Language must match expected persona/geo locale without conflicting defaults.
    if let Some(expected_loc) = expected_locale.map(str::trim).filter(|s| !s.is_empty()) {
        let (exp_lang, exp_region) = split_locale_tag(expected_loc);
        match accept_language {
            None => {
                issues.push(HeaderCoherenceIssue {
                    code: "accept_language_missing".into(),
                    message: format!(
                        "missing Accept-Language header for expected locale '{expected_loc}'"
                    ),
                });
            }
            Some(al_val) => {
                let first_tag = primary_locale_from_accept_language(al_val).unwrap_or("");
                let (al_lang, al_region) = split_locale_tag(first_tag);
                if al_lang.is_empty() || !al_lang.eq_ignore_ascii_case(exp_lang) {
                    issues.push(HeaderCoherenceIssue {
                        code: "accept_language_locale_mismatch".into(),
                        message: format!(
                            "Accept-Language '{al_val}' primary language '{al_lang}' does not match expected locale '{expected_loc}'"
                        ),
                    });
                } else if let (Some(er), Some(ar)) = (exp_region, al_region) {
                    if !er.eq_ignore_ascii_case(ar) {
                        issues.push(HeaderCoherenceIssue {
                            code: "accept_language_region_mismatch".into(),
                            message: format!(
                                "Accept-Language '{al_val}' primary region '{ar}' contradicts expected locale '{expected_loc}'"
                            ),
                        });
                    }
                }
            }
        }
    }

    HeaderCoherenceReport {
        ok: issues.is_empty(),
        issues,
    }
}

/// Convenience wrapper validating headers stored on an [`HttpRequest`].
pub fn validate_request_coherence(
    request: &HttpRequest,
    expected_locale: Option<&str>,
    expected_mobile: Option<bool>,
) -> HeaderCoherenceReport {
    validate_header_coherence_iter(
        request
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str())),
        expected_locale,
        expected_mobile,
    )
}

/// Parse the major numeric version immediately following `token` (e.g. `"Chrome/"`).
pub fn parse_ua_token_major<'a>(ua: &'a str, token: &str) -> Option<&'a str> {
    let idx = ua.find(token)?;
    let rest = &ua[idx + token.len()..];
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    (digits_len > 0).then_some(&rest[..digits_len])
}

/// Infer canonical `Sec-CH-UA-Platform` OS name (`"Windows"`, `"macOS"`, `"Linux"`,
/// `"Android"`, `"iOS"`) from a `User-Agent` string.
pub fn infer_ua_platform(ua: &str) -> Option<&'static str> {
    if ua.contains("Android") {
        Some("Android")
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        Some("iOS")
    } else if ua.contains("Windows NT") || ua.contains("Windows") {
        Some("Windows")
    } else if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        Some("macOS")
    } else if ua.contains("Linux") {
        Some("Linux")
    } else {
        None
    }
}

/// Infer whether a `User-Agent` represents a mobile device.
pub fn infer_ua_mobile(ua: &str) -> bool {
    ua.contains("Android") || ua.contains("Mobile") || ua.contains("iPhone") || ua.contains("iPad")
}

fn is_chromium_ua(ua: &str) -> bool {
    ua.contains("Chrome/")
        || ua.contains("Chromium/")
        || ua.contains("Edg/")
        || ua.contains("EdgA/")
}

fn is_non_chromium_browser_ua(ua: &str) -> bool {
    (ua.contains("Firefox/") || (ua.contains("Safari/") && ua.contains("Version/")))
        && !is_chromium_ua(ua)
}

fn for_each_sec_ch_ua_brand<F>(raw: &str, mut f: F)
where
    F: FnMut(&str, &str),
{
    for part in raw.split(',') {
        let mut segments = part.split(';');
        let Some(brand_raw) = segments.next() else {
            continue;
        };
        let brand = unquote_sf_string(brand_raw);
        if brand.is_empty() {
            continue;
        }
        for param in segments {
            let trimmed = param.trim();
            if let Some(val) = trimmed
                .strip_prefix("v=")
                .or_else(|| trimmed.strip_prefix("V="))
            {
                let version = unquote_sf_string(val);
                if !version.is_empty() {
                    f(brand, version);
                }
            }
        }
    }
}

fn unquote_sf_string(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed)
}

fn parse_sf_bool(raw: &str) -> Option<bool> {
    match raw.trim() {
        "?0" => Some(false),
        "?1" => Some(true),
        _ => None,
    }
}

fn major_part(version: &str) -> &str {
    version.trim().split('.').next().unwrap_or("")
}

fn primary_locale_from_accept_language(raw: &str) -> Option<&str> {
    let first = raw.split(',').next()?.split(';').next()?.trim();
    (!first.is_empty()).then_some(first)
}

fn split_locale_tag(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    let mut parts = trimmed.split(['-', '_']).filter(|p| !p.is_empty());
    let lang = parts.next().unwrap_or("");
    let mut region = None;
    for part in parts {
        if part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
            region = Some(part);
        }
    }
    (lang, region)
}

#[inline]
fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack.len() >= prefix.len()
        && haystack.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[inline]
fn parse_u32_ascii(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut acc: u32 = 0;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(acc)
}

fn extract_trailing_version(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    let mut i = 0;
    while i < bytes.len() && !bytes[i].is_ascii_digit() {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    (i > start)
        .then(|| parse_u32_ascii(&key[start..i]))
        .flatten()
}

fn extract_ua_major_for_family(ua: &str, family: BrowserFamily) -> Option<u32> {
    let raw = match family {
        BrowserFamily::Edge => {
            parse_ua_token_major(ua, "Edg/").or_else(|| parse_ua_token_major(ua, "EdgA/"))
        }
        BrowserFamily::Opera => parse_ua_token_major(ua, "OPR/"),
        BrowserFamily::Firefox => parse_ua_token_major(ua, "Firefox/"),
        BrowserFamily::Safari => parse_ua_token_major(ua, "Version/"),
        BrowserFamily::Chrome | BrowserFamily::Other => {
            parse_ua_token_major(ua, "Chrome/").or_else(|| parse_ua_token_major(ua, "Chromium/"))
        }
    }?;
    parse_u32_ascii(raw)
}

fn synthesize_sec_ch_ua(family: BrowserFamily, major: u32) -> String {
    match family {
        BrowserFamily::Edge => format!(
            "\"Chromium\";v=\"{major}\", \"Not:A-Brand\";v=\"24\", \"Microsoft Edge\";v=\"{major}\""
        ),
        BrowserFamily::Opera => {
            format!("\"Chromium\";v=\"{major}\", \"Not:A-Brand\";v=\"24\", \"Opera\";v=\"{major}\"")
        }
        _ => format!(
            "\"Chromium\";v=\"{major}\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"{major}\""
        ),
    }
}

fn synthesize_fallback_ua(family: BrowserFamily, major: Option<u32>) -> String {
    let maj = major.unwrap_or(149);
    match family {
        BrowserFamily::Firefox => {
            format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:{maj}.0) Gecko/20100101 Firefox/{maj}.0")
        }
        BrowserFamily::Safari => {
            format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{maj}.0 Safari/605.1.15")
        }
        BrowserFamily::Edge => {
            format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{maj}.0.0.0 Safari/537.36 Edg/{maj}.0.0.0")
        }
        BrowserFamily::Opera => {
            format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{maj}.0.0.0 Safari/537.36 OPR/{maj}.0.0.0")
        }
        BrowserFamily::Chrome | BrowserFamily::Other => {
            format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{maj}.0.0.0 Safari/537.36")
        }
    }
}

fn canonicalize_platform_name(platform: &str) -> &'static str {
    let trimmed = unquote_sf_string(platform);
    if trimmed.eq_ignore_ascii_case("windows") || trimmed.eq_ignore_ascii_case("win32") {
        "Windows"
    } else if trimmed.eq_ignore_ascii_case("macos")
        || trimmed.eq_ignore_ascii_case("mac")
        || trimmed.eq_ignore_ascii_case("darwin")
    {
        "macOS"
    } else if trimmed.eq_ignore_ascii_case("android") {
        "Android"
    } else if trimmed.eq_ignore_ascii_case("ios") {
        "iOS"
    } else {
        "Linux"
    }
}

fn infer_architecture(ua: &str, platform: &str) -> &'static str {
    if matches!(platform, "Android" | "iOS")
        || ua.contains("aarch64")
        || ua.contains("arm64")
        || ua.contains("ARM")
    {
        "arm"
    } else {
        "x86"
    }
}

fn format_accept_language_for_locale(locale: &str) -> String {
    let (lang, region) = split_locale_tag(locale);
    if lang.is_empty() {
        return "en-US,en;q=0.9".to_owned();
    }
    let is_english = lang.eq_ignore_ascii_case("en");
    match (region, is_english) {
        (Some(_), true) => format!("{locale},en;q=0.9"),
        (Some(_), false) => format!("{locale},{lang};q=0.9,en-US;q=0.8,en;q=0.7"),
        (None, true) => "en-US,en;q=0.9".to_owned(),
        (None, false) => format!("{lang},en-US;q=0.8,en;q=0.7"),
    }
}

fn rewrite_ua_for_platform(
    current_ua: &str,
    family: BrowserFamily,
    major: Option<u32>,
    platform: &str,
    mobile: bool,
) -> String {
    let maj = major.unwrap_or(149);
    let os_token = match (platform, mobile) {
        ("Android", _) => "Linux; Android 14; Pixel 8",
        ("iOS", _) => "iPhone; CPU iPhone OS 18_0 like Mac OS X",
        ("Windows", _) => "Windows NT 10.0; Win64; x64",
        ("macOS", _) => {
            if family == BrowserFamily::Firefox {
                "Macintosh; Intel Mac OS X 10.15"
            } else {
                "Macintosh; Intel Mac OS X 10_15_7"
            }
        }
        _ => "X11; Linux x86_64",
    };
    let mobile_token = if mobile { "Mobile " } else { "" };

    match family {
        BrowserFamily::Chrome => format!(
            "Mozilla/5.0 ({os_token}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{maj}.0.0.0 {mobile_token}Safari/537.36"
        ),
        BrowserFamily::Edge => {
            let edge_tok = if mobile { "EdgA" } else { "Edg" };
            format!(
                "Mozilla/5.0 ({os_token}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{maj}.0.0.0 {mobile_token}Safari/537.36 {edge_tok}/{maj}.0.0.0"
            )
        }
        BrowserFamily::Opera => format!(
            "Mozilla/5.0 ({os_token}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{maj}.0.0.0 {mobile_token}Safari/537.36 OPR/{maj}.0.0.0"
        ),
        BrowserFamily::Firefox => format!(
            "Mozilla/5.0 ({os_token}; rv:{maj}.0) Gecko/20100101 Firefox/{maj}.0"
        ),
        BrowserFamily::Safari => format!(
            "Mozilla/5.0 ({os_token}) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{maj}.0 {mobile_token}Safari/605.1.15"
        ),
        BrowserFamily::Other => current_ua.to_owned(),
    }
}

fn normalize_cookie_domain(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('.').trim_end_matches('.');
    trimmed.to_ascii_lowercase()
}

#[inline]
fn host_matches_domain_suffix(host: &str, domain: &str) -> bool {
    let host_clean = host.trim_end_matches('.');
    let domain_clean = domain.trim_start_matches('.').trim_end_matches('.');
    if domain_clean.is_empty() || host_clean.len() < domain_clean.len() {
        return false;
    }
    if host_clean.len() == domain_clean.len() {
        return host_clean.eq_ignore_ascii_case(domain_clean);
    }
    let split_idx = host_clean.len() - domain_clean.len();
    host_clean.as_bytes()[split_idx - 1] == b'.'
        && host_clean[split_idx..].eq_ignore_ascii_case(domain_clean)
}

#[inline]
fn path_matches_cookie_path(req_path: &str, cookie_path: &str) -> bool {
    if cookie_path.is_empty() || cookie_path == "/" {
        return true;
    }
    if req_path == cookie_path {
        return true;
    }
    if !req_path.starts_with(cookie_path) {
        return false;
    }
    cookie_path.ends_with('/') || req_path.as_bytes().get(cookie_path.len()) == Some(&b'/')
}

fn default_cookie_path(req_path: &str) -> &str {
    if !req_path.starts_with('/') {
        return "/";
    }
    match req_path.rfind('/') {
        Some(0) | None => "/",
        Some(idx) => &req_path[..idx],
    }
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Minimal std-only parser for RFC 1123 / IMF-fixdate cookie `Expires` values
/// (e.g. `"Wed, 21 Oct 2026 07:28:00 GMT"`).
fn parse_http_date_unix_secs(raw: &str) -> Option<u64> {
    let after_comma = raw
        .split_once(',')
        .map_or(raw.trim(), |(_, rest)| rest.trim());
    let mut parts = after_comma.split_whitespace();
    let day: i64 = parts.next()?.parse().ok()?;
    let month: i64 = match parts.next()? {
        m if m.eq_ignore_ascii_case("jan") => 1,
        m if m.eq_ignore_ascii_case("feb") => 2,
        m if m.eq_ignore_ascii_case("mar") => 3,
        m if m.eq_ignore_ascii_case("apr") => 4,
        m if m.eq_ignore_ascii_case("may") => 5,
        m if m.eq_ignore_ascii_case("jun") => 6,
        m if m.eq_ignore_ascii_case("jul") => 7,
        m if m.eq_ignore_ascii_case("aug") => 8,
        m if m.eq_ignore_ascii_case("sep") => 9,
        m if m.eq_ignore_ascii_case("oct") => 10,
        m if m.eq_ignore_ascii_case("nov") => 11,
        m if m.eq_ignore_ascii_case("dec") => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    let time_str = parts.next()?;
    let mut tparts = time_str.split(':');
    let hour: i64 = tparts.next()?.parse().ok()?;
    let min: i64 = tparts.next()?.parse().ok()?;
    let sec: i64 = tparts.next()?.parse().ok()?;
    if !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
        || year < 1970
    {
        return None;
    }
    // Howard Hinnant civil-from-days inverse algorithm (days since 1970-01-01).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_adj = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total = days
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + min * 60 + sec)?;
    u64::try_from(total).ok()
}
