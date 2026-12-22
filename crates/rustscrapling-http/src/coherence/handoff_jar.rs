//! Cookies and clearances handed from a browser to the HTTP client.

use super::*;

/// Browser-earned cookie stored in [`SessionHandoffJar`] for replay on the fast
/// `wreq` HTTP tier.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct HandoffCookie {
    pub name: String,
    pub value: String,
    /// Normalized lowercase domain without leading dot (e.g. `"example.com"`).
    pub domain: String,
    /// True when the cookie applies to subdomains (`Domain=.example.com`),
    /// false for host-only cookies.
    pub include_subdomains: bool,
    /// Cookie path prefix (default `"/"`).
    pub path: String,
    /// Only transmit over `https://`.
    pub secure: bool,
    /// Tracked for browser/JS fidelity; still transmitted in HTTP `Cookie:` headers.
    pub http_only: bool,
    /// Optional expiry as Unix epoch seconds (`None` = session cookie, bounded by origin TTL).
    pub expires_unix_secs: Option<u64>,
}

impl HandoffCookie {
    /// Construct a host-only session cookie for `domain` with `path = "/"`.
    pub fn new(
        name: impl Into<String>,
        value: impl Into<String>,
        domain: impl Into<String>,
    ) -> Self {
        let raw_domain = domain.into();
        let trimmed = raw_domain.trim();
        let has_leading_dot = trimmed.starts_with('.');
        let normalized = normalize_cookie_domain(trimmed);
        Self {
            name: name.into(),
            value: value.into(),
            domain: normalized,
            include_subdomains: has_leading_dot,
            path: "/".to_owned(),
            secure: false,
            http_only: false,
            expires_unix_secs: None,
        }
    }

    pub fn with_subdomains(mut self, include_subdomains: bool) -> Self {
        self.include_subdomains = include_subdomains;
        self
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        let raw = path.into();
        self.path = if raw.starts_with('/') {
            raw
        } else {
            "/".to_owned()
        };
        self
    }

    pub fn with_secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    pub fn with_http_only(mut self, http_only: bool) -> Self {
        self.http_only = http_only;
        self
    }

    pub fn with_expires_unix_secs(mut self, expires_unix_secs: u64) -> Self {
        self.expires_unix_secs = Some(expires_unix_secs);
        self
    }

    pub fn with_max_age(mut self, max_age: Duration) -> Self {
        let now = current_unix_secs();
        self.expires_unix_secs = Some(now.saturating_add(max_age.as_secs()));
        self
    }

    /// Parse an HTTP `Set-Cookie` header value scoped to `request_url`.
    pub fn parse_set_cookie(header: &str, request_url: &Url) -> Option<Self> {
        Self::parse_set_cookie_at(header, request_url, current_unix_secs())
    }

    /// Parse an HTTP `Set-Cookie` header value using an explicit `now_unix_secs` clock.
    pub fn parse_set_cookie_at(
        header: &str,
        request_url: &Url,
        now_unix_secs: u64,
    ) -> Option<Self> {
        let mut parts = header.split(';');
        let pair = parts.next()?.trim();
        let (name_raw, value_raw) = pair.split_once('=')?;
        let name = name_raw.trim();
        if name.is_empty() {
            return None;
        }
        let value = value_raw.trim();
        let req_host = normalize_cookie_domain(request_url.host_str()?);
        if req_host.is_empty() {
            return None;
        }

        let mut domain = req_host.clone();
        let mut include_subdomains = false;
        let mut path = default_cookie_path(request_url.path()).to_owned();
        let mut secure = false;
        let mut http_only = false;
        let mut expires_unix_secs = None;
        let mut has_max_age = false;

        for attr in parts {
            let trimmed = attr.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.eq_ignore_ascii_case("secure") {
                secure = true;
            } else if trimmed.eq_ignore_ascii_case("httponly") {
                http_only = true;
            } else if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("domain") {
                    let dom = normalize_cookie_domain(val);
                    if !dom.is_empty() && host_matches_domain_suffix(&req_host, &dom) {
                        domain = dom;
                        include_subdomains = true;
                    }
                } else if key.eq_ignore_ascii_case("path") {
                    if val.starts_with('/') {
                        path = val.to_owned();
                    }
                } else if key.eq_ignore_ascii_case("max-age") {
                    if let Ok(secs) = val.parse::<i64>() {
                        has_max_age = true;
                        expires_unix_secs = Some(if secs <= 0 {
                            0
                        } else {
                            now_unix_secs.saturating_add(secs as u64)
                        });
                    }
                } else if key.eq_ignore_ascii_case("expires") && !has_max_age {
                    if let Some(ts) = parse_http_date_unix_secs(val) {
                        expires_unix_secs = Some(ts);
                    }
                }
            }
        }

        Some(Self {
            name: name.to_owned(),
            value: value.to_owned(),
            domain,
            include_subdomains,
            path,
            secure,
            http_only,
            expires_unix_secs,
        })
    }

    /// Whether this cookie has expired as of `now_unix_secs`.
    #[inline]
    pub fn is_expired(&self, now_unix_secs: u64) -> bool {
        self.expires_unix_secs
            .is_some_and(|exp| now_unix_secs >= exp)
    }

    /// Zero-allocation RFC 6265 match check against a request's scheme, host,
    /// path, and current Unix timestamp.
    #[inline]
    pub fn matches_request(
        &self,
        https: bool,
        host: &str,
        req_path: &str,
        now_unix_secs: u64,
    ) -> bool {
        if self.is_expired(now_unix_secs) {
            return false;
        }
        if self.secure && !https {
            return false;
        }
        let domain_ok = if self.include_subdomains {
            host_matches_domain_suffix(host, &self.domain)
        } else {
            host.eq_ignore_ascii_case(&self.domain)
        };
        if !domain_ok {
            return false;
        }
        path_matches_cookie_path(req_path, &self.path)
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct OriginKey {
    https: bool,
    host: String,
    port: u16,
}

pub(super) trait OriginLookup {
    fn key_parts(&self) -> (bool, &str, u16);
}

impl OriginLookup for OriginKey {
    #[inline]
    fn key_parts(&self) -> (bool, &str, u16) {
        (self.https, self.host.as_str(), self.port)
    }
}

struct OriginKeyRef<'a> {
    https: bool,
    host: &'a str,
    port: u16,
}

impl OriginLookup for OriginKeyRef<'_> {
    #[inline]
    fn key_parts(&self) -> (bool, &str, u16) {
        (self.https, self.host, self.port)
    }
}

impl PartialEq for dyn OriginLookup + '_ {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        let (a_https, a_host, a_port) = self.key_parts();
        let (b_https, b_host, b_port) = other.key_parts();
        a_https == b_https && a_port == b_port && a_host.eq_ignore_ascii_case(b_host)
    }
}

impl Eq for dyn OriginLookup + '_ {}

impl Hash for dyn OriginLookup + '_ {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let (https, host, port) = self.key_parts();
        https.hash(state);
        port.hash(state);
        if host.bytes().all(|b| !b.is_ascii_uppercase()) {
            state.write(host.as_bytes());
        } else {
            for b in host.bytes() {
                state.write_u8(b.to_ascii_lowercase());
            }
        }
        state.write_u8(0xff);
    }
}

impl Hash for OriginKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self as &dyn OriginLookup).hash(state);
    }
}

impl<'a> Borrow<dyn OriginLookup + 'a> for OriginKey {
    #[inline]
    fn borrow(&self) -> &(dyn OriginLookup + 'a) {
        self
    }
}

struct OriginEntry {
    profile: CoherentFingerprintProfile,
    /// Cookies pre-sorted by descending `path.len()` (RFC 6265 §5.4).
    cookies: Vec<HandoffCookie>,
    stored_at: Instant,
    ttl: Duration,
    seq: u64,
    /// True when every cookie in `cookies` has `cookie.domain == key.host`,
    /// allowing exact-origin lookups to skip per-cookie domain checks.
    all_cookies_match_key_host: bool,
}

impl OriginEntry {
    #[inline]
    fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.stored_at) >= self.ttl
    }

    #[inline]
    fn remaining_ttl(&self, now: Instant) -> Duration {
        self.ttl
            .saturating_sub(now.saturating_duration_since(self.stored_at))
    }

    #[inline]
    fn has_subdomain_cookies(&self) -> bool {
        self.cookies.iter().any(|c| c.include_subdomains)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedOriginEntry {
    https: bool,
    host: String,
    port: u16,
    profile: CoherentFingerprintProfile,
    cookies: Vec<HandoffCookie>,
    expires_at_unix_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSessionHandoffJar {
    schema_version: u32,
    max_origins: usize,
    max_cookies_per_origin: usize,
    default_ttl_secs: u64,
    origins: Vec<PersistedOriginEntry>,
}

struct JarInner {
    origins: HashMap<OriginKey, OriginEntry>,
    max_origins: usize,
    max_cookies_per_origin: usize,
    default_ttl: Duration,
    next_seq: u64,
    /// Bit `k` (`1 <= k < 32`) is set iff at least one entry in `origins` whose
    /// host has `k` dots contains an `include_subdomains` cookie. Enables an
    /// O(1) skip of ancestor-domain HashMap probes on the hot lookup path.
    subdomain_dot_mask: u32,
}

#[inline]
fn count_dots(host: &str) -> usize {
    host.bytes().filter(|&b| b == b'.').count()
}

#[inline]
fn host_dot_bit(host: &str) -> u32 {
    let dots = count_dots(host);
    if (1..32).contains(&dots) {
        1u32 << dots
    } else {
        0
    }
}

fn recompute_subdomain_dot_mask(origins: &HashMap<OriginKey, OriginEntry>) -> u32 {
    let mut mask = 0u32;
    for (key, entry) in origins {
        if entry.has_subdomain_cookies() {
            mask |= host_dot_bit(&key.host);
        }
    }
    mask
}

/// Lightweight, bounded, zero-allocation-lookup session jar binding
/// browser-earned cookies and a [`CoherentFingerprintProfile`] per origin.
///
/// Once Native Chrome clears a WAF/Cloudflare gate on page 1, storing its
/// cookies and profile here allows pages 2..N on the same origin to replay
/// directly on the fast `wreq` HTTP tier with identical fingerprint + cookies.
#[derive(Clone)]
pub struct SessionHandoffJar {
    inner: Arc<RwLock<JarInner>>,
}

impl Default for SessionHandoffJar {
    fn default() -> Self {
        Self::new(256, 64, Duration::from_secs(1800))
    }
}

impl fmt::Debug for SessionHandoffJar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.len();
        f.debug_struct("SessionHandoffJar")
            .field("active_entries", &count)
            .finish()
    }
}

impl SessionHandoffJar {
    /// Create a bounded `SessionHandoffJar`.
    pub fn new(max_origins: usize, max_cookies_per_origin: usize, default_ttl: Duration) -> Self {
        Self {
            inner: Arc::new(RwLock::new(JarInner {
                origins: HashMap::new(),
                max_origins: max_origins.max(1),
                max_cookies_per_origin: max_cookies_per_origin.max(1),
                default_ttl,
                next_seq: 0,
                subdomain_dot_mask: 0,
            })),
        }
    }

    /// Store (or refresh) a browser-earned session for `origin_url`.
    pub fn store_session(
        &self,
        origin_url: &str,
        profile: CoherentFingerprintProfile,
        cookies: Vec<HandoffCookie>,
        ttl: Option<Duration>,
    ) -> Result<(), HttpError> {
        self.store_session_at(origin_url, profile, cookies, ttl, Instant::now())
    }

    /// Store (or refresh) a browser-earned session using an explicit `Instant` clock.
    pub fn store_session_at(
        &self,
        origin_url: &str,
        profile: CoherentFingerprintProfile,
        cookies: Vec<HandoffCookie>,
        ttl: Option<Duration>,
        now: Instant,
    ) -> Result<(), HttpError> {
        let parsed = Url::parse(origin_url)
            .map_err(|_| HttpError::new(ErrorKind::InvalidRequest, "invalid handoff origin URL"))?;
        let key = origin_key_from_url(&parsed)?;

        let mut inner = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let effective_ttl = ttl.unwrap_or(inner.default_ttl);
        let max_cookies = inner.max_cookies_per_origin;

        // Partition & deduplicate cookies:
        // - Host-scoped cookies (and cookies whose domain equals `key.host`) stay
        //   under `key`.
        // - Subdomain-wide cookies whose domain is a parent of `key.host` (e.g.
        //   `Domain=.shop.test` earned on `www.shop.test`) are stored under the
        //   parent `OriginKey` so sibling subdomains (`api.shop.test`) find them
        //   via zero-alloc ancestor lookup without duplicating them on `www.shop.test`.
        let mut exact_cookies: Vec<HandoffCookie> =
            Vec::with_capacity(cookies.len().min(max_cookies));
        let mut parent_buckets: BTreeMap<String, Vec<HandoffCookie>> = BTreeMap::new();

        for mut cookie in cookies {
            cookie.domain = normalize_cookie_domain(&cookie.domain);
            if cookie.domain.is_empty() {
                cookie.domain = key.host.clone();
            }
            if !host_matches_domain_suffix(&key.host, &cookie.domain) {
                continue;
            }
            if !cookie.path.starts_with('/') {
                cookie.path = "/".to_owned();
            }
            if cookie.include_subdomains
                && !cookie.domain.eq_ignore_ascii_case(&key.host)
                && cookie.domain.contains('.')
            {
                let bucket = parent_buckets.entry(cookie.domain.clone()).or_default();
                upsert_bounded_cookie(bucket, cookie, max_cookies);
            } else {
                upsert_bounded_cookie(&mut exact_cookies, cookie, max_cookies);
            }
        }

        // Pre-sort longest-path-first (RFC 6265 §5.4) so single-origin lookups
        // format directly into `out` without per-request sorting.
        exact_cookies.sort_by_key(|a| std::cmp::Reverse(a.path.len()));

        // Insert exact origin entry.
        insert_origin_entry(
            &mut inner,
            key.clone(),
            profile.clone(),
            exact_cookies,
            now,
            effective_ttl,
        );

        // Merge parent-domain subdomain cookies under their ancestor OriginKey.
        for (parent_host, mut parent_cookies) in parent_buckets {
            let parent_key = OriginKey {
                https: key.https,
                host: parent_host,
                port: key.port,
            };
            if let Some(existing) = inner.origins.get_mut(&parent_key) {
                if existing.is_expired(now) {
                    existing.cookies.clear();
                }
                existing.profile = profile.clone();
                existing.stored_at = now;
                existing.ttl = effective_ttl;
                for c in parent_cookies {
                    upsert_bounded_cookie(&mut existing.cookies, c, max_cookies);
                }
                existing
                    .cookies
                    .sort_by_key(|a| std::cmp::Reverse(a.path.len()));
                existing.all_cookies_match_key_host = existing
                    .cookies
                    .iter()
                    .all(|c| c.domain.eq_ignore_ascii_case(&parent_key.host));
                if existing.has_subdomain_cookies() {
                    inner.subdomain_dot_mask |= host_dot_bit(&parent_key.host);
                }
            } else {
                parent_cookies.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
                insert_origin_entry(
                    &mut inner,
                    parent_key,
                    profile.clone(),
                    parent_cookies,
                    now,
                    effective_ttl,
                );
            }
        }
        Ok(())
    }

    /// Ingest browser-earned cookies (e.g. exported from Native Chrome / CDP
    /// after clearing a WAF challenge) for `origin_url` into this handoff jar
    /// for seamless replay on the fast `wreq` HTTP tier.
    ///
    /// Defaults `profile` to [`CoherentFingerprintProfile::chrome_default`]
    /// when `None`, filters out empty names, already-expired cookies, and
    /// cross-domain cookies that do not match `origin_url`, and returns the
    /// number of accepted cookies stored.
    pub fn ingest_browser_cookies<I>(
        &self,
        origin_url: &str,
        profile: Option<CoherentFingerprintProfile>,
        cookies: I,
        ttl: Option<Duration>,
    ) -> Result<usize, HttpError>
    where
        I: IntoIterator<Item = HandoffCookie>,
    {
        self.ingest_browser_cookies_at(
            origin_url,
            profile,
            cookies,
            ttl,
            Instant::now(),
            current_unix_secs(),
        )
    }

    /// Deterministic-clock version of [`Self::ingest_browser_cookies`].
    pub fn ingest_browser_cookies_at<I>(
        &self,
        origin_url: &str,
        profile: Option<CoherentFingerprintProfile>,
        cookies: I,
        ttl: Option<Duration>,
        now: Instant,
        now_unix_secs: u64,
    ) -> Result<usize, HttpError>
    where
        I: IntoIterator<Item = HandoffCookie>,
    {
        let parsed = Url::parse(origin_url)
            .map_err(|_| HttpError::new(ErrorKind::InvalidRequest, "invalid handoff origin URL"))?;
        let key = origin_key_from_url(&parsed)?;

        let iter = cookies.into_iter();
        let (lower, _) = iter.size_hint();
        let mut accepted = Vec::with_capacity(lower);
        for mut cookie in iter {
            let name_trimmed = cookie.name.trim();
            if name_trimmed.is_empty() || cookie.is_expired(now_unix_secs) {
                continue;
            }
            if name_trimmed.len() != cookie.name.len() {
                cookie.name = name_trimmed.to_owned();
            }
            let raw_dom = cookie.domain.trim();
            if raw_dom.starts_with('.') {
                cookie.include_subdomains = true;
            }
            let norm_dom = normalize_cookie_domain(raw_dom);
            cookie.domain = if norm_dom.is_empty() {
                key.host.clone()
            } else {
                norm_dom
            };
            if !host_matches_domain_suffix(&key.host, &cookie.domain) {
                continue;
            }
            if !cookie.path.starts_with('/') {
                cookie.path = "/".to_owned();
            }
            accepted.push(cookie);
        }

        let count = accepted.len();
        let resolved_profile = profile.unwrap_or_else(CoherentFingerprintProfile::chrome_default);
        self.store_session_at(origin_url, resolved_profile, accepted, ttl, now)?;
        Ok(count)
    }

    /// Parse `Set-Cookie` headers from a response for `origin_url` and store
    /// them alongside `profile`. Returns the number of parsed cookies stored.
    pub fn store_from_response(
        &self,
        origin_url: &str,
        profile: CoherentFingerprintProfile,
        response_headers: &[(String, String)],
        ttl: Option<Duration>,
    ) -> Result<usize, HttpError> {
        let parsed = Url::parse(origin_url)
            .map_err(|_| HttpError::new(ErrorKind::InvalidRequest, "invalid handoff origin URL"))?;
        let now_unix = current_unix_secs();
        let cookies: Vec<HandoffCookie> = response_headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .filter_map(|(_, v)| HandoffCookie::parse_set_cookie_at(v, &parsed, now_unix))
            .collect();
        let count = cookies.len();
        self.store_session(origin_url, profile, cookies, ttl)?;
        Ok(count)
    }

    /// Zero-allocation check for whether an active (non-expired) handoff
    /// session exists for `url` (exact origin or matching parent domain with
    /// subdomain cookies).
    pub fn has_active_session(&self, url: &Url) -> bool {
        self.has_active_session_at(url, Instant::now())
    }

    /// Deterministic-clock version of [`Self::has_active_session`] (zero-alloc).
    pub fn has_active_session_at(&self, url: &Url, now: Instant) -> bool {
        let Some((https, host, port)) = origin_parts_from_url(url) else {
            return false;
        };
        let inner = self
            .inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lookup_entry_zero_alloc(&inner, https, host, port, now).is_some()
    }

    /// Zero-allocation read-lock inspection of the active session matching `url`.
    pub fn with_handoff<R>(
        &self,
        url: &Url,
        now: Instant,
        f: impl FnOnce(&CoherentFingerprintProfile, &[HandoffCookie]) -> R,
    ) -> Option<R> {
        let (https, host, port) = origin_parts_from_url(url)?;
        let inner = self
            .inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = lookup_entry_zero_alloc(&inner, https, host, port, now)?;
        Some(f(&entry.profile, &entry.cookies))
    }

    /// Clone the active [`CoherentFingerprintProfile`] bound to `url`, if any.
    pub fn lookup_profile(&self, url: &Url) -> Option<CoherentFingerprintProfile> {
        self.with_handoff(url, Instant::now(), |profile, _| profile.clone())
    }

    /// Format all matching, non-expired cookies for `url` into `out` as an
    /// RFC 6265 `Cookie` header value (`name=value; name2=value2`), returning
    /// the number of cookies written.
    ///
    /// **Zero heap allocations** when `out` already has sufficient capacity
    /// and at most 64 cookies match.
    pub fn format_cookie_header_into(
        &self,
        url: &Url,
        now: Instant,
        now_unix_secs: u64,
        out: &mut String,
    ) -> usize {
        out.clear();
        let Some((https, host, port)) = origin_parts_from_url(url) else {
            return 0;
        };
        let req_path = url.path();
        let inner = self
            .inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        format_cookie_header_inner(&inner, https, host, port, req_path, now, now_unix_secs, out)
    }

    /// Format matching cookies for `url` into a newly allocated `String`, or
    /// `None` if no active cookies match.
    pub fn format_cookie_header(&self, url: &Url) -> Option<String> {
        let mut out = String::new();
        let count =
            self.format_cookie_header_into(url, Instant::now(), current_unix_secs(), &mut out);
        (count > 0).then_some(out)
    }

    /// Apply any active handoff session (bound [`CoherentFingerprintProfile`] +
    /// matching `Cookie` header) to `request`. Returns `Ok(true)` if a handoff
    /// session was applied, or `Ok(false)` if no active session matched.
    pub fn apply_to_request(&self, request: &mut HttpRequest) -> Result<bool, HttpError> {
        self.apply_to_request_at(request, Instant::now(), current_unix_secs())
    }

    /// Deterministic-clock version of [`Self::apply_to_request`].
    pub fn apply_to_request_at(
        &self,
        request: &mut HttpRequest,
        now: Instant,
        now_unix_secs: u64,
    ) -> Result<bool, HttpError> {
        let parsed = Url::parse(&request.url)
            .map_err(|_| HttpError::new(ErrorKind::InvalidRequest, "invalid request URL"))?;
        self.apply_to_request_with_url(request, &parsed, now, now_unix_secs)
    }

    /// Single-lock fast path applying any active handoff session for a
    /// pre-parsed [`Url`] without cloning [`CoherentFingerprintProfile`] or
    /// re-parsing the request URL.
    pub fn apply_to_request_with_url(
        &self,
        request: &mut HttpRequest,
        parsed: &Url,
        now: Instant,
        now_unix_secs: u64,
    ) -> Result<bool, HttpError> {
        let Some((https, host, port)) = origin_parts_from_url(parsed) else {
            return Ok(false);
        };
        let req_path = parsed.path();

        let inner = self
            .inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = lookup_entry_zero_alloc(&inner, https, host, port, now) else {
            return Ok(false);
        };

        entry.profile.apply_to_request(request);

        let mut cookie_buf = String::new();
        let count = format_cookie_header_inner(
            &inner,
            https,
            host,
            port,
            req_path,
            now,
            now_unix_secs,
            &mut cookie_buf,
        );
        if count > 0 {
            let existing_key = request
                .headers
                .keys()
                .find(|k| k.eq_ignore_ascii_case("cookie"))
                .cloned();
            if let Some(key) = existing_key {
                if let Some(existing_val) = request.headers.get(&key) {
                    let existing_trimmed = existing_val.trim();
                    if !existing_trimmed.is_empty() {
                        cookie_buf.push_str("; ");
                        cookie_buf.push_str(existing_trimmed);
                    }
                }
                request.headers.remove(&key);
            }
            request.headers.insert("Cookie".to_owned(), cookie_buf);
        }

        if let Err(mismatch) = entry.profile.check_request_zero_alloc(request) {
            return Err(HttpError::new(
                ErrorKind::InvalidRequest,
                format!(
                    "session handoff headers failed coherence check: {}",
                    mismatch.code()
                ),
            ));
        }

        Ok(true)
    }

    /// Remove any stored session for `origin_url`.
    pub fn invalidate_origin(&self, origin_url: &str) -> bool {
        let Ok(parsed) = Url::parse(origin_url) else {
            return false;
        };
        let Some((https, host, port)) = origin_parts_from_url(&parsed) else {
            return false;
        };
        let lookup = OriginKeyRef { https, host, port };
        let mut inner = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let removed = inner.origins.remove(&lookup as &dyn OriginLookup).is_some();
        if removed {
            inner.subdomain_dot_mask = recompute_subdomain_dot_mask(&inner.origins);
        }
        removed
    }

    /// Purge expired origin sessions and expired cookies, returning the number
    /// of origin entries removed.
    pub fn purge_expired(&self) -> usize {
        self.purge_expired_at(Instant::now(), current_unix_secs())
    }

    /// Deterministic-clock version of [`Self::purge_expired`].
    pub fn purge_expired_at(&self, now: Instant, now_unix_secs: u64) -> usize {
        let mut inner = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = inner.origins.len();
        inner.origins.retain(|_, entry| {
            if entry.is_expired(now) {
                return false;
            }
            entry.cookies.retain(|c| !c.is_expired(now_unix_secs));
            true
        });
        inner.subdomain_dot_mask = recompute_subdomain_dot_mask(&inner.origins);
        before - inner.origins.len()
    }

    /// Number of currently stored origin entries (including not-yet-purged expired ones).
    pub fn len(&self) -> usize {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .origins
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        let mut inner = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.origins.clear();
        inner.subdomain_dot_mask = 0;
    }

    /// Persist all non-expired sessions in this jar atomically to `path` with
    /// owner-only (`0600` on Unix) permissions, refusing symlinks.
    ///
    /// Designed for Human-in-the-Loop (HITL) session handoff so a user who
    /// legitimately completes verification or login in their own headed browser
    /// can reuse that authorized session across CLI invocations.
    ///
    /// Returns the number of active origins written.
    pub fn save_to_path(&self, path: &Path) -> Result<usize, HttpError> {
        self.save_to_path_at(path, Instant::now(), current_unix_secs())
    }

    /// Deterministic-clock version of [`Self::save_to_path`].
    pub fn save_to_path_at(
        &self,
        path: &Path,
        now: Instant,
        now_unix_secs: u64,
    ) -> Result<usize, HttpError> {
        let payload = {
            let inner = self
                .inner
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut origins = Vec::with_capacity(inner.origins.len());
            for (key, entry) in &inner.origins {
                let remaining = entry.remaining_ttl(now);
                if remaining.is_zero() {
                    continue;
                }
                let active_cookies: Vec<HandoffCookie> = entry
                    .cookies
                    .iter()
                    .filter(|c| !c.is_expired(now_unix_secs))
                    .cloned()
                    .collect();
                if active_cookies.is_empty() {
                    continue;
                }
                let remaining_secs = remaining.as_secs().max(1);
                origins.push(PersistedOriginEntry {
                    https: key.https,
                    host: key.host.clone(),
                    port: key.port,
                    profile: entry.profile.clone(),
                    cookies: active_cookies,
                    expires_at_unix_secs: now_unix_secs.saturating_add(remaining_secs),
                });
            }
            PersistedSessionHandoffJar {
                schema_version: SESSION_HANDOFF_JAR_SCHEMA_VERSION,
                max_origins: inner.max_origins,
                max_cookies_per_origin: inner.max_cookies_per_origin,
                default_ttl_secs: inner.default_ttl.as_secs(),
                origins,
            }
        };

        let persisted_count = payload.origins.len();
        let bytes = serde_json::to_vec(&payload).map_err(|err| {
            HttpError::new(
                ErrorKind::InvalidRequest,
                format!("serializing session handoff jar: {err}"),
            )
        })?;
        write_private_atomic(path, &bytes)?;
        Ok(persisted_count)
    }

    /// Load a previously persisted [`SessionHandoffJar`] from `path`, refusing
    /// symlinks, pruning TTL-expired origins and expired cookies, and enforcing
    /// domain-scoped cookie matching.
    pub fn load_from_path(path: &Path) -> Result<Self, HttpError> {
        Self::load_from_path_at(path, Instant::now(), current_unix_secs())
    }

    /// Deterministic-clock version of [`Self::load_from_path`].
    pub fn load_from_path_at(
        path: &Path,
        now: Instant,
        now_unix_secs: u64,
    ) -> Result<Self, HttpError> {
        let bytes = read_private_no_follow(path, MAX_PERSISTED_JAR_BYTES)?;
        let persisted: PersistedSessionHandoffJar =
            serde_json::from_slice(&bytes).map_err(|err| {
                HttpError::new(
                    ErrorKind::InvalidRequest,
                    format!("parsing session handoff jar {}: {err}", path.display()),
                )
            })?;
        if persisted.schema_version != SESSION_HANDOFF_JAR_SCHEMA_VERSION {
            return Err(HttpError::new(
                ErrorKind::InvalidRequest,
                format!(
                    "unsupported session handoff jar schema version {} (expected {})",
                    persisted.schema_version, SESSION_HANDOFF_JAR_SCHEMA_VERSION
                ),
            ));
        }

        let max_origins = persisted.max_origins.max(1);
        let max_cookies = persisted.max_cookies_per_origin.max(1);
        let default_ttl = Duration::from_secs(persisted.default_ttl_secs.max(1));
        let jar = Self::new(max_origins, max_cookies, default_ttl);

        {
            let mut inner = jar
                .inner
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for origin in persisted.origins {
                if origin.expires_at_unix_secs <= now_unix_secs {
                    continue;
                }
                let host = normalize_cookie_domain(&origin.host);
                if host.is_empty() {
                    continue;
                }
                let remaining_ttl =
                    Duration::from_secs(origin.expires_at_unix_secs - now_unix_secs);
                let mut valid_cookies = Vec::with_capacity(origin.cookies.len().min(max_cookies));
                for mut cookie in origin.cookies {
                    let trimmed_name = cookie.name.trim();
                    if trimmed_name.is_empty() || cookie.is_expired(now_unix_secs) {
                        continue;
                    }
                    if trimmed_name.len() != cookie.name.len() {
                        cookie.name = trimmed_name.to_owned();
                    }
                    cookie.domain = normalize_cookie_domain(&cookie.domain);
                    if cookie.domain.is_empty() {
                        cookie.domain = host.clone();
                    }
                    if !host_matches_domain_suffix(&host, &cookie.domain) {
                        continue;
                    }
                    if !cookie.path.starts_with('/') {
                        cookie.path = "/".to_owned();
                    }
                    upsert_bounded_cookie(&mut valid_cookies, cookie, max_cookies);
                }
                if valid_cookies.is_empty() {
                    continue;
                }
                valid_cookies.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
                let key = OriginKey {
                    https: origin.https,
                    host,
                    port: origin.port,
                };
                insert_origin_entry(
                    &mut inner,
                    key,
                    origin.profile,
                    valid_cookies,
                    now,
                    remaining_ttl,
                );
            }
        }

        Ok(jar)
    }

    /// Load a persisted jar from `path` if present, or return [`Self::default`]
    /// when `path` does not exist.
    pub fn load_or_default(path: &Path) -> Result<Self, HttpError> {
        match std::fs::symlink_metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            _ => Self::load_from_path(path),
        }
    }
}

#[cfg(unix)]
fn o_nofollow() -> i32 {
    if cfg!(any(target_os = "linux", target_os = "android")) {
        0o400000
    } else {
        0x0100
    }
}

fn refuse_symlink(path: &Path) -> Result<(), HttpError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(HttpError::new(
            ErrorKind::InvalidRequest,
            format!("refusing symlink session handoff jar {}", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(HttpError::new(
            ErrorKind::Transport,
            format!("inspecting {}: {err}", path.display()),
        )),
    }
}

fn ensure_private_parent(path: &Path) -> Result<(), HttpError> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            let existed = parent.exists();
            std::fs::create_dir_all(parent).map_err(|err| {
                HttpError::new(
                    ErrorKind::Transport,
                    format!("creating directory {}: {err}", parent.display()),
                )
            })?;
            #[cfg(unix)]
            if !existed {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn temporary_sibling(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

fn write_private_atomic(path: &Path, contents: &[u8]) -> Result<(), HttpError> {
    refuse_symlink(path)?;
    ensure_private_parent(path)?;
    let temporary = temporary_sibling(path);
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
            options.custom_flags(o_nofollow());
        }
        let mut file = options.open(&temporary).map_err(|err| {
            HttpError::new(
                ErrorKind::Transport,
                format!("creating {}: {err}", temporary.display()),
            )
        })?;
        file.write_all(contents)
            .and_then(|()| file.sync_all())
            .map_err(|err| {
                HttpError::new(
                    ErrorKind::Transport,
                    format!("writing {}: {err}", temporary.display()),
                )
            })?;
        refuse_symlink(path)?;
        std::fs::rename(&temporary, path).map_err(|err| {
            HttpError::new(
                ErrorKind::Transport,
                format!("replacing {}: {err}", path.display()),
            )
        })
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn read_private_no_follow(path: &Path, max_bytes: u64) -> Result<Vec<u8>, HttpError> {
    refuse_symlink(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(o_nofollow());
    }
    let file = options.open(path).map_err(|err| {
        HttpError::new(
            ErrorKind::Transport,
            format!("opening {}: {err}", path.display()),
        )
    })?;
    let meta = file.metadata().map_err(|err| {
        HttpError::new(
            ErrorKind::Transport,
            format!("inspecting {}: {err}", path.display()),
        )
    })?;
    if !meta.is_file() {
        return Err(HttpError::new(
            ErrorKind::InvalidRequest,
            format!("{} is not a regular file", path.display()),
        ));
    }
    let mut buf = Vec::with_capacity((meta.len().min(max_bytes)) as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|err| {
            HttpError::new(
                ErrorKind::Transport,
                format!("reading {}: {err}", path.display()),
            )
        })?;
    if buf.len() as u64 > max_bytes {
        return Err(HttpError::new(
            ErrorKind::BodyTooLarge,
            format!(
                "{} exceeds maximum size of {max_bytes} bytes",
                path.display()
            ),
        ));
    }
    Ok(buf)
}

#[inline]
fn origin_parts_from_url(url: &Url) -> Option<(bool, &str, u16)> {
    let https = match url.scheme() {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    Some((https, host, port))
}

fn origin_key_from_url(url: &Url) -> Result<OriginKey, HttpError> {
    let (https, host, port) = origin_parts_from_url(url).ok_or_else(|| {
        HttpError::new(
            ErrorKind::InvalidRequest,
            "handoff origin must be an http or https URL with a host",
        )
    })?;
    Ok(OriginKey {
        https,
        host: normalize_cookie_domain(host),
        port,
    })
}

fn upsert_bounded_cookie(
    bucket: &mut Vec<HandoffCookie>,
    cookie: HandoffCookie,
    max_cookies: usize,
) {
    if let Some(existing) = bucket.iter_mut().find(|c| {
        c.name == cookie.name
            && c.domain.eq_ignore_ascii_case(&cookie.domain)
            && c.path == cookie.path
    }) {
        *existing = cookie;
    } else {
        if bucket.len() >= max_cookies {
            bucket.remove(0);
        }
        bucket.push(cookie);
    }
}

fn insert_origin_entry(
    inner: &mut JarInner,
    key: OriginKey,
    profile: CoherentFingerprintProfile,
    cookies: Vec<HandoffCookie>,
    now: Instant,
    ttl: Duration,
) {
    let mut evicted = false;
    if !inner.origins.contains_key(&key) && inner.origins.len() >= inner.max_origins {
        let before = inner.origins.len();
        inner.origins.retain(|_, entry| !entry.is_expired(now));
        if inner.origins.len() != before {
            evicted = true;
        }
        while inner.origins.len() >= inner.max_origins {
            if let Some(oldest_key) = inner
                .origins
                .iter()
                .min_by_key(|(_, entry)| entry.seq)
                .map(|(k, _)| k.clone())
            {
                inner.origins.remove(&oldest_key);
                evicted = true;
            } else {
                break;
            }
        }
    }
    let has_sub = cookies.iter().any(|c| c.include_subdomains);
    let all_cookies_match_key_host = cookies
        .iter()
        .all(|c| c.domain.eq_ignore_ascii_case(&key.host));
    let bit = if has_sub { host_dot_bit(&key.host) } else { 0 };
    inner.next_seq = inner.next_seq.wrapping_add(1);
    let seq = inner.next_seq;
    let replaced = inner.origins.insert(
        key,
        OriginEntry {
            profile,
            cookies,
            stored_at: now,
            ttl,
            seq,
            all_cookies_match_key_host,
        },
    );
    if evicted || (replaced.is_some() && !has_sub) {
        inner.subdomain_dot_mask = recompute_subdomain_dot_mask(&inner.origins);
    } else if bit != 0 {
        inner.subdomain_dot_mask |= bit;
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn format_cookie_header_inner(
    inner: &JarInner,
    https: bool,
    host: &str,
    port: u16,
    req_path: &str,
    now: Instant,
    now_unix_secs: u64,
    out: &mut String,
) -> usize {
    // Fast path: when no subdomain cookies exist anywhere in the jar, skip
    // `count_dots(host)` entirely and probe only the exact origin key.
    if inner.subdomain_dot_mask == 0 {
        let exact = OriginKeyRef { https, host, port };
        let Some(entry) = inner.origins.get(&exact as &dyn OriginLookup) else {
            return 0;
        };
        if entry.is_expired(now) || entry.cookies.is_empty() {
            return 0;
        }
        return write_sorted_entry_cookies(
            entry,
            https,
            host,
            req_path,
            now_unix_secs,
            entry.all_cookies_match_key_host,
            out,
        );
    }

    let host_dots = count_dots(host);
    let ancestor_mask = if host_dots >= 2 {
        ((1u32 << host_dots.min(31)) - 1) & !1u32
    } else {
        0
    };
    let may_have_ancestor = (inner.subdomain_dot_mask & ancestor_mask) != 0;

    // Fast path: no ancestor domain in the jar can possibly match `host`.
    // `entry.cookies` is already pre-sorted by descending `path.len()`, so we
    // format directly into `out` with zero stack-array zeroing, zero sorting,
    // and zero Vec allocations.
    if !may_have_ancestor {
        let exact = OriginKeyRef { https, host, port };
        let Some(entry) = inner.origins.get(&exact as &dyn OriginLookup) else {
            return 0;
        };
        if entry.is_expired(now) || entry.cookies.is_empty() {
            return 0;
        }
        return write_sorted_entry_cookies(
            entry,
            https,
            host,
            req_path,
            now_unix_secs,
            entry.all_cookies_match_key_host,
            out,
        );
    }

    // General path: check exact origin and matching ancestor dot levels.
    let exact = OriginKeyRef { https, host, port };
    let exact_entry = inner
        .origins
        .get(&exact as &dyn OriginLookup)
        .filter(|e| !e.is_expired(now) && !e.cookies.is_empty());

    // Collect up to 8 ancestor entries on the stack (no heap allocation).
    let mut ancestor_entries: [Option<&OriginEntry>; 8] = [None; 8];
    let mut ancestor_count = 0usize;
    let mut suffix = host;
    let mut dots_left = host_dots;
    while let Some(dot_idx) = suffix.find('.') {
        let parent = &suffix[dot_idx + 1..];
        dots_left -= 1;
        if dots_left == 0 {
            break;
        }
        if dots_left < 32 && (inner.subdomain_dot_mask & (1u32 << dots_left)) != 0 {
            let parent_key = OriginKeyRef {
                https,
                host: parent,
                port,
            };
            if let Some(entry) = inner.origins.get(&parent_key as &dyn OriginLookup) {
                if !entry.is_expired(now)
                    && !entry.cookies.is_empty()
                    && ancestor_count < ancestor_entries.len()
                {
                    ancestor_entries[ancestor_count] = Some(entry);
                    ancestor_count += 1;
                }
            }
        }
        suffix = parent;
    }

    // Single-origin fast path even when `subdomain_dot_mask` had a bit set:
    // if only exact OR only one ancestor matched, its cookies are already sorted!
    match (exact_entry, ancestor_count) {
        (None, 0) => return 0,
        (Some(entry), 0) => {
            return write_sorted_entry_cookies(
                entry,
                https,
                host,
                req_path,
                now_unix_secs,
                entry.all_cookies_match_key_host,
                out,
            );
        }
        (None, 1) => {
            if let Some(entry) = ancestor_entries[0] {
                return write_sorted_entry_cookies(
                    entry,
                    https,
                    host,
                    req_path,
                    now_unix_secs,
                    false,
                    out,
                );
            }
            return 0;
        }
        _ => {}
    }

    // Multi-origin merge: collect matching cookie refs onto stack (zero heap alloc <= 64).
    let mut stack_buf: [Option<&HandoffCookie>; 64] = [None; 64];
    let mut stack_len: usize = 0;
    let mut overflow: Vec<&HandoffCookie> = Vec::new();

    if let Some(entry) = exact_entry {
        collect_matching_cookies(
            entry,
            https,
            host,
            req_path,
            now,
            now_unix_secs,
            &mut stack_buf,
            &mut stack_len,
            &mut overflow,
        );
    }
    for entry in ancestor_entries[..ancestor_count].iter().flatten() {
        collect_matching_cookies(
            entry,
            https,
            host,
            req_path,
            now,
            now_unix_secs,
            &mut stack_buf,
            &mut stack_len,
            &mut overflow,
        );
    }

    if stack_len == 0 {
        return 0;
    }

    if overflow.is_empty() {
        let slice = &mut stack_buf[..stack_len];
        if stack_len > 1 {
            // Check if already sorted descending by path.len(); skip sort if so.
            let mut sorted = true;
            for i in 1..stack_len {
                let prev = slice[i - 1].map_or(0, |c| c.path.len());
                let cur = slice[i].map_or(0, |c| c.path.len());
                if cur > prev {
                    sorted = false;
                    break;
                }
            }
            if !sorted {
                slice.sort_by(|a, b| {
                    let pa = a.map_or(0, |c| c.path.len());
                    let pb = b.map_or(0, |c| c.path.len());
                    pb.cmp(&pa)
                });
            }
        }
        let mut needed = 0usize;
        for (idx, cookie) in slice.iter().flatten().enumerate() {
            if idx > 0 {
                needed += 2;
            }
            needed += cookie.name.len() + 1 + cookie.value.len();
        }
        if out.capacity() < needed {
            out.reserve(needed - out.len());
        }
        for (idx, cookie) in slice.iter().flatten().enumerate() {
            if idx > 0 {
                out.push_str("; ");
            }
            out.push_str(&cookie.name);
            out.push('=');
            out.push_str(&cookie.value);
        }
        stack_len
    } else {
        let mut all = Vec::with_capacity(stack_len + overflow.len());
        all.extend(stack_buf[..stack_len].iter().flatten().copied());
        all.extend(overflow);
        all.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
        for (idx, cookie) in all.iter().enumerate() {
            if idx > 0 {
                out.push_str("; ");
            }
            out.push_str(&cookie.name);
            out.push('=');
            out.push_str(&cookie.value);
        }
        all.len()
    }
}

#[inline]
fn write_sorted_entry_cookies(
    entry: &OriginEntry,
    https: bool,
    host: &str,
    req_path: &str,
    now_unix_secs: u64,
    skip_domain_check: bool,
    out: &mut String,
) -> usize {
    let mut count = 0usize;
    for cookie in &entry.cookies {
        let matched = if skip_domain_check {
            !cookie.is_expired(now_unix_secs)
                && (!cookie.secure || https)
                && path_matches_cookie_path(req_path, &cookie.path)
        } else {
            cookie.matches_request(https, host, req_path, now_unix_secs)
        };
        if matched {
            if count > 0 {
                out.push_str("; ");
            }
            out.push_str(&cookie.name);
            out.push('=');
            out.push_str(&cookie.value);
            count += 1;
        }
    }
    count
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn collect_matching_cookies<'a>(
    entry: &'a OriginEntry,
    https: bool,
    host: &str,
    req_path: &str,
    now: Instant,
    now_unix_secs: u64,
    stack_buf: &mut [Option<&'a HandoffCookie>; 64],
    stack_len: &mut usize,
    overflow: &mut Vec<&'a HandoffCookie>,
) {
    if entry.is_expired(now) {
        return;
    }
    for cookie in &entry.cookies {
        if cookie.matches_request(https, host, req_path, now_unix_secs) {
            if *stack_len < stack_buf.len() {
                stack_buf[*stack_len] = Some(cookie);
                *stack_len += 1;
            } else {
                overflow.push(cookie);
            }
        }
    }
}

#[inline]
fn lookup_entry_zero_alloc<'a>(
    inner: &'a JarInner,
    https: bool,
    host: &str,
    port: u16,
    now: Instant,
) -> Option<&'a OriginEntry> {
    let exact = OriginKeyRef { https, host, port };
    if let Some(entry) = inner.origins.get(&exact as &dyn OriginLookup) {
        if !entry.is_expired(now) {
            return Some(entry);
        }
    }
    if inner.subdomain_dot_mask == 0 {
        return None;
    }
    let host_dots = count_dots(host);
    if host_dots < 2 {
        return None;
    }
    let ancestor_mask = ((1u32 << host_dots.min(31)) - 1) & !1u32;
    if (inner.subdomain_dot_mask & ancestor_mask) == 0 {
        return None;
    }
    let mut suffix = host;
    let mut dots_left = host_dots;
    while let Some(dot_idx) = suffix.find('.') {
        let parent = &suffix[dot_idx + 1..];
        dots_left -= 1;
        if dots_left == 0 {
            break;
        }
        if dots_left < 32 && (inner.subdomain_dot_mask & (1u32 << dots_left)) != 0 {
            let parent_key = OriginKeyRef {
                https,
                host: parent,
                port,
            };
            if let Some(entry) = inner.origins.get(&parent_key as &dyn OriginLookup) {
                if !entry.is_expired(now)
                    && entry.cookies.iter().any(|c| {
                        c.include_subdomains && host_matches_domain_suffix(host, &c.domain)
                    })
                {
                    return Some(entry);
                }
            }
        }
        suffix = parent;
    }
    None
}
