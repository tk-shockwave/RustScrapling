//! The JSON a search provider answers with.

use super::*;

/// Zero-DOM streaming JSON cursor for `parse_provider_json`.
/// Extracts only `url`, `title`, `snippet`/`content` up to `limit` and skips all other
/// fields without allocating `serde_json::Value` trees. Any syntax error falls back to
/// `serde_json::from_str::<serde_json::Value>` so error reporting stays identical.
struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    #[inline]
    pub(super) fn new(raw: &'a str) -> Self {
        Self {
            bytes: raw.as_bytes(),
            pos: 0,
        }
    }

    #[inline]
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    #[inline]
    fn read_str_borrowed_or_owned(&mut self) -> Result<std::borrow::Cow<'a, str>, ()> {
        if self.peek() != Some(b'"') {
            return Err(());
        }
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                let slice = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| ())?;
                self.pos += 1;
                return Ok(std::borrow::Cow::Borrowed(slice));
            }
            if b == b'\\' {
                return self.read_str_escaped(start);
            }
            if b < 0x20 {
                return Err(());
            }
            self.pos += 1;
        }
        Err(())
    }

    fn read_str_escaped(&mut self, start: usize) -> Result<std::borrow::Cow<'a, str>, ()> {
        let prefix = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| ())?;
        let mut out = String::with_capacity(prefix.len() + 32);
        out.push_str(prefix);
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(std::borrow::Cow::Owned(out));
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err(());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.read_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.pos + 2 > self.bytes.len()
                                || self.bytes[self.pos] != b'\\'
                                || self.bytes[self.pos + 1] != b'u'
                            {
                                return Err(());
                            }
                            self.pos += 2;
                            let low = self.read_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(());
                            }
                            let cp = 0x10000
                                + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00));
                            out.push(char::from_u32(cp).ok_or(())?);
                        } else {
                            out.push(char::from_u32(u32::from(code)).ok_or(())?);
                        }
                    }
                    _ => return Err(()),
                }
            } else if b < 0x20 {
                return Err(());
            } else {
                let seg_start = self.pos;
                while self.pos < self.bytes.len() {
                    let c = self.bytes[self.pos];
                    if c == b'"' || c == b'\\' || c < 0x20 {
                        break;
                    }
                    self.pos += 1;
                }
                let seg = std::str::from_utf8(&self.bytes[seg_start..self.pos]).map_err(|_| ())?;
                out.push_str(seg);
            }
        }
        Err(())
    }

    fn read_hex4(&mut self) -> Result<u16, ()> {
        if self.pos + 4 > self.bytes.len() {
            return Err(());
        }
        let mut val = 0u16;
        for _ in 0..4 {
            let n = hex_nibble(self.bytes[self.pos]).ok_or(())?;
            val = (val << 4) | u16::from(n);
            self.pos += 1;
        }
        Ok(val)
    }

    fn skip_string(&mut self) -> Result<(), ()> {
        if self.peek() != Some(b'"') {
            return Err(());
        }
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(());
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err(());
                }
                if self.bytes[self.pos] == b'u' {
                    self.pos += 1;
                    let _ = self.read_hex4()?;
                } else {
                    self.pos += 1;
                }
            } else if b < 0x20 {
                return Err(());
            } else {
                self.pos += 1;
            }
        }
        Err(())
    }

    fn skip_value(&mut self) -> Result<(), ()> {
        self.skip_ws();
        match self.peek().ok_or(())? {
            b'"' => self.skip_string(),
            b'{' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    self.skip_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return Err(());
                    }
                    self.pos += 1;
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(()),
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(()),
                    }
                }
            }
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err(())
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(())
                } else {
                    Err(())
                }
            }
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err(())
                }
            }
            b'-' | b'0'..=b'9' => {
                if self.bytes[self.pos] == b'-' {
                    self.pos += 1;
                }
                if self.pos >= self.bytes.len() || !self.bytes[self.pos].is_ascii_digit() {
                    return Err(());
                }
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                if self.peek() == Some(b'.') {
                    self.pos += 1;
                    if self.pos >= self.bytes.len() || !self.bytes[self.pos].is_ascii_digit() {
                        return Err(());
                    }
                    while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                        self.pos += 1;
                    }
                }
                if matches!(self.peek(), Some(b'e' | b'E')) {
                    self.pos += 1;
                    if matches!(self.peek(), Some(b'+' | b'-')) {
                        self.pos += 1;
                    }
                    if self.pos >= self.bytes.len() || !self.bytes[self.pos].is_ascii_digit() {
                        return Err(());
                    }
                    while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                        self.pos += 1;
                    }
                }
                Ok(())
            }
            _ => Err(()),
        }
    }

    fn parse_opt_string(&mut self) -> Result<Option<String>, ()> {
        self.skip_ws();
        if self.peek() == Some(b'"') {
            Ok(Some(self.read_str_borrowed_or_owned()?.into_owned()))
        } else {
            self.skip_value()?;
            Ok(None)
        }
    }

    fn parse_hit_array(&mut self, limit: usize) -> Result<Option<Vec<SearchHit>>, ()> {
        self.skip_ws();
        if self.peek() != Some(b'[') {
            self.skip_value()?;
            return Ok(None);
        }
        self.pos += 1;
        self.skip_ws();
        let mut hits = Vec::with_capacity(limit.min(64));
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Some(hits));
        }
        loop {
            self.skip_ws();
            if hits.len() >= limit {
                self.skip_value()?;
            } else {
                match self.peek().ok_or(())? {
                    b'"' => {
                        let url = self.read_str_borrowed_or_owned()?.into_owned();
                        hits.push(SearchHit {
                            url,
                            title: String::new(),
                            snippet: String::new(),
                        });
                    }
                    b'{' => {
                        self.pos += 1;
                        self.skip_ws();
                        let mut url: Option<String> = None;
                        let mut title: Option<String> = None;
                        let mut snippet: Option<String> = None;
                        let mut content: Option<String> = None;
                        if self.peek() == Some(b'}') {
                            self.pos += 1;
                        } else {
                            loop {
                                self.skip_ws();
                                let key = self.read_str_borrowed_or_owned()?;
                                self.skip_ws();
                                if self.peek() != Some(b':') {
                                    return Err(());
                                }
                                self.pos += 1;
                                match key.as_ref() {
                                    "url" => url = self.parse_opt_string()?,
                                    "title" => title = self.parse_opt_string()?,
                                    "snippet" => snippet = self.parse_opt_string()?,
                                    "content" => content = self.parse_opt_string()?,
                                    _ => self.skip_value()?,
                                }
                                self.skip_ws();
                                match self.peek() {
                                    Some(b',') => self.pos += 1,
                                    Some(b'}') => {
                                        self.pos += 1;
                                        break;
                                    }
                                    _ => return Err(()),
                                }
                            }
                        }
                        if let Some(u) = url {
                            hits.push(SearchHit {
                                url: u,
                                title: title.unwrap_or_default(),
                                snippet: snippet.or(content).unwrap_or_default(),
                            });
                        }
                    }
                    _ => self.skip_value()?,
                }
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Some(hits));
                }
                _ => return Err(()),
            }
        }
    }

    fn parse_root(&mut self, limit: usize) -> Result<Option<Vec<SearchHit>>, ()> {
        self.skip_ws();
        let res = match self.peek().ok_or(())? {
            b'[' => self.parse_hit_array(limit)?,
            b'{' => {
                self.pos += 1;
                self.skip_ws();
                let mut results: Option<Vec<SearchHit>> = None;
                let mut urls: Option<Vec<SearchHit>> = None;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                } else {
                    loop {
                        self.skip_ws();
                        let key = self.read_str_borrowed_or_owned()?;
                        self.skip_ws();
                        if self.peek() != Some(b':') {
                            return Err(());
                        }
                        self.pos += 1;
                        match key.as_ref() {
                            "results" => results = self.parse_hit_array(limit)?,
                            "urls" if results.is_none() => urls = self.parse_hit_array(limit)?,
                            _ => self.skip_value()?,
                        }
                        self.skip_ws();
                        match self.peek() {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return Err(()),
                        }
                    }
                }
                results.or(urls)
            }
            _ => {
                self.skip_value()?;
                None
            }
        };
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(());
        }
        Ok(res)
    }
}

pub fn parse_provider_json(raw: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    let mut cursor = JsonCursor::new(raw);
    match cursor.parse_root(limit) {
        Ok(Some(hits)) => Ok(hits),
        Ok(None) => {
            Err("search provider JSON must be an array or object with `results`/`urls`".into())
        }
        Err(()) => {
            // Fall back to serde_json for exact syntax error reporting.
            let val: serde_json::Value = serde_json::from_str(raw)
                .map_err(|e| format!("invalid search provider JSON: {e}"))?;
            let arr_opt = val
                .as_array()
                .or_else(|| val.get("results").and_then(|v| v.as_array()))
                .or_else(|| val.get("urls").and_then(|v| v.as_array()));
            let Some(arr) = arr_opt else {
                return Err(
                    "search provider JSON must be an array or object with `results`/`urls`".into(),
                );
            };
            let mut hits = Vec::with_capacity(limit.min(arr.len()));
            for item in arr {
                if hits.len() >= limit {
                    break;
                }
                if let Some(u) = item.as_str() {
                    hits.push(SearchHit {
                        url: u.to_string(),
                        title: String::new(),
                        snippet: String::new(),
                    });
                } else if let Some(u) = item.get("url").and_then(|v| v.as_str()) {
                    let title = item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let snippet = item
                        .get("snippet")
                        .or_else(|| item.get("content"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    hits.push(SearchHit {
                        url: u.to_string(),
                        title,
                        snippet,
                    });
                }
            }
            Ok(hits)
        }
    }
}
