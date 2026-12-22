//! Form tools declared by the page (WebMCP).

use super::*;

/// One parameter schema extracted from a declarative WebMCP `<form>` control
/// (`<input>`, `<select>`, or `<textarea>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebMcpParam {
    pub name: String,
    /// JSON-Schema-aligned primitive type (`"string"`, `"number"`, `"boolean"`, `"array"`).
    pub schema_type: String,
    /// Underlying HTML control/input type (e.g. `"text"`, `"email"`, `"number"`, `"select"`, `"textarea"`).
    pub input_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enum_values: Vec<String>,
}

/// A W3C/Chrome WebMCP declarative tool discovered from an HTML
/// `<form toolname="..." tooldescription="..." toolautosubmit>` element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebMcpFormTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub auto_submit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    pub method: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<WebMcpParam>,
}

/// Zero-roundtrip HTML scanner detecting W3C/Chrome WebMCP declarative forms
/// (`<form toolname="..." tooldescription="..." toolautosubmit>`) and their
/// `<input>` / `<select>` / `<textarea>` parameter schemas.
pub fn extract_webmcp_forms(html: &str) -> Vec<WebMcpFormTool> {
    if !crate::network::contains_ascii_ignore_case(html.as_bytes(), b"toolname") {
        return Vec::new();
    }

    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut tools = Vec::new();

    while pos < len {
        let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') else {
            break;
        };
        let lt = pos + rel_lt;
        if let Some(after_skip) = skip_comment_or_raw_block(bytes, lt) {
            pos = after_skip;
            continue;
        }
        let Some((tag_name, is_closing, attrs_slice, after_gt)) = parse_html_tag(html, lt) else {
            pos = lt + 1;
            continue;
        };
        pos = after_gt;

        if is_closing || !tag_name.eq_ignore_ascii_case("form") {
            continue;
        }

        let form_attrs = parse_html_attrs(attrs_slice);
        let Some(tool_name) = get_attr(&form_attrs, "toolname")
            .map(decode_html_entities)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let description = get_attr(&form_attrs, "tooldescription")
            .map(decode_html_entities)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let auto_submit = has_truthy_bool_attr(&form_attrs, "toolautosubmit");
        let action = get_attr(&form_attrs, "action")
            .map(decode_html_entities)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let method = get_attr(&form_attrs, "method")
            .map(|m| m.trim().to_ascii_uppercase())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "GET".to_owned());

        let (params, form_end) = scan_webmcp_form_body(html, pos);
        pos = form_end;

        tools.push(WebMcpFormTool {
            name: tool_name,
            description,
            auto_submit,
            action,
            method,
            params,
        });
    }

    tools
}

fn scan_webmcp_form_body(html: &str, start: usize) -> (Vec<WebMcpParam>, usize) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut pos = start;
    let mut params: Vec<WebMcpParam> = Vec::new();
    let mut param_ids: Vec<Option<String>> = Vec::new();
    let mut labels_by_for: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    while pos < len {
        let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') else {
            pos = len;
            break;
        };
        let lt = pos + rel_lt;
        if let Some(after_skip) = skip_comment_or_raw_block(bytes, lt) {
            pos = after_skip;
            continue;
        }
        let Some((tag_name, is_closing, attrs_slice, after_gt)) = parse_html_tag(html, lt) else {
            pos = lt + 1;
            continue;
        };
        pos = after_gt;

        if is_closing && tag_name.eq_ignore_ascii_case("form") {
            break;
        }
        if is_closing {
            continue;
        }

        if tag_name.eq_ignore_ascii_case("label") {
            let attrs = parse_html_attrs(attrs_slice);
            if let Some((inner, end_pos)) = read_until_closing_tag(html, pos, "label") {
                pos = end_pos;
                if let Some(for_id) = get_attr(&attrs, "for")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let label_text = collapse_whitespace(&decode_html_entities(&strip_tags(inner)));
                    if !label_text.is_empty() {
                        labels_by_for.insert(for_id.to_owned(), label_text);
                    }
                }
            }
            continue;
        }

        if tag_name.eq_ignore_ascii_case("input") {
            let attrs = parse_html_attrs(attrs_slice);
            let input_type = get_attr(&attrs, "type")
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "text".to_owned());
            if matches!(input_type.as_str(), "submit" | "button" | "reset" | "image") {
                continue;
            }
            let Some(name) = get_attr(&attrs, "name")
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };

            let required = has_truthy_bool_attr(&attrs, "required");
            let title = get_attr(&attrs, "toolparamtitle")
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let description = get_attr(&attrs, "toolparamdescription")
                .or_else(|| get_attr(&attrs, "placeholder"))
                .or_else(|| get_attr(&attrs, "aria-label"))
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let raw_value = get_attr(&attrs, "value")
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let id_attr = get_attr(&attrs, "id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            if input_type == "radio" {
                let checked = has_truthy_bool_attr(&attrs, "checked");
                if let Some(existing) = params
                    .iter_mut()
                    .find(|p| p.name == name && p.input_type == "radio")
                {
                    existing.required |= required;
                    if let Some(val) = raw_value {
                        if !existing.enum_values.contains(&val) {
                            existing.enum_values.push(val.clone());
                        }
                        if checked {
                            existing.default_value = Some(val);
                        }
                    }
                    if existing.title.is_none() {
                        existing.title = title;
                    }
                    if existing.description.is_none() {
                        existing.description = description;
                    }
                } else {
                    let default_value = if checked { raw_value.clone() } else { None };
                    let enum_values = raw_value.into_iter().collect();
                    params.push(WebMcpParam {
                        name,
                        schema_type: "string".to_owned(),
                        input_type,
                        required,
                        title,
                        description,
                        default_value,
                        enum_values,
                    });
                    param_ids.push(id_attr);
                }
                continue;
            }

            let schema_type = match input_type.as_str() {
                "number" | "range" => "number",
                "checkbox" => "boolean",
                _ => "string",
            }
            .to_owned();
            let default_value = if input_type == "checkbox" {
                if has_truthy_bool_attr(&attrs, "checked") {
                    Some("true".to_owned())
                } else {
                    None
                }
            } else {
                raw_value
            };

            params.push(WebMcpParam {
                name,
                schema_type,
                input_type,
                required,
                title,
                description,
                default_value,
                enum_values: Vec::new(),
            });
            param_ids.push(id_attr);
            continue;
        }

        if tag_name.eq_ignore_ascii_case("select") {
            let attrs = parse_html_attrs(attrs_slice);
            let (inner, end_pos) =
                read_until_closing_tag(html, pos, "select").unwrap_or((&html[pos..], len));
            pos = end_pos;

            let Some(name) = get_attr(&attrs, "name")
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let required = has_truthy_bool_attr(&attrs, "required");
            let multiple = has_truthy_bool_attr(&attrs, "multiple");
            let title = get_attr(&attrs, "toolparamtitle")
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let description = get_attr(&attrs, "toolparamdescription")
                .or_else(|| get_attr(&attrs, "aria-label"))
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let id_attr = get_attr(&attrs, "id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let (enum_values, default_value) = extract_select_options(inner);

            params.push(WebMcpParam {
                name,
                schema_type: if multiple { "array" } else { "string" }.to_owned(),
                input_type: "select".to_owned(),
                required,
                title,
                description,
                default_value,
                enum_values,
            });
            param_ids.push(id_attr);
            continue;
        }

        if tag_name.eq_ignore_ascii_case("textarea") {
            let attrs = parse_html_attrs(attrs_slice);
            let (inner, end_pos) =
                read_until_closing_tag(html, pos, "textarea").unwrap_or((&html[pos..], len));
            pos = end_pos;

            let Some(name) = get_attr(&attrs, "name")
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let required = has_truthy_bool_attr(&attrs, "required");
            let title = get_attr(&attrs, "toolparamtitle")
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let description = get_attr(&attrs, "toolparamdescription")
                .or_else(|| get_attr(&attrs, "placeholder"))
                .or_else(|| get_attr(&attrs, "aria-label"))
                .map(decode_html_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let default_value = Some(decode_html_entities(inner.trim())).filter(|s| !s.is_empty());
            let id_attr = get_attr(&attrs, "id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            params.push(WebMcpParam {
                name,
                schema_type: "string".to_owned(),
                input_type: "textarea".to_owned(),
                required,
                title,
                description,
                default_value,
                enum_values: Vec::new(),
            });
            param_ids.push(id_attr);
        }
    }

    for (param, id_opt) in params.iter_mut().zip(param_ids.iter()) {
        if param.title.is_none() {
            if let Some(id) = id_opt {
                if let Some(label) = labels_by_for.get(id) {
                    param.title = Some(label.clone());
                }
            }
        }
    }

    (params, pos)
}

fn extract_select_options(inner: &str) -> (Vec<String>, Option<String>) {
    let bytes = inner.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut values = Vec::new();
    let mut selected_default = None;

    while pos < len {
        let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') else {
            break;
        };
        let lt = pos + rel_lt;
        if let Some(after_skip) = skip_comment_or_raw_block(bytes, lt) {
            pos = after_skip;
            continue;
        }
        let Some((tag_name, is_closing, attrs_slice, after_gt)) = parse_html_tag(inner, lt) else {
            pos = lt + 1;
            continue;
        };
        pos = after_gt;
        if is_closing || !tag_name.eq_ignore_ascii_case("option") {
            continue;
        }
        let attrs = parse_html_attrs(attrs_slice);
        let (opt_inner, next_pos) =
            read_until_closing_tag(inner, pos, "option").unwrap_or((&inner[pos..], len));
        pos = next_pos;

        let val = get_attr(&attrs, "value")
            .map(decode_html_entities)
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| collapse_whitespace(&decode_html_entities(&strip_tags(opt_inner))));
        if has_truthy_bool_attr(&attrs, "selected") && selected_default.is_none() {
            selected_default = Some(val.clone());
        }
        if !val.is_empty() && !values.contains(&val) {
            values.push(val);
        }
    }

    (values, selected_default)
}

fn skip_comment_or_raw_block(bytes: &[u8], lt: usize) -> Option<usize> {
    let rest = &bytes[lt..];
    if rest.starts_with(b"<!--") {
        let end = rest[4..]
            .windows(3)
            .position(|w| w == b"-->")
            .map(|i| lt + 4 + i + 3)
            .unwrap_or(bytes.len());
        return Some(end);
    }
    for raw_tag in [b"script".as_slice(), b"style".as_slice()] {
        if rest.len() > 1 + raw_tag.len()
            && rest[1..1 + raw_tag.len()].eq_ignore_ascii_case(raw_tag)
            && matches!(
                rest[1 + raw_tag.len()],
                b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'
            )
        {
            if let Some(gt) = find_tag_end(bytes, lt + 1) {
                let close_start = gt + 1;
                let mut i = close_start;
                while i + 2 + raw_tag.len() < bytes.len() {
                    if bytes[i] == b'<'
                        && bytes[i + 1] == b'/'
                        && bytes[i + 2..i + 2 + raw_tag.len()].eq_ignore_ascii_case(raw_tag)
                    {
                        if let Some(close_gt) = find_tag_end(bytes, i + 2 + raw_tag.len()) {
                            return Some(close_gt + 1);
                        }
                    }
                    i += 1;
                }
                return Some(bytes.len());
            }
        }
    }
    None
}

fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(i),
                _ => {}
            },
        }
        i += 1;
    }
    None
}

fn parse_html_tag(html: &str, lt: usize) -> Option<(&str, bool, &str, usize)> {
    let bytes = html.as_bytes();
    let gt = find_tag_end(bytes, lt + 1)?;
    let mut i = lt + 1;
    if i >= gt {
        return None;
    }
    if bytes[i] == b'!' || bytes[i] == b'?' {
        return None;
    }
    let is_closing = bytes[i] == b'/';
    if is_closing {
        i += 1;
    }
    while i < gt && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let name_start = i;
    while i < gt && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' {
        i += 1;
    }
    if name_start == i {
        return None;
    }
    let tag_name = &html[name_start..i];
    let mut attrs_end = gt;
    while attrs_end > i
        && (bytes[attrs_end - 1].is_ascii_whitespace() || bytes[attrs_end - 1] == b'/')
    {
        attrs_end -= 1;
    }
    let attrs_slice = &html[i..attrs_end];
    Some((tag_name, is_closing, attrs_slice, gt + 1))
}

fn read_until_closing_tag<'a>(
    html: &'a str,
    start: usize,
    tag_name: &str,
) -> Option<(&'a str, usize)> {
    let bytes = html.as_bytes();
    let mut pos = start;
    while pos < bytes.len() {
        let rel_lt = bytes[pos..].iter().position(|&b| b == b'<')?;
        let lt = pos + rel_lt;
        if let Some((name, is_closing, _, after_gt)) = parse_html_tag(html, lt) {
            if is_closing && name.eq_ignore_ascii_case(tag_name) {
                return Some((&html[start..lt], after_gt));
            }
            pos = after_gt;
        } else {
            pos = lt + 1;
        }
    }
    None
}

fn parse_html_attrs(input: &str) -> Vec<(&str, Option<&str>)> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut attrs = Vec::new();

    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let name_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'/' {
            i += 1;
        }
        let name = &input[name_start..i];
        if name.is_empty() {
            i += 1;
            continue;
        }
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len {
                attrs.push((name, Some("")));
                break;
            }
            let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < len && bytes[i] != q {
                    i += 1;
                }
                let slice = &input[val_start..i];
                if i < len {
                    i += 1;
                }
                slice
            } else {
                let val_start = i;
                while i < len && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                &input[val_start..i]
            };
            attrs.push((name, Some(val)));
        } else {
            attrs.push((name, None));
        }
    }

    attrs
}

fn get_attr<'a>(attrs: &[(&'a str, Option<&'a str>)], target: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(target))
        .and_then(|(_, v)| *v)
}

fn has_truthy_bool_attr(attrs: &[(&str, Option<&str>)], target: &str) -> bool {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(target))
        .is_some_and(|(_, v)| match v {
            None => true,
            Some(s) => {
                let trimmed = s.trim();
                !trimmed.eq_ignore_ascii_case("false") && trimmed != "0"
            }
        })
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}
