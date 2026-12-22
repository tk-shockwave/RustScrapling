//! A crawl request: its body, headers and identity.

use super::*;

/// A follow-up URL yielded from a custom spider parser. Relative URLs are
/// resolved against the final fetched URL; all normal crawl limits apply.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpiderRequest {
    pub url: String,
    #[serde(default = "default_request_method")]
    pub method: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "is_zero_priority")]
    pub priority: i32,
    /// Parser callback name for the response (upstream `callback`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback: Option<String>,
    /// Arbitrary JSON metadata handed to the response (upstream `meta`).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// Bypass duplicate filtering (upstream `dont_filter`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub dont_filter: bool,
    /// Request cookies sent as a `Cookie` header (upstream `cookies`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cookies: BTreeMap<String, String>,
    /// How often this request was already retried after a blocked response
    /// (upstream `Request._retry_count`).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub retry_count: u32,
    /// Session this request is fetched through (upstream `Request.sid`). Empty
    /// means the default session of `configure_sessions`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sid: String,
    /// Query parameters merged into the URL (upstream `params` request kwarg).
    /// The merge is order-independent and replaces an existing key in place, so
    /// applying it twice yields the same URL.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, serde_json::Value>,
    /// Other per-request session arguments (upstream `Request._session_kwargs`).
    /// A session-aware fetcher interprets them; `AutoFetcher` rejects them
    /// instead of silently fetching without them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub session_kwargs: BTreeMap<String, serde_json::Value>,
}

impl std::fmt::Debug for SpiderRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpiderRequest")
            .field("url", &"<redacted>")
            .field("method", &self.method)
            .field("header_names", &self.headers.keys().collect::<Vec<_>>())
            .field("body_bytes", &self.body.as_ref().map(Vec::len))
            .field("priority", &self.priority)
            .field("callback", &self.callback)
            .field("meta_keys", &self.meta.keys().collect::<Vec<_>>())
            .field("dont_filter", &self.dont_filter)
            .field("cookie_names", &self.cookies.keys().collect::<Vec<_>>())
            .field("retry_count", &self.retry_count)
            .field("sid", &self.sid)
            .field("param_names", &self.params.keys().collect::<Vec<_>>())
            .field(
                "session_kwarg_names",
                &self.session_kwargs.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

fn default_request_method() -> String {
    "GET".into()
}

fn is_zero_priority(priority: &i32) -> bool {
    *priority == 0
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

impl SpiderRequest {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: default_request_method(),
            headers: BTreeMap::new(),
            body: None,
            priority: 0,
            callback: None,
            meta: serde_json::Map::new(),
            dont_filter: false,
            cookies: BTreeMap::new(),
            retry_count: 0,
            sid: String::new(),
            params: BTreeMap::new(),
            session_kwargs: BTreeMap::new(),
        }
    }

    /// Upstream `Request.copy`: an independent copy, keeping retry state.
    pub fn copy(&self) -> Self {
        self.clone()
    }

    /// Upstream `Request.domain`: the network location of the URL, including a
    /// non-default port. `None` when the URL cannot be parsed.
    pub fn domain(&self) -> Option<String> {
        let url = Url::parse(&self.url).ok()?;
        let host = url.host_str()?;
        Some(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        })
    }

    /// Upstream `Request.update_fingerprint`: the identity used by the
    /// duplicate filter. RustScrapling does not cache the digest (upstream
    /// keeps it in `_fp`), so a request stays plain serializable state.
    ///
    /// The hashed inputs are upstream's: `sid`, the request body (upstream
    /// `data`/`json`), the method, the canonicalized URL with `params` merged,
    /// plus the session arguments when `include_kwargs` is set and the headers
    /// when `include_headers` is set. `meta` is not part of the identity, just
    /// like upstream, where it is not a session kwarg.
    pub fn update_fingerprint(&self, options: FingerprintOptions) -> String {
        blake3::Hash::from_bytes(self.fingerprint_bytes(options))
            .to_hex()
            .to_string()
    }

    /// Compact 32-byte Blake3 request fingerprint avoiding hex `String` and
    /// redundant URL allocations on the scheduler hot path.
    pub(crate) fn fingerprint_bytes(&self, options: FingerprintOptions) -> [u8; 32] {
        let merged = if self.params.is_empty() {
            None
        } else {
            self.merged_url()
        };
        let raw_url = merged.as_deref().unwrap_or(&self.url);
        let canonical = links::canonical_url_cow(raw_url, options.keep_fragments);
        let url_str = canonical.as_deref().unwrap_or(&self.url);
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"rustscrapling-spider-fingerprint-v1\0");
        let mut field = |value: &[u8]| {
            hasher.update(&(value.len() as u64).to_le_bytes());
            hasher.update(value);
        };
        field(self.sid.as_bytes());
        field(self.body.as_deref().unwrap_or_default());
        // Upstream reads the method from the session kwargs verbatim; the
        // crawler normalizes it when the request is validated, so no extra
        // normalization happens here.
        field(self.method.as_bytes());
        field(url_str.as_bytes());
        if options.include_kwargs {
            if self.session_kwargs.is_empty()
                && self.cookies.is_empty()
                && self.params.is_empty()
                && self.headers.is_empty()
            {
                field(&0u64.to_le_bytes());
            } else {
                // Upstream `include_kwargs`: every session kwarg except `data` and
                // `json` (both already folded into the body), with keys lowercased
                // and values in a stable JSON representation, sorted by key.
                let mut kwargs: Vec<(String, String)> = Vec::new();
                for (name, value) in &self.session_kwargs {
                    let name = name.to_ascii_lowercase();
                    if name == "data" || name == "json" {
                        continue;
                    }
                    kwargs.push((name, stable_value_repr(value)));
                }
                if !self.cookies.is_empty() {
                    kwargs.push(("cookies".into(), stable_map_repr(&self.cookies)));
                }
                if !self.params.is_empty() {
                    kwargs.push(("params".into(), stable_map_repr(&self.params)));
                }
                if !self.headers.is_empty() {
                    kwargs.push(("headers".into(), stable_map_repr(&self.headers)));
                }
                kwargs.sort();
                field(&(kwargs.len() as u64).to_le_bytes());
                for (name, value) in &kwargs {
                    field(name.as_bytes());
                    field(value.as_bytes());
                }
            }
        }
        if options.include_headers {
            if self.headers.is_empty() {
                field(&0u64.to_le_bytes());
            } else {
                let mut headers: Vec<(String, &str)> = self
                    .headers
                    .iter()
                    .map(|(name, value)| (name.to_ascii_lowercase(), value.as_str()))
                    .collect();
                headers.sort_unstable();
                field(&(headers.len() as u64).to_le_bytes());
                for (name, value) in &headers {
                    field(name.as_bytes());
                    field(value.as_bytes());
                }
            }
        }
        *hasher.finalize().as_bytes()
    }

    /// Parser callback to run for the response.
    pub fn callback(mut self, name: impl Into<String>) -> Self {
        self.callback = Some(name.into());
        self
    }

    pub fn meta(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
        self.meta.insert(key.into(), value);
        self
    }

    pub fn dont_filter(mut self, dont_filter: bool) -> Self {
        self.dont_filter = dont_filter;
        self
    }

    pub fn cookie(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.cookies.insert(name.into(), value.into());
        self
    }

    pub fn method(mut self, method: impl Into<String>) -> Self {
        self.method = method.into();
        self
    }

    /// Upstream `Request(url, sid=...)`: fetch through the named session.
    pub fn sid(mut self, sid: impl Into<String>) -> Self {
        self.sid = sid.into();
        self
    }

    /// Upstream `Request(url, params=...)`: extra query parameters. They are
    /// merged into the URL before fetching, like upstream `update_url_params`.
    pub fn param(mut self, name: impl Into<String>, value: impl Into<serde_json::Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }

    /// Upstream `Request(url, **kwargs)`: a per-request session argument that
    /// only a session-aware fetcher can honor.
    pub fn session_kwarg(
        mut self,
        name: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) -> Self {
        self.session_kwargs.insert(name.into(), value.into());
        self
    }

    /// Upstream `Request(url, json=...)`: serialize the payload into the body.
    pub fn json<T: serde::Serialize>(mut self, value: T) -> Result<Self, String> {
        let body =
            serde_json::to_vec(&value).map_err(|error| format!("invalid json body: {error}"))?;
        self.body = Some(body);
        Ok(self)
    }

    /// Upstream `Request(url, data=...)` for a byte payload (a string payload
    /// goes through [`SpiderRequest::form`] when it is a mapping).
    pub fn data(mut self, value: impl Into<Vec<u8>>) -> Self {
        self.body = Some(value.into());
        self
    }

    /// Upstream `Request(url, data={...})`: URL-encoded form body.
    pub fn form(mut self, pairs: &[(&str, &str)]) -> Self {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in pairs {
            serializer.append_pair(name, value);
        }
        self.body = Some(serializer.finish().into_bytes());
        self
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = Some(body.into());
        self
    }

    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Mark how often this request was retried (upstream `_retry_count`).
    pub fn retry_count(mut self, retry_count: u32) -> Self {
        self.retry_count = retry_count;
        self
    }

    /// The priority is a scheduler hint; it cannot change HTTP identity.
    /// Query parameters do change the URL, and session arguments change how the
    /// request is fetched, so both go through `fetch_request`.
    pub(super) fn is_plain_get_transport(&self) -> bool {
        self.method == "GET"
            && self.headers.is_empty()
            && self.body.is_none()
            && self.cookies.is_empty()
            && self.params.is_empty()
            && self.session_kwargs.is_empty()
    }

    /// The URL with `params` merged, the way upstream `update_url_params`
    /// appends them: an existing key is replaced in place, arrays repeat the
    /// key, and everything else keeps its position. `None` when the URL cannot
    /// be parsed or a parameter value cannot be encoded.
    pub fn merged_url(&self) -> Option<String> {
        if self.params.is_empty() {
            return Some(self.url.clone());
        }
        let url = Url::parse(&self.url).ok()?;
        let mut pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        pairs.retain(|(name, _)| !self.params.contains_key(name));
        for (name, value) in &self.params {
            for encoded in param_values(value)? {
                pairs.push((name.clone(), encoded));
            }
        }
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in &pairs {
            serializer.append_pair(name, value);
        }
        let query = serializer.finish();
        let mut merged = url;
        merged.set_query((!query.is_empty()).then_some(query.as_str()));
        Some(merged.to_string())
    }

    /// Whether the request carries anything beyond the legacy
    /// `[url, depth]` checkpoint shape.
    pub(super) fn is_legacy_shape(&self) -> bool {
        self.is_plain_get_transport()
            && self.priority == 0
            && self.callback.is_none()
            && self.meta.is_empty()
            && !self.dont_filter
            && self.retry_count == 0
    }

    /// Fold `cookies` into a `Cookie` header for the transport layer.
    pub(super) fn with_cookie_header(mut self) -> Result<Self, SpiderFetchError> {
        if self.cookies.is_empty() {
            return Ok(self);
        }
        let mut pairs = Vec::new();
        for (name, value) in &self.cookies {
            if name.is_empty()
                || name.bytes().any(|b| {
                    matches!(b, b';' | b'=' | b'\r' | b'\n' | b'\0') || b.is_ascii_whitespace()
                })
                || value
                    .bytes()
                    .any(|b| matches!(b, b';' | b'\r' | b'\n' | b'\0'))
            {
                return Err(SpiderFetchError::InvalidRequest("invalid request cookies"));
            }
            pairs.push(format!("{name}={value}"));
        }
        let existing = self
            .headers
            .keys()
            .find(|key| key.eq_ignore_ascii_case("cookie"))
            .cloned();
        if let Some(key) = existing {
            let prior = self.headers.remove(&key).unwrap_or_default();
            pairs.insert(0, prior);
        }
        self.headers.insert("Cookie".into(), pairs.join("; "));
        self.cookies.clear();
        Ok(self)
    }

    pub(super) fn validate_fields(&mut self) -> Result<(), SpiderFetchError> {
        if self.method.is_empty()
            || self.method.len() > 32
            || !self
                .method
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err(SpiderFetchError::InvalidRequest("invalid HTTP method"));
        }
        self.method.make_ascii_uppercase();
        if !self.params.is_empty() {
            self.url = self.merged_url().ok_or(SpiderFetchError::InvalidRequest(
                "query parameter values must be strings, numbers, booleans or arrays of them",
            ))?;
        }
        if self
            .body
            .as_ref()
            .is_some_and(|body| body.len() > 8 * 1024 * 1024)
        {
            return Err(SpiderFetchError::InvalidRequest("body exceeds 8 MiB"));
        }
        let mut header_names = HashSet::new();
        if self.headers.len() > 64
            || self.headers.iter().any(|(name, value)| {
                name.is_empty()
                    || name.len() > 256
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
                    || value.len() > 8192
                    || value
                        .bytes()
                        .any(|byte| matches!(byte, b'\r' | b'\n' | b'\0'))
                    || !header_names.insert(name.to_ascii_lowercase())
            })
        {
            return Err(SpiderFetchError::InvalidRequest("invalid request headers"));
        }
        Ok(())
    }

    pub(super) fn ensure_checkpoint_privacy(
        &self,
        spec: &CrawlSpec,
    ) -> Result<(), SpiderFetchError> {
        if spec.crawldir.is_some()
            && !spec.development_mode
            && !spec.persist_sensitive_requests
            && (self.body.is_some() || !self.headers.is_empty() || !self.cookies.is_empty())
        {
            return Err(SpiderFetchError::SensitivePersistenceDenied);
        }
        Ok(())
    }
}

/// Upstream `response.request`: the context `Response.follow` inherits the
/// session id, callback, priority, metadata and session arguments from.
///
/// The spider models `headers`, `cookies`, `method`, `params` and the body as
/// fields, while upstream keeps `headers` and `cookies` among
/// `Request._session_kwargs` (where `follow` inherits them). They are folded
/// back into the mapping here; `method`, the body and `params` stay out, which
/// is what upstream `_NON_INHERITABLE_KWARGS` drops anyway. A `headers` or
/// `cookies` entry already present in `session_kwargs` is kept verbatim: a
/// session-aware request that set it explicitly owns that value.
impl SpiderRequest {
    pub fn follow_context(&self) -> rustscrapling_fetch::response::RequestContext {
        let mut session_kwargs = self.session_kwargs.clone();
        if !self.headers.is_empty() && !session_kwargs.contains_key("headers") {
            session_kwargs.insert("headers".into(), header_object(&self.headers));
        }
        if !self.cookies.is_empty() && !session_kwargs.contains_key("cookies") {
            session_kwargs.insert("cookies".into(), header_object(&self.cookies));
        }
        rustscrapling_fetch::response::RequestContext {
            url: self.url.clone(),
            sid: self.sid.clone(),
            callback: self.callback.clone(),
            priority: self.priority,
            meta: self
                .meta
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            session_kwargs,
        }
    }
}

fn header_object(headers: &BTreeMap<String, String>) -> serde_json::Value {
    serde_json::Value::Object(
        headers
            .iter()
            .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
            .collect(),
    )
}

/// Build the spider request upstream `Response.follow` returns.
///
/// The session arguments of the followed request are mapped back onto the
/// fields the spider models (`headers`, `cookies`, `method`, `params`, the
/// body); everything else (`extra_headers`, `google_search`, `proxy`,
/// `timeout`, `files`, `multipart`, …) stays in `session_kwargs` for a
/// session-aware fetcher, which `AutoFetcher` refuses with a typed error
/// instead of silently fetching without it. A value whose shape upstream's
/// transport could interpret but the spider cannot is refused rather than
/// dropped.
impl TryFrom<rustscrapling_fetch::response::FollowRequest> for SpiderRequest {
    type Error = SpiderFetchError;

    fn try_from(
        follow: rustscrapling_fetch::response::FollowRequest,
    ) -> Result<Self, SpiderFetchError> {
        let rustscrapling_fetch::response::FollowRequest {
            url,
            sid,
            callback,
            priority,
            dont_filter,
            meta,
            mut session_kwargs,
        } = follow;
        let mut request = SpiderRequest::new(url);
        request.sid = sid;
        request.callback = callback;
        request.priority = priority;
        request.dont_filter = dont_filter;
        request.meta = meta.into_iter().collect();
        if let Some(method) = take_string(&mut session_kwargs, "method")? {
            request.method = method;
        }
        if let Some(headers) = take_string_map(&mut session_kwargs, "headers")? {
            request.headers = headers;
        }
        if let Some(cookies) = take_string_map(&mut session_kwargs, "cookies")? {
            request.cookies = cookies;
        }
        if let Some(params) = take_object(&mut session_kwargs, "params")? {
            request.params = params.into_iter().collect();
        }
        // Upstream `json=` wins over `data=` when both are given.
        if let Some(payload) = session_kwargs.remove("json") {
            request.body = Some(serde_json::to_vec(&payload).map_err(|error| {
                SpiderFetchError::Backend(format!(
                    "cannot serialize the followed json body: {error}"
                ))
            })?);
        } else if let Some(payload) = session_kwargs.remove("data") {
            request.body = Some(follow_body(payload)?);
        }
        request.session_kwargs = session_kwargs;
        Ok(request)
    }
}

fn take_string(
    kwargs: &mut BTreeMap<String, serde_json::Value>,
    name: &str,
) -> Result<Option<String>, SpiderFetchError> {
    match kwargs.remove(name) {
        None => Ok(None),
        Some(serde_json::Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(SpiderFetchError::InvalidRequest(
            "a followed request argument has an unsupported shape",
        )),
    }
}

fn take_object(
    kwargs: &mut BTreeMap<String, serde_json::Value>,
    name: &str,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, SpiderFetchError> {
    match kwargs.remove(name) {
        None => Ok(None),
        Some(serde_json::Value::Object(map)) => Ok(Some(map)),
        Some(_) => Err(SpiderFetchError::InvalidRequest(
            "a followed request argument has an unsupported shape",
        )),
    }
}

fn take_string_map(
    kwargs: &mut BTreeMap<String, serde_json::Value>,
    name: &str,
) -> Result<Option<BTreeMap<String, String>>, SpiderFetchError> {
    let Some(map) = take_object(kwargs, name)? else {
        return Ok(None);
    };
    let mut pairs = BTreeMap::new();
    for (key, value) in map {
        match value {
            serde_json::Value::String(value) => {
                pairs.insert(key, value);
            }
            _ => {
                return Err(SpiderFetchError::InvalidRequest(
                    "followed request headers and cookies must be strings",
                ))
            }
        }
    }
    Ok(Some(pairs))
}

/// Upstream `data=`: a string is the body verbatim, a mapping is URL-encoded
/// the way the transport layer would send it.
fn follow_body(payload: serde_json::Value) -> Result<Vec<u8>, SpiderFetchError> {
    match payload {
        serde_json::Value::String(text) => Ok(text.into_bytes()),
        serde_json::Value::Object(map) => {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            for (name, value) in map {
                match value {
                    serde_json::Value::String(text) => serializer.append_pair(&name, &text),
                    serde_json::Value::Number(number) => {
                        serializer.append_pair(&name, &number.to_string())
                    }
                    serde_json::Value::Bool(flag) => {
                        serializer.append_pair(&name, if flag { "True" } else { "False" })
                    }
                    _ => {
                        return Err(SpiderFetchError::InvalidRequest(
                            "a followed form body only takes string, number or boolean values",
                        ))
                    }
                };
            }
            Ok(serializer.finish().into_bytes())
        }
        _ => Err(SpiderFetchError::InvalidRequest(
            "a followed request body must be a string or a mapping",
        )),
    }
}

/// Query values upstream `urlencode` would render: scalars as their text form,
/// arrays as one pair per item. Anything else is refused by
/// [`SpiderRequest::merged_url`] instead of being sent as an invented string.
fn param_values(value: &serde_json::Value) -> Option<Vec<String>> {
    match value {
        serde_json::Value::String(text) => Some(vec![text.clone()]),
        serde_json::Value::Bool(flag) => Some(vec![flag.to_string()]),
        serde_json::Value::Number(number) => Some(vec![number.to_string()]),
        serde_json::Value::Array(items) => {
            let mut values = Vec::new();
            for item in items {
                values.extend(param_values(item)?);
            }
            Some(values)
        }
        serde_json::Value::Null | serde_json::Value::Object(_) => None,
    }
}

/// Upstream `_stable_value_repr`: a JSON rendering with sorted keys, used to
/// fold a session kwarg into the fingerprint.
fn stable_value_repr(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| String::new())
}

fn stable_map_repr<V: serde::Serialize>(map: &BTreeMap<String, V>) -> String {
    let value = serde_json::to_value(map).unwrap_or(serde_json::Value::Null);
    stable_value_repr(&value)
}
