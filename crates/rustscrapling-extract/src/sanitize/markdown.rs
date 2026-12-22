//! Markdown output, tables and math included.

use super::*;

const MAX_MD_TABLE_SPAN: usize = 64;

fn parse_md_colspan(attr: Option<&str>) -> usize {
    attr.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1)
        .min(MAX_MD_TABLE_SPAN)
}

fn parse_md_rowspan(attr: Option<&str>, remaining_rows: usize) -> usize {
    match attr.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) => remaining_rows.clamp(1, MAX_MD_TABLE_SPAN),
        Some(n) => n.min(MAX_MD_TABLE_SPAN),
        None => 1,
    }
}

/// Format raw LaTeX string into `$...$` (inline) or `$$...$$` (block),
/// avoiding double-wrapping when delimiters are already present.
pub(crate) fn format_latex_math(raw: &str, is_block: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if (trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() >= 4)
        || (trimmed.starts_with('$') && trimmed.ends_with('$') && trimmed.len() >= 2)
    {
        return trimmed.to_owned();
    }
    if is_block {
        format!("$${trimmed}$$")
    } else {
        format!("${trimmed}$")
    }
}

fn is_display_math_element(dom: &Dom, id: NodeId) -> bool {
    let node = dom.node(id);
    if dom
        .attr(id, "display")
        .is_some_and(|v| v.eq_ignore_ascii_case("block"))
        || dom
            .attr(id, "mode")
            .is_some_and(|v| v.eq_ignore_ascii_case("display"))
        || dom
            .attr(id, "data-display")
            .is_some_and(|v| v.eq_ignore_ascii_case("block") || v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if matches!(node.tag.as_ref(), "div" | "p" | "section" | "figure") {
        return true;
    }
    if let Some(cls) = dom.attr(id, "class") {
        let lower = cls.to_ascii_lowercase();
        if lower.contains("display")
            || lower.contains("math-block")
            || lower.contains("katex-display")
        {
            return true;
        }
    }
    if let Some(parent) = dom.parent(id) {
        if let Some(cls) = dom.attr(parent, "class") {
            let lower = cls.to_ascii_lowercase();
            if lower.contains("katex-display") || lower.contains("mathjax_display") {
                return true;
            }
        }
    }
    false
}

/// Extract LaTeX math from `<math>` (via `<annotation encoding="application/x-tex">`,
/// `data-latex`, `alttext`, or non-annotation MathML fallback) or any element with
/// `data-latex`. Returns `(formatted_latex, is_block)`.
pub(crate) fn extract_element_math_latex(dom: &Dom, id: NodeId) -> Option<(String, bool)> {
    let node = dom.node(id);
    if node.kind != NodeKind::Element {
        return None;
    }
    let tag = node.tag.as_ref();

    // 1. Explicit `data-latex` attribute on any element (KaTeX, MathJax, Notion, etc.)
    if let Some(latex) = dom
        .attr(id, "data-latex")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let is_block = is_display_math_element(dom, id);
        return Some((format_latex_math(latex, is_block), is_block));
    }

    if tag != "math" {
        return None;
    }

    let is_block = is_display_math_element(dom, id);

    // 2. `<annotation encoding="application/x-tex">` (or any encoding containing tex/latex)
    let mut stack: Vec<NodeId> = dom.children(id).iter().copied().rev().collect();
    while let Some(cur) = stack.pop() {
        let cn = dom.node(cur);
        if cn.kind == NodeKind::Element {
            if cn.tag.as_ref() == "annotation" {
                let enc = dom.attr(cur, "encoding").unwrap_or("");
                let enc_lower = enc.to_ascii_lowercase();
                if enc_lower.contains("tex") || enc_lower.contains("latex") {
                    let tex = dom.text_content(cur);
                    let trimmed = tex.trim();
                    if !trimmed.is_empty() {
                        return Some((format_latex_math(trimmed, is_block), is_block));
                    }
                }
            }
            for &ch in dom.children(cur).iter().rev() {
                stack.push(ch);
            }
        }
    }

    // 3. `<math alttext="...">` fallback (common on Wikipedia / MathML)
    if let Some(alt) = dom
        .attr(id, "alttext")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some((format_latex_math(alt, is_block), is_block));
    }

    // 4. Plain MathML text fallback (skipping `<annotation>` / `<annotation-xml>`).
    let mut fallback = String::new();
    let mut fstack: Vec<NodeId> = dom.children(id).iter().copied().rev().collect();
    while let Some(cur) = fstack.pop() {
        let cn = dom.node(cur);
        match cn.kind {
            NodeKind::Text => {
                let t = cn.data.trim();
                if !t.is_empty() {
                    if !fallback.is_empty() {
                        fallback.push(' ');
                    }
                    fallback.push_str(t);
                }
            }
            NodeKind::Element if !matches!(cn.tag.as_ref(), "annotation" | "annotation-xml") => {
                for &ch in dom.children(cur).iter().rev() {
                    fstack.push(ch);
                }
            }
            _ => {}
        }
    }
    if fallback.is_empty() {
        None
    } else {
        Some((format_latex_math(&fallback, is_block), is_block))
    }
}

/// Whether a kept `<table>` sits anywhere below `id`.
fn contains_table(dom: &Dom, excluded: &Exclusions, id: NodeId) -> bool {
    let mut stack: Vec<NodeId> = dom.children(id).to_vec();
    while let Some(cur) = stack.pop() {
        if excluded.contains(cur) || !dom.node(cur).is_element() {
            continue;
        }
        if dom.node(cur).tag == "table" {
            return true;
        }
        stack.extend_from_slice(dom.children(cur));
    }
    false
}

/// A table that arranges the page rather than data: it holds other tables and
/// has no header cell of its own. A pipe table cannot nest, so its cells are
/// rendered as blocks and the inner tables keep their own grids.
fn is_layout_table(dom: &Dom, excluded: &Exclusions, table_id: NodeId) -> bool {
    let has_own_header = || {
        let mut stack: Vec<NodeId> = dom.children(table_id).to_vec();
        while let Some(cur) = stack.pop() {
            if excluded.contains(cur) || !dom.node(cur).is_element() {
                continue;
            }
            match dom.node(cur).tag.as_ref() {
                "th" => return true,
                "thead" | "tbody" | "tfoot" | "tr" => stack.extend_from_slice(dom.children(cur)),
                _ => {}
            }
        }
        false
    };
    contains_table(dom, excluded, table_id) && !has_own_header()
}

/// Render an HTML `<table>` to a rectangular Markdown pipe table with full
/// `colspan` and `rowspan` expansion so no cells are silently dropped.
fn render_markdown_table_grid(
    dom: &Dom,
    excluded: &Exclusions,
    table_id: NodeId,
    base_url: Option<&ParsedBaseUrl>,
) -> Option<String> {
    #[derive(Clone)]
    struct MdGridCell {
        text: String,
        is_th: bool,
    }

    // Collect direct rows in logical section order: thead -> tbody/tr -> tfoot.
    let mut rows: Vec<(bool, NodeId)> = Vec::new(); // (in_thead, tr_id)
    let mut body_rows: Vec<(bool, NodeId)> = Vec::new();
    let mut foot_rows: Vec<(bool, NodeId)> = Vec::new();

    for &child in dom.children(table_id) {
        if excluded.contains(child) || !dom.node(child).is_element() {
            continue;
        }
        match dom.node(child).tag.as_ref() {
            "thead" => {
                for &tr in dom.children(child) {
                    if !excluded.contains(tr)
                        && dom.node(tr).is_element()
                        && dom.node(tr).tag == "tr"
                    {
                        rows.push((true, tr));
                    }
                }
            }
            "tbody" => {
                for &tr in dom.children(child) {
                    if !excluded.contains(tr)
                        && dom.node(tr).is_element()
                        && dom.node(tr).tag == "tr"
                    {
                        body_rows.push((false, tr));
                    }
                }
            }
            "tfoot" => {
                for &tr in dom.children(child) {
                    if !excluded.contains(tr)
                        && dom.node(tr).is_element()
                        && dom.node(tr).tag == "tr"
                    {
                        foot_rows.push((false, tr));
                    }
                }
            }
            "tr" => body_rows.push((false, child)),
            _ => {}
        }
    }
    rows.extend(body_rows);
    rows.extend(foot_rows);

    if rows.is_empty() {
        return None;
    }

    let mut grid: Vec<Vec<Option<MdGridCell>>> = Vec::new();
    let mut row_in_thead: Vec<bool> = Vec::new();

    for (r_idx, &(in_thead, tr_id)) in rows.iter().enumerate() {
        while grid.len() <= r_idx {
            grid.push(Vec::new());
            row_in_thead.push(in_thead);
        }
        row_in_thead[r_idx] = in_thead;

        let mut c_idx = 0usize;
        for &cell_id in dom.children(tr_id) {
            if excluded.contains(cell_id) || !dom.node(cell_id).is_element() {
                continue;
            }
            let tag = dom.node(cell_id).tag.as_ref();
            if tag != "td" && tag != "th" {
                continue;
            }
            let colspan = parse_md_colspan(dom.attr(cell_id, "colspan"));
            let rowspan = parse_md_rowspan(dom.attr(cell_id, "rowspan"), rows.len() - r_idx);
            let cell_md = render_table_cell_md(dom, excluded, cell_id, base_url);

            while c_idx < grid[r_idx].len() && grid[r_idx][c_idx].is_some() {
                c_idx += 1;
            }

            let entry = MdGridCell {
                text: cell_md,
                is_th: tag == "th",
            };
            // A cell holding a whole table fills only its first slot: copying
            // it into every spanned slot multiplies at each nesting level.
            let spanned = if colspan * rowspan > 1 && contains_table(dom, excluded, cell_id) {
                MdGridCell {
                    text: String::new(),
                    is_th: entry.is_th,
                }
            } else {
                entry.clone()
            };
            for r_off in 0..rowspan {
                let tr = r_idx + r_off;
                while grid.len() <= tr {
                    grid.push(Vec::new());
                    row_in_thead.push(in_thead);
                }
                let needed = c_idx + colspan;
                if grid[tr].len() < needed {
                    grid[tr].resize(needed, None);
                }
                for c_off in 0..colspan {
                    if grid[tr][c_idx + c_off].is_none() {
                        let first = r_off == 0 && c_off == 0;
                        let cell = if first { &entry } else { &spanned };
                        grid[tr][c_idx + c_off] = Some(cell.clone());
                    }
                }
            }
            c_idx += colspan;
        }
    }

    let num_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
    if num_cols == 0 {
        return None;
    }

    // Filter out completely empty rows and pad all rows to `num_cols`.
    let mut final_rows: Vec<(bool, bool, Vec<String>)> = Vec::new(); // (in_thead, all_th, cells)
    for (in_thead, mut row) in row_in_thead.into_iter().zip(grid) {
        row.resize(num_cols, None);
        let mut all_th = true;
        let mut has_content = false;
        let mut texts = Vec::with_capacity(num_cols);
        for cell_opt in row {
            match cell_opt {
                Some(cell) => {
                    if !cell.is_th {
                        all_th = false;
                    }
                    if has_non_unicode_ws(&cell.text) {
                        has_content = true;
                    }
                    texts.push(cell.text);
                }
                None => {
                    all_th = false;
                    texts.push(String::new());
                }
            }
        }
        if has_content {
            final_rows.push((in_thead, all_th, texts));
        }
    }

    if final_rows.is_empty() {
        return None;
    }

    let mut out = String::with_capacity(final_rows.len() * num_cols * 16);
    let mut emitted_sep = false;

    for (idx, (in_thead, all_th, cells)) in final_rows.iter().enumerate() {
        out.push('|');
        for cell in cells {
            out.push(' ');
            out.push_str(cell);
            out.push_str(" |");
        }
        out.push('\n');
        // Emit header separator after the last thead row, or after an all-th first row.
        let next_is_thead = final_rows
            .get(idx + 1)
            .is_some_and(|(next_th, _, _)| *next_th);
        if !emitted_sep && ((*in_thead && !next_is_thead) || (!*in_thead && *all_th && idx == 0)) {
            out.push('|');
            for _ in 0..num_cols {
                out.push_str(" --- |");
            }
            out.push('\n');
            emitted_sep = true;
        }
    }

    if out.ends_with('\n') {
        out.pop();
    }
    Some(out)
}

fn render_table_cell_md(
    dom: &Dom,
    excluded: &Exclusions,
    cell_id: NodeId,
    base_url: Option<&ParsedBaseUrl>,
) -> String {
    let mut parts = Vec::new();
    for &child in dom.children(cell_id) {
        if excluded.contains(child) {
            continue;
        }
        let rendered = dom_to_markdown_with_base(dom, excluded, child, base_url);
        if !rendered.is_empty() {
            parts.push(rendered);
        }
    }
    let joined = parts.join(" ");
    let mut cleaned = String::with_capacity(joined.len());
    let mut prev_space = true;
    for ch in joined.chars() {
        if ch == '\n' || ch == '\r' || ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else if ch == '|' {
            cleaned.push_str("\\|");
            prev_space = false;
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    if cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned
}

/// Single-pass iterative DOM-to-Markdown converter.
///
/// Mirrors `sanitized_html` sanitization rules directly on `rustscrapling_dom::Dom`
/// without serializing intermediate HTML or re-parsing with `html5ever`.
pub(crate) fn dom_to_markdown_with_base(
    dom: &Dom,
    excluded: &Exclusions,
    id: NodeId,
    base_url: Option<&ParsedBaseUrl>,
) -> String {
    #[derive(Clone, Copy)]
    enum ListKind {
        Ul,
        Ol(usize),
    }

    struct MdWriter {
        out: String,
        pending_newlines: usize,
        pending_space: bool,
        blockquote_depth: usize,
        inline_depth: usize,
        code_depth: usize,
        list_stack: Vec<ListKind>,
    }

    impl MdWriter {
        #[inline]
        fn flush_breaks(&mut self) {
            if self.out.is_empty() {
                self.pending_newlines = 0;
                self.pending_space = false;
                return;
            }
            if self.pending_newlines > 0 {
                let n = self.pending_newlines.min(2);
                for _ in 0..n {
                    self.out.push('\n');
                    if self.blockquote_depth > 0 {
                        for _ in 0..self.blockquote_depth {
                            self.out.push_str("> ");
                        }
                    }
                }
                self.pending_newlines = 0;
                self.pending_space = false;
            } else if self.pending_space {
                if !matches!(self.out.as_bytes().last(), Some(b' ' | b'\n')) {
                    self.out.push(' ');
                }
                self.pending_space = false;
            }
        }

        #[inline]
        fn push_block_break(&mut self, n: usize) {
            if self.inline_depth == 0 && !self.out.is_empty() {
                self.pending_newlines = self.pending_newlines.max(n);
                self.pending_space = false;
            }
        }

        fn push_text(&mut self, raw: &str) {
            if self.code_depth > 0 {
                if raw.is_empty() {
                    return;
                }
                self.flush_breaks();
                self.out.push_str(raw);
                return;
            }
            let bytes = raw.as_bytes();
            let len = bytes.len();
            if len == 0 {
                return;
            }
            let starts_ws = unicode_ws_len_at(bytes, 0) != 0;
            let ends_ws = ends_with_unicode_ws(bytes);
            if starts_ws && self.pending_newlines == 0 && !self.out.is_empty() {
                self.pending_space = true;
            }
            let mut i = 0;
            let mut wrote_any = false;
            while i < len {
                while i < len {
                    let ws = unicode_ws_len_at(bytes, i);
                    if ws == 0 {
                        break;
                    }
                    i += ws;
                }
                if i >= len {
                    break;
                }
                let start = i;
                while i < len {
                    let ws = unicode_ws_len_at(bytes, i);
                    if ws != 0 {
                        if bytes[i] == b' ' && i + 1 < len && unicode_ws_len_at(bytes, i + 1) == 0 {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                if !wrote_any {
                    self.flush_breaks();
                } else {
                    self.out.push(' ');
                }
                self.out.push_str(&raw[start..i]);
                wrote_any = true;
            }
            if ends_ws && self.pending_newlines == 0 && !self.out.is_empty() {
                self.pending_space = true;
            }
        }
    }

    enum Frame<'a> {
        Enter(NodeId, usize),
        CloseBlock(usize),
        CloseHeading,
        CloseWrap(&'static str, usize, usize), // (close_marker, start_len_before_open, open_len)
        CloseCode(usize, usize),
        CloseLink(Option<SafeUrl<'a>>, Option<&'a str>, usize, usize),
        CloseQ,
        CloseBlockquote,
        CloseList,
        CloseLi,
    }

    let mut w = MdWriter {
        out: String::with_capacity(4096.max(dom.nodes.len() * 12)),
        pending_newlines: 0,
        pending_space: false,
        blockquote_depth: 0,
        inline_depth: 0,
        code_depth: 0,
        list_stack: Vec::with_capacity(8),
    };

    let mut pre_buf = String::new();
    let mut pre_stack = Vec::new();
    let mut link_stack = Vec::new();
    let mut link_text = String::new();
    let mut stack = Vec::with_capacity(64);
    stack.push(Frame::Enter(id, 0));

    while let Some(frame) = stack.pop() {
        match frame {
            Frame::CloseBlock(n) => {
                w.push_block_break(n);
            }
            Frame::CloseHeading => {
                w.inline_depth = w.inline_depth.saturating_sub(1);
                w.pending_space = false;
                w.push_block_break(2);
            }
            Frame::CloseWrap(marker, before_open, after_open) => {
                if w.out.len() <= after_open {
                    w.out.truncate(before_open);
                } else {
                    w.pending_space = false;
                    w.out.push_str(marker);
                }
            }
            Frame::CloseCode(before_open, after_open) => {
                w.code_depth = w.code_depth.saturating_sub(1);
                if w.out.len() <= after_open {
                    w.out.truncate(before_open);
                } else {
                    w.out.push('`');
                }
            }
            Frame::CloseLink(href, title, before_open, after_open) => {
                if w.out.len() <= after_open {
                    w.out.truncate(before_open);
                } else if let Some(url) = href {
                    w.pending_space = false;
                    w.out.push_str("](");
                    url.push_into(&mut w.out);
                    if let Some(t) = title {
                        w.out.push_str(" \"");
                        for c in t.chars() {
                            if c == '"' {
                                w.out.push_str("\\\"");
                            } else {
                                w.out.push(c);
                            }
                        }
                        w.out.push('"');
                    }
                    w.out.push(')');
                }
            }
            Frame::CloseQ => {
                w.out.push('"');
            }
            Frame::CloseBlockquote => {
                w.blockquote_depth = w.blockquote_depth.saturating_sub(1);
                w.push_block_break(2);
            }
            Frame::CloseList => {
                w.list_stack.pop();
                if w.list_stack.is_empty() {
                    w.push_block_break(2);
                } else {
                    w.push_block_break(1);
                }
            }
            Frame::CloseLi => {
                w.push_block_break(1);
            }
            Frame::Enter(cur, depth) => {
                if excluded.contains(cur) {
                    continue;
                }
                let node = dom.node(cur);
                match node.kind {
                    NodeKind::Text => {
                        w.push_text(&node.data);
                        continue;
                    }
                    NodeKind::Element => {}
                    _ => continue,
                }
                let tag = node.tag.as_ref();
                // Preserve LaTeX math from `<math>`, `<annotation encoding="application/x-tex">`,
                // and `data-latex` attributes without garbling presentation MathML.
                if tag == "math"
                    || (!node.attrs.is_empty() && dom.attr(cur, "data-latex").is_some())
                {
                    if let Some((latex, is_block)) = extract_element_math_latex(dom, cur) {
                        if is_block && w.inline_depth == 0 {
                            w.push_block_break(2);
                            w.flush_breaks();
                            w.out.push_str(&latex);
                            w.push_block_break(2);
                        } else {
                            w.flush_breaks();
                            w.out.push_str(&latex);
                        }
                        continue;
                    }
                }
                if tag == "pre" {
                    let code =
                        flatten_pre_text_into(dom, excluded, cur, &mut pre_buf, &mut pre_stack);
                    if !code.is_empty() {
                        w.push_block_break(2);
                        w.flush_breaks();
                        let mut max_run = 0usize;
                        let mut run = 0usize;
                        for b in code.bytes() {
                            if b == b'`' {
                                run += 1;
                                max_run = max_run.max(run);
                            } else {
                                run = 0;
                            }
                        }
                        let fence_len = (max_run + 1).max(3);
                        for _ in 0..fence_len {
                            w.out.push('`');
                        }
                        if let Some(lang) = code_language(dom, cur) {
                            w.out.push_str(lang);
                        }
                        w.out.push('\n');
                        w.out.push_str(code);
                        if !code.ends_with('\n') {
                            w.out.push('\n');
                        }
                        for _ in 0..fence_len {
                            w.out.push('`');
                        }
                        w.push_block_break(2);
                    }
                    continue;
                }
                if tag == "img" {
                    if is_badge_or_tracking_img(dom, cur, base_url) {
                        continue;
                    }
                    if let Some(src) = dom
                        .attr(cur, "src")
                        .and_then(|s| safe_url_ref_with_base(s, base_url))
                    {
                        let alt = dom.attr(cur, "alt").unwrap_or("");
                        w.flush_breaks();
                        w.out.push_str("![");
                        w.out.push_str(alt);
                        w.out.push_str("](");
                        src.push_into(&mut w.out);
                        if let Some(title) = dom.attr(cur, "title").filter(|t| !t.is_empty()) {
                            w.out.push_str(" \"");
                            w.out.push_str(title);
                            w.out.push('"');
                        }
                        w.out.push(')');
                    }
                    continue;
                }
                if tag == "a" {
                    if is_badge_only_link(dom, excluded, cur, base_url, &mut link_stack)
                        || is_permalink_anchor_link(
                            dom,
                            excluded,
                            cur,
                            &mut link_text,
                            &mut link_stack,
                        )
                    {
                        continue;
                    }
                    if is_heading_self_anchor_link(dom, cur, base_url) {
                        for &child in dom.children(cur).iter().rev() {
                            stack.push(Frame::Enter(child, depth + 1));
                        }
                        continue;
                    }
                    let safe_href = dom
                        .attr(cur, "href")
                        .and_then(|h| safe_url_ref_with_base(h, base_url));
                    if let Some(href) = safe_href {
                        w.flush_breaks();
                        let before = w.out.len();
                        w.out.push('[');
                        let after = w.out.len();
                        let title = dom.attr(cur, "title").filter(|t| !t.is_empty());
                        stack.push(Frame::CloseLink(Some(href), title, before, after));
                    }
                    for &child in dom.children(cur).iter().rev() {
                        stack.push(Frame::Enter(child, depth + 1));
                    }
                    continue;
                }
                if tag == "br" {
                    if w.inline_depth > 0 {
                        w.pending_space = true;
                    } else if !w.out.is_empty() {
                        w.out.push_str("  \n");
                        w.pending_newlines = 0;
                        w.pending_space = false;
                    }
                    continue;
                }
                if tag == "hr" {
                    w.push_block_break(2);
                    w.flush_breaks();
                    w.out.push_str("---");
                    w.push_block_break(2);
                    continue;
                }

                // Depth cap matching sanitized_html
                if depth >= MAX_HTML_NESTING_DEPTH {
                    for &child in dom.children(cur).iter().rev() {
                        stack.push(Frame::Enter(child, depth));
                    }
                    continue;
                }

                match tag {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        let level = (tag.as_bytes()[1] - b'0') as usize;
                        w.push_block_break(2);
                        w.flush_breaks();
                        for _ in 0..level {
                            w.out.push('#');
                        }
                        w.out.push(' ');
                        w.inline_depth += 1;
                        stack.push(Frame::CloseHeading);
                    }
                    "p" | "div" | "section" | "article" | "main" | "figure" | "figcaption"
                    | "details" | "summary" | "dl" | "dt" | "dd" => {
                        w.push_block_break(2);
                        stack.push(Frame::CloseBlock(2));
                    }
                    "blockquote" => {
                        w.push_block_break(2);
                        w.flush_breaks();
                        w.blockquote_depth += 1;
                        w.out.push_str("> ");
                        stack.push(Frame::CloseBlockquote);
                    }
                    "ul" => {
                        if w.list_stack.is_empty() {
                            w.push_block_break(2);
                        } else {
                            w.push_block_break(1);
                        }
                        w.list_stack.push(ListKind::Ul);
                        stack.push(Frame::CloseList);
                    }
                    "ol" => {
                        if w.list_stack.is_empty() {
                            w.push_block_break(2);
                        } else {
                            w.push_block_break(1);
                        }
                        let start = dom
                            .attr(cur, "start")
                            .and_then(|s| s.trim().parse::<usize>().ok())
                            .unwrap_or(1);
                        w.list_stack.push(ListKind::Ol(start));
                        stack.push(Frame::CloseList);
                    }
                    "li" => {
                        w.push_block_break(1);
                        w.flush_breaks();
                        let indent = w.list_stack.len().saturating_sub(1);
                        for _ in 0..indent {
                            w.out.push_str("  ");
                        }
                        match w.list_stack.last_mut() {
                            Some(ListKind::Ol(n)) => {
                                push_usize(*n, &mut w.out);
                                w.out.push_str(". ");
                                *n += 1;
                            }
                            _ => w.out.push_str("* "),
                        }
                        stack.push(Frame::CloseLi);
                    }
                    "strong" | "b" => {
                        w.flush_breaks();
                        let before = w.out.len();
                        w.out.push_str("**");
                        let after = w.out.len();
                        stack.push(Frame::CloseWrap("**", before, after));
                    }
                    "em" | "i" => {
                        w.flush_breaks();
                        let before = w.out.len();
                        w.out.push('*');
                        let after = w.out.len();
                        stack.push(Frame::CloseWrap("*", before, after));
                    }
                    "del" | "s" => {
                        w.flush_breaks();
                        let before = w.out.len();
                        w.out.push_str("~~");
                        let after = w.out.len();
                        stack.push(Frame::CloseWrap("~~", before, after));
                    }
                    "code" | "kbd" | "samp" | "var" => {
                        w.flush_breaks();
                        let before = w.out.len();
                        w.out.push('`');
                        let after = w.out.len();
                        w.code_depth += 1;
                        stack.push(Frame::CloseCode(before, after));
                    }
                    "q" => {
                        w.flush_breaks();
                        w.out.push('"');
                        stack.push(Frame::CloseQ);
                    }
                    "table" => {
                        let grid = if is_layout_table(dom, excluded, cur) {
                            None
                        } else {
                            render_markdown_table_grid(dom, excluded, cur, base_url)
                        };
                        w.push_block_break(2);
                        if let Some(table_md) = grid {
                            for &child in dom.children(cur) {
                                if dom.node(child).tag == "caption" && !excluded.contains(child) {
                                    let caption =
                                        dom_to_markdown_with_base(dom, excluded, child, base_url);
                                    if !caption.is_empty() {
                                        w.flush_breaks();
                                        w.out.push_str(&caption);
                                        w.push_block_break(2);
                                    }
                                }
                            }
                            w.flush_breaks();
                            w.out.push_str(&table_md);
                            w.push_block_break(2);
                            continue;
                        }
                        stack.push(Frame::CloseBlock(2));
                    }
                    // Reached only below a table that has no grid of its own.
                    "caption" | "tr" | "td" | "th" => {
                        w.push_block_break(2);
                        stack.push(Frame::CloseBlock(2));
                    }
                    _ => {}
                }

                for &child in dom.children(cur).iter().rev() {
                    stack.push(Frame::Enter(child, depth + 1));
                }
            }
        }
    }

    while w.out.ends_with('\n') || w.out.ends_with(' ') {
        w.out.pop();
    }
    w.out
}

#[inline]
fn push_usize(mut n: usize, out: &mut String) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    // SAFETY: `buf[i..]` contains only ASCII digits `'0'..='9'`.
    out.push_str(unsafe { std::str::from_utf8_unchecked(&buf[i..]) });
}

#[cfg(test)]
mod nested_table_tests {
    /// Hacker News shape: the page is one table, the stories are another one
    /// inside its cell (#479).
    #[test]
    fn layout_table_keeps_the_tables_inside_its_cells() {
        let md = crate::markdown(
            r#"<body><center><table id="main">
              <tr><td><table><tr><td><a href="https://example.com/nav">Nav</a></td></tr></table></td></tr>
              <tr><td><table>
                <tr><td>1.</td><td><a href="https://example.com/1">First story</a></td></tr>
                <tr><td>2.</td><td><a href="https://example.com/2">Second story</a></td></tr>
              </table></td></tr>
              <tr><td>Footer links</td></tr>
            </table></center></body>"#,
        )
        .unwrap();
        assert_eq!(
            md,
            "| [Nav](https://example.com/nav) |\n\n\
             | 1. | [First story](https://example.com/1) |\n\
             | 2. | [Second story](https://example.com/2) |\n\n\
             Footer links"
        );
    }

    #[test]
    fn article_in_a_layout_cell_keeps_its_data_table_and_headings() {
        let md = crate::markdown(
            "<body><table><tr><td><h1>お知らせ</h1><p>一つ目の段落。</p>\
             <table><tr><th>日付</th><th>内容</th></tr><tr><td>12月18日</td><td>説明会</td></tr></table>\
             <p>二つ目の段落。</p></td></tr></table></body>",
        )
        .unwrap();
        assert_eq!(
            md,
            "# お知らせ\n\n一つ目の段落。\n\n\
             | 日付 | 内容 |\n| --- | --- |\n| 12月18日 | 説明会 |\n\n\
             二つ目の段落。"
        );
    }

    /// A table with header cells stays a grid; the inner table's text moves
    /// into its cell, once, however many columns the cell spans.
    #[test]
    fn data_table_keeps_its_grid_and_the_inner_table_text() {
        for wrap in [("", ""), ("<div>", "</div>")] {
            let md = crate::markdown(&format!(
                "<body><table><tr><th>Key</th><th>Value</th><th>Note</th></tr>\
                 <tr><td>Ports</td><td colspan=\"2\">{}<table><tr><td>inner-a</td><td>inner-b</td></tr></table>{}</td></tr>\
                 </table></body>",
                wrap.0, wrap.1
            ))
            .unwrap();
            assert!(
                md.starts_with("| Key | Value | Note |\n| --- | --- | --- |\n| Ports |"),
                "{md}"
            );
            assert_eq!(md.matches("inner-a").count(), 1, "{md}");
            assert_eq!(md.matches("inner-b").count(), 1, "{md}");
        }
    }

    #[test]
    fn caption_is_kept_above_the_grid() {
        let md = crate::markdown(
            "<body><table><caption>Opening hours</caption>\
             <tr><th>Day</th></tr><tr><td>Monday</td></tr></table></body>",
        )
        .unwrap();
        assert_eq!(md, "Opening hours\n\n| Day |\n| --- |\n| Monday |");
    }
}

#[cfg(test)]
mod markdown_cleanup_tests {
    use crate::{extract, ExtractOptions};

    #[test]
    fn code_blocks_preserve_original_newlines_without_blank_line_inflation() {
        let html = r#"
        <html><body><article>
          <h1>Quick Start</h1>
          <p>Create a button component in React to verify code block formatting.</p>
          <pre><code class="language-jsx"><div class="cm-line"><span>function</span> MyButton() {</div><div class="cm-line">  return (</div><div class="cm-line">    &lt;button&gt;I'm a button&lt;/button&gt;</div><div class="cm-line">  );</div><div class="cm-line">}</div></code></pre>
          <pre><code><span>line1</span><br><span>line2</span><br><span>line3</span></code></pre>
        </article></body></html>
        "#;
        let page = extract(html, ExtractOptions::default()).expect("extract");
        assert!(
            page.markdown.contains(
                "function MyButton() {\n  return (\n    <button>I'm a button</button>\n  );\n}"
            ),
            "unexpected markdown:\n{}",
            page.markdown
        );
        assert!(
            page.markdown.contains("line1\nline2\nline3"),
            "unexpected br-based code block:\n{}",
            page.markdown
        );
        assert!(
            !page.markdown.contains("function MyButton() {  \n"),
            "code block must not insert trailing double spaces:\n{}",
            page.markdown
        );
    }

    #[test]
    fn heading_self_anchor_links_and_cite_notes_are_cleaned() {
        let html = r##"<html><body><main>
            <h1><a class="header" href="#rpit-lifetime-capture-rules">RPIT lifetime capture rules</a></h1>
            <h2><a class="header" href="https://doc.rust-lang.org/edition-guide/rust-2024/rpit.html#summary">Summary</a></h2>
            <p>HTTP/3 uses QUIC<sup><a href="#cite_note-rfc9000-3">[3]</a></sup> over UDP.</p>
            <h3><a href="https://example.com/external">External Heading Link</a></h3>
        </main></body></html>"##;
        let out = crate::extract(
            html,
            crate::ExtractOptions {
                page_url: Some("https://doc.rust-lang.org/edition-guide/rust-2024/rpit.html"),
                ..Default::default()
            },
        )
        .expect("extract");
        let md = &out.markdown;
        assert!(
            md.contains("# RPIT lifetime capture rules"),
            "h1 unwrapped:
{md}"
        );
        assert!(
            md.contains("## Summary"),
            "h2 unwrapped:
{md}"
        );
        assert!(
            !md.contains("#rpit-lifetime-capture-rules"),
            "self-anchor URL leaked:
{md}"
        );
        assert!(
            !md.contains("#cite_note-rfc9000-3"),
            "cite_note URL leaked:
{md}"
        );
        assert!(
            md.contains("https://example.com/external"),
            "external heading link lost:
{md}"
        );
    }

    #[test]
    fn permalink_anchor_links_are_omitted_from_markdown() {
        let html = r##"<html><body><main>
            <h2><a class="doc-anchor" href="#about-quic">§</a>About QUIC</h2>
            <p>QUIC is a multiplexed transport over UDP.<a href="https://www.rfc-editor.org/rfc/rfc9000.html#section-1">¶</a></p>
            <p>See <a href="https://www.rfc-editor.org/rfc/rfc9114.html">RFC 9114</a> for HTTP/3.<a href="#cite_ref-1">↑</a></p>
        </main></body></html>"##;
        let out = crate::extract(
            html,
            crate::ExtractOptions {
                page_url: Some("https://www.rfc-editor.org/rfc/rfc9000.html"),
                ..Default::default()
            },
        )
        .expect("extract");
        let md = &out.markdown;
        assert!(
            md.contains("About QUIC"),
            "heading lost:
{md}"
        );
        assert!(
            !md.contains('§'),
            "section glyph leaked:
{md}"
        );
        assert!(
            !md.contains('¶'),
            "pilcrow glyph leaked:
{md}"
        );
        assert!(
            !md.contains('↑'),
            "up-arrow glyph leaked:
{md}"
        );
        assert!(
            md.contains("[RFC 9114](https://www.rfc-editor.org/rfc/rfc9114.html)"),
            "real link lost:
{md}"
        );
    }

    #[test]
    fn badge_links_and_camo_urls_are_omitted_so_prose_comes_first() {
        let html = r#"
        <html><body><article>
          <p>
            <a href="https://github.com/iiinno/RustScrapling/actions"><img src="https://camo.githubusercontent.com/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/68747470733a2f2f696d672e736869656c64732e696f2f62616467652f43492d70617373696e672d677265656e" data-canonical-src="https://img.shields.io/badge/CI-passing-green" alt="CI"></a>
            <a href="https://crates.io/crates/rustscrapling"><img src="https://img.shields.io/crates/v/rustscrapling.svg" alt="Crates.io"></a>
            <a href="https://github.com/iiinno/RustScrapling/actions/workflows/ci.yml"><img src="https://github.com/iiinno/RustScrapling/actions/workflows/ci.yml/badge.svg" alt="Build"></a>
          </p>
          <h1>RustScrapling</h1>
          <p>High-performance Rust web scraping library with adaptive selectors and stealth browser support.</p>
          <p><img src="https://example.com/diagram.png" alt="Architecture diagram"></p>
          <p><img src="https://camo.githubusercontent.com/abcdef/73637265656e73686f74" data-canonical-src="https://example.com/screenshot.png" alt="Screenshot"></p>
        </article></body></html>
        "#;
        let page = extract(html, ExtractOptions::default()).expect("extract");
        assert!(
            !page
                .markdown
                .contains("camo.githubusercontent.com/0123456789"),
            "camo badge URL leaked into markdown:\n{}",
            page.markdown
        );
        assert!(
            !page.markdown.contains("img.shields.io"),
            "shields.io badge URL leaked into markdown:\n{}",
            page.markdown
        );
        assert!(
            !page.markdown.contains("badge.svg"),
            "workflow badge URL leaked into markdown:\n{}",
            page.markdown
        );
        assert!(
            page.markdown
                .contains("High-performance Rust web scraping library"),
            "article prose missing:\n{}",
            page.markdown
        );
        assert!(
            page.markdown.contains("https://example.com/diagram.png"),
            "regular content image should be preserved:\n{}",
            page.markdown
        );
        assert!(
            page.markdown.contains("camo.githubusercontent.com/abcdef"),
            "a README screenshot served through camo must be kept:\n{}",
            page.markdown
        );
    }

    #[test]
    fn unmarked_donation_newsletter_and_related_blocks_are_stripped_with_stats() {
        let html = r#"
        <html><body><article>
          <h1>Rust Memory Safety in Practice</h1>
          <div class="callout-top">
            <p>Support independent engineering journalism. Please donate today to keep our articles free.</p>
            <a href="https://example.org/donate">Donate now</a>
          </div>
          <p>Ownership and borrowing allow Rust programs to guarantee memory safety at compile time without relying on a tracing garbage collector or runtime reference counting in hot paths.</p>
          <p>In real production services, predictable tail latency comes from eliminating stop-the-world pauses while keeping heap allocations explicit and localized to well-defined arenas.</p>
          <div class="box-signup">
            <h3>Weekly Systems Digest</h3>
            <p>Subscribe to our newsletter for weekly Rust benchmarks and deep dives.</p>
            <form action="/join">
              <input type="email" placeholder="you@example.com">
              <button type="submit">Sign up</button>
            </form>
          </div>
          <div class="more-reading">
            <h3>Related Articles</h3>
            <ul>
              <li><a href="https://example.org/post-1">Understanding Pin and Unpin in Async Rust</a></li>
              <li><a href="https://example.org/post-2">Zero-Copy HTML Parsing Architecture</a></li>
              <li><a href="https://example.org/post-3">Lock-Free Queues Under Contention</a></li>
            </ul>
          </div>
          <div class="jp-support">
            <p>この記事が役に立ったら、ご寄付で活動を応援してください。</p>
            <a href="https://example.org/jp-donate">寄付する</a>
          </div>
        </article></body></html>
        "#;
        let page = extract(html, ExtractOptions::default()).expect("extract");

        // Main article prose is preserved.
        assert!(page.markdown.contains("Ownership and borrowing allow Rust"));
        assert!(page.markdown.contains("predictable tail latency"));
        assert!(page.text.contains("Ownership and borrowing allow Rust"));

        // Unmarked chrome blocks are stripped from both markdown and text.
        assert!(
            !page.markdown.contains("Donate now") && !page.text.contains("Donate now"),
            "donation banner leaked:\nmd:\n{}\ntext:\n{}",
            page.markdown,
            page.text
        );
        assert!(
            !page.markdown.contains("Weekly Systems Digest")
                && !page.text.contains("Weekly Systems Digest"),
            "newsletter signup leaked:\nmd:\n{}\ntext:\n{}",
            page.markdown,
            page.text
        );
        assert!(
            !page.markdown.contains("Related Articles") && !page.text.contains("Related Articles"),
            "related articles leaked:\nmd:\n{}\ntext:\n{}",
            page.markdown,
            page.text
        );
        assert!(
            !page.markdown.contains("ご寄付で活動を応援")
                && !page.text.contains("ご寄付で活動を応援"),
            "Japanese donation banner leaked:\nmd:\n{}\ntext:\n{}",
            page.markdown,
            page.text
        );

        // Stats record count and reasons.
        assert_eq!(
            page.stats.removed_chrome_blocks, 4,
            "stats={:?}",
            page.stats
        );
        assert_eq!(page.stats.removed_chrome_reasons.len(), 4);
        assert!(page
            .stats
            .removed_chrome_reasons
            .iter()
            .any(|r| r.contains("donation")));
        assert!(page
            .stats
            .removed_chrome_reasons
            .iter()
            .any(|r| r.contains("newsletter_signup")));
        assert!(page
            .stats
            .removed_chrome_reasons
            .iter()
            .any(|r| r.contains("related_articles")));
    }

    #[test]
    fn prose_mentioning_donate_or_subscribe_is_preserved_and_zero_stats_omitted_in_json() {
        let html = r#"
        <html><body><article>
          <h1>Open Source Sustainability</h1>
          <p>Many open-source foundations explain how companies can donate engineering time or subscribe to commercial support agreements so core maintainers can fund security audits, continuous integration runners, and long-term maintenance releases.</p>
          <p>When teams evaluate whether to subscribe to a hosted registry or donate directly to upstream crate authors, transparent governance and predictable release cadences matter far more than one-off sponsorship banners.</p>
        </article></body></html>
        "#;
        let page = extract(html, ExtractOptions::default()).expect("extract");

        assert!(
            page.markdown
                .contains("donate engineering time or subscribe"),
            "first prose paragraph was dropped:\n{}",
            page.markdown
        );
        assert!(
            page.markdown
                .contains("donate directly to upstream crate authors"),
            "second prose paragraph was dropped:\n{}",
            page.markdown
        );
        assert_eq!(page.stats.removed_chrome_blocks, 0);
        assert!(page.stats.removed_chrome_reasons.is_empty());

        let json = serde_json::to_string(&page.stats).expect("serialize stats");
        assert!(
            !json.contains("removed_chrome_blocks") && !json.contains("removed_chrome_reasons"),
            "zero chrome removal fields should be omitted from JSON: {json}"
        );
    }

    #[test]
    fn deeply_nested_html_does_not_stack_overflow_and_preserves_text() {
        let depth = 6000;
        let mut html = String::with_capacity(depth * 11 + 64);
        html.push_str("<!doctype html><html><body>");
        for _ in 0..depth {
            html.push_str("<div>");
        }
        html.push_str("<p>deep leaf prose preserved safely</p>");
        for _ in 0..depth {
            html.push_str("</div>");
        }
        html.push_str("</body></html>");
        let page = extract(&html, ExtractOptions::default()).expect("extract deeply nested HTML");
        assert!(
            page.text.contains("deep leaf prose preserved safely"),
            "missing text: {}",
            page.text
        );
        assert!(
            page.markdown.contains("deep leaf prose preserved safely"),
            "missing markdown: {}",
            page.markdown
        );
    }

    #[test]
    fn inline_style_with_multibyte_char_at_important_offset_does_not_panic() {
        // Minimal repro from #235: `ab朝日cdef` is 12 bytes; byte offset 3 falls inside '朝' (bytes 2..5).
        let html = r#"<!doctype html><html><head><title>repro</title></head><body>
<div style="display:ab朝日cdef">hello</div>
<div style="font-family: '朝日新聞明朝', sans-serif">japanese font text</div>
<div style="display: none !important">hidden text</div>
<div style="display: none ! IMPORTANT">hidden upper</div>
<p>some text here</p>
</body></html>"#;
        let page = extract(html, ExtractOptions::default()).expect("extract must not panic");
        assert!(page.text.contains("hello"), "text={}", page.text);
        assert!(
            page.text.contains("japanese font text"),
            "text={}",
            page.text
        );
        assert!(page.text.contains("some text here"), "text={}", page.text);
        assert!(
            page.markdown.contains("some text here"),
            "md={}",
            page.markdown
        );
        assert!(
            !page.text.contains("hidden text"),
            "display:none !important must stay excluded: {}",
            page.text
        );
        assert!(
            !page.text.contains("hidden upper"),
            "display:none ! IMPORTANT must stay excluded: {}",
            page.text
        );

        // Sweep every alignment where `len - 9` lands inside a 2-, 3-, or 4-byte UTF-8 char.
        for pad in 0..8 {
            for sample in ["é", "朝", "𠮟"] {
                let tail = "x".repeat(pad);
                let style = format!("font-family:a{sample}{tail}");
                assert!(!super::inline_style_excludes(&style), "style={style}");
            }
        }
        assert!(super::inline_style_excludes(
            "visibility: hidden ! important"
        ));
        assert!(!super::inline_style_excludes("display: 朝日 !important"));
    }

    #[test]
    fn strips_cookie_banners_sticky_nav_share_widgets_and_empty_wrapper_tables_preserving_signal() {
        let html = r#"<!doctype html>
        <html><body>
          <div class="sticky-nav"><a href="/home">Home</a> <a href="/pricing">Pricing</a> <a href="/docs">Docs</a></div>
          <div class="cookie-banner">We use cookies to improve your experience. <button>Accept all cookies</button> <button>Manage cookies</button></div>
          <div class="right-rail">
            <div class="share-widget"><a href="https://x.com/share">Share on X</a> <a href="https://facebook.com/sharer">Share on Facebook</a></div>
          </div>
          <article>
            <h1>Zero-Allocation HTML to Markdown Pipeline</h1>
            <div>We use cookies to personalize ads and measure traffic. <a href="/cookies">Cookie preferences</a> <button>Accept all</button></div>
            <div>当サイトではクッキーを使用しています。利便性向上のため同意をお願いします。<button>すべて同意</button></div>
            <p>Primary prose explains how buffer-reusing serializers eliminate per-node heap churn while preserving inline citations such as <a href="/docs/rfc-9110">RFC 9110 HTTP Semantics</a> and <a href="https://example.org/spec">the specification</a>.</p>
            <table>
              <tbody>
                <tr><td>   </td><td>&nbsp;</td></tr>
                <tr><td></td><td></td></tr>
              </tbody>
            </table>
            <table>
              <thead>
                <tr><th>Metric</th><th>Before</th><th>After</th></tr>
              </thead>
              <tbody>
                <tr><td></td><td>   </td><td></td></tr>
                <tr><td>Throughput</td><td>15.5 MB/s</td><td>21.0 MB/s</td></tr>
                <tr><td>Allocations</td><td>420/doc</td><td>12/doc</td></tr>
              </tbody>
            </table>
            <pre><code class="language-rust">fn fast_escape(s: &amp;str) -&gt; usize {
    s.len()
}</code></pre>
            <p>日本語の本文でも全角スペース　や改行が適切に正規化され、<a href="/jp/guide">日本語ガイド</a>へのリンクが保持されます。</p>
            <div class="post-share">Share this article: <a href="https://example.com/share">Copy link</a></div>
          </article>
        </body></html>"#;

        let page = extract(
            html,
            ExtractOptions {
                page_url: Some("https://docs.example.com/articles/perf"),
                ..Default::default()
            },
        )
        .expect("extract");

        let md = &page.markdown;

        // Boilerplate and UI chrome must be stripped.
        assert!(
            !md.contains("Accept all cookies"),
            "cookie banner leaked:\n{md}"
        );
        assert!(
            !md.contains("Manage cookies"),
            "cookie banner leaked:\n{md}"
        );
        assert!(
            !md.contains("We use cookies to personalize ads"),
            "unmarked EN cookie banner leaked:\n{md}"
        );
        assert!(
            !md.contains("当サイトではクッキーを使用しています"),
            "unmarked JP cookie banner leaked:\n{md}"
        );
        assert!(!md.contains("Share on X"), "share widget leaked:\n{md}");
        assert!(
            !md.contains("Share this article"),
            "post-share widget leaked:\n{md}"
        );
        assert!(!md.contains("Pricing"), "sticky nav leaked:\n{md}");
        assert!(
            !md.contains("|  |  |"),
            "empty wrapper table or spacer row leaked:\n{md}"
        );

        // Primary prose, inline citations, data table, and code block must be preserved cleanly.
        assert!(
            md.contains("# Zero-Allocation HTML to Markdown Pipeline"),
            "missing heading:\n{md}"
        );
        assert!(
            md.contains("[RFC 9110 HTTP Semantics](https://docs.example.com/docs/rfc-9110)"),
            "root-relative citation link not resolved cleanly:\n{md}"
        );
        assert!(
            md.contains("[the specification](https://example.org/spec)"),
            "absolute citation link missing:\n{md}"
        );
        assert!(
            md.contains("[日本語ガイド](https://docs.example.com/jp/guide)"),
            "Japanese citation link missing:\n{md}"
        );
        assert!(
            md.contains("| Metric | Before | After |"),
            "table header missing:\n{md}"
        );
        assert!(
            md.contains("| Throughput | 15.5 MB/s | 21.0 MB/s |"),
            "table row missing:\n{md}"
        );
        assert!(
            md.contains("| Allocations | 420/doc | 12/doc |"),
            "table row missing:\n{md}"
        );
        assert!(
            md.contains("```rust\nfn fast_escape(s: &str) -> usize {"),
            "code block missing:\n{md}"
        );
        assert!(
            md.contains("日本語の本文でも全角スペース や改行が適切に正規化され"),
            "fullwidth space normalization failed:\n{md}"
        );

        // Verify high LLM information density: output markdown is significantly more compact
        // than raw noisy HTML while retaining 100% of primary signal.
        assert!(
            md.len() * 2 < html.len(),
            "expected high compression / info density (md={} bytes vs html={} bytes)",
            md.len(),
            html.len()
        );
    }
}
