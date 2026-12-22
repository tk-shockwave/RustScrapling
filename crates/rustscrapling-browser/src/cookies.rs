//! Cookies as CDP and Playwright spell them.

use super::*;

/// Structured cookie returned by CDP `Storage.getCookies`.
///
/// [`std::fmt::Debug`] always redacts `value` so cookie secrets cannot leak
/// into logs, errors, or assertion diagnostics.
#[derive(Clone, PartialEq)]
pub struct CdpCookie {
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    /// Expiration timestamp in Unix seconds, or `None` for session cookies.
    pub expires: Option<f64>,
}

impl std::fmt::Debug for CdpCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdpCookie")
            .field("domain", &self.domain)
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("path", &self.path)
            .field("secure", &self.secure)
            .field("expires", &self.expires)
            .finish()
    }
}

pub(super) fn parse_cdp_cookie(raw: &Value) -> Option<CdpCookie> {
    let obj = raw.as_object()?;
    let domain = obj.get("domain").and_then(Value::as_str)?.to_owned();
    let name = obj.get("name").and_then(Value::as_str)?.to_owned();
    let value = obj
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let path = obj
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .unwrap_or("/")
        .to_owned();
    let secure = obj.get("secure").and_then(Value::as_bool).unwrap_or(false);
    let is_session = obj.get("session").and_then(Value::as_bool).unwrap_or(false);
    let expires = if is_session {
        None
    } else {
        obj.get("expires")
            .and_then(Value::as_f64)
            .filter(|e| e.is_finite() && *e > 0.0)
    };
    Some(CdpCookie {
        domain,
        name,
        value,
        path,
        secure,
        expires,
    })
}

/// Playwright's `Cookie` shape. CDP adds `size`, `session`, `priority`,
/// `sameParty`, `sourceScheme` and `sourcePort`; upstream's `storage_state`
/// writes none of them, and `partitionKey` is the top-level site as a string
/// rather than CDP's object.
pub(super) fn playwright_cookie(cookie: &Value) -> Value {
    let Some(obj) = cookie.as_object() else {
        return Value::Object(serde_json::Map::new());
    };
    let mut normalized = serde_json::Map::with_capacity(9);
    for field in [
        "name", "value", "domain", "path", "expires", "httpOnly", "secure", "sameSite",
    ] {
        if let Some(value) = obj.get(field) {
            normalized.insert(field.to_owned(), value.clone());
        }
    }
    if let Some(top_level_site) = obj
        .get("partitionKey")
        .and_then(|partition| partition.get("topLevelSite"))
        .and_then(Value::as_str)
    {
        normalized.insert(
            "partitionKey".to_owned(),
            Value::String(top_level_site.to_owned()),
        );
    }
    Value::Object(normalized)
}

pub(super) fn playwright_cookie_owned(cookie: Value) -> Value {
    let Value::Object(mut obj) = cookie else {
        return Value::Object(serde_json::Map::new());
    };
    let mut normalized = serde_json::Map::with_capacity(9);
    for field in [
        "name", "value", "domain", "path", "expires", "httpOnly", "secure", "sameSite",
    ] {
        if let Some(value) = obj.remove(field) {
            normalized.insert(field.to_owned(), value);
        }
    }
    if let Some(Value::Object(mut partition)) = obj.remove("partitionKey") {
        if let Some(top_level_site @ Value::String(_)) = partition.remove("topLevelSite") {
            normalized.insert("partitionKey".to_owned(), top_level_site);
        }
    }
    Value::Object(normalized)
}
