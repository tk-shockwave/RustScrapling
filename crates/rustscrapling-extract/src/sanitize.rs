//! Safe rendering into HTML/text. Attribute and URL allow-lists prevent the
//! original HTML from entering a second parser with active markup intact.

use std::borrow::Cow;

use rustscrapling_dom::{Dom, NodeId, NodeKind};
use url::Url;

mod boilerplate;
mod chrome_rules;
mod html;
mod links;
mod markdown;
mod urls;
mod visible_text;

use boilerplate::*;
pub(crate) use chrome_rules::*;
pub(crate) use html::*;
use links::*;
pub(crate) use markdown::*;
pub(crate) use urls::*;
pub(crate) use visible_text::*;

#[inline]
fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "blockquote"
            | "br"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "figcaption"
            | "figure"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "hr"
            | "li"
            | "main"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "td"
            | "th"
            | "tr"
            | "ul"
    )
}

/// Precomputed document traversal metadata shared across extraction passes.
pub(crate) struct DomScan {
    pub(crate) order: Vec<NodeId>,
    pub(crate) order_index: Vec<usize>,
    pub(crate) eff_excluded: Vec<bool>,
    pub(crate) script_ids: Vec<NodeId>,
    pub(crate) meta_ids: Vec<NodeId>,
}

/// Per-node text statistics computed once during content selection and reused by
/// unmarked-chrome filtering.
#[derive(Clone, Copy, Default)]
pub(crate) struct NodeTextStats {
    pub(crate) chars: usize,
    pub(crate) link_chars: usize,
    pub(crate) paragraphs: usize,
    pub(crate) subtree_end: usize,
}

/// Which nodes are left out of extracted content, decided once per document.
///
/// Whether a node is chrome can depend on its subtree (an `<aside>` or a
/// `sidebar`-named wrapper that holds the `<main>` is kept), so the decision is
/// precomputed bottom-up instead of rescanning a subtree for every ancestor
/// check: that rescan made large pages quadratic.
pub(crate) struct Exclusions(Vec<bool>);

/// Summary of unmarked chrome blocks stripped by [`Exclusions::filter_unmarked_chrome_with_scan`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RemovedChromeSummary {
    pub(crate) removed_blocks: usize,
    pub(crate) reasons: Vec<String>,
    pub(crate) remaining_visible_chars: usize,
}

/// Minimum non-whitespace characters required to recover a page whose only
/// body content was excluded because of `"toc"` class/id tokens (e.g. WHATWG
/// HTML Standard multipage index).
const STANDALONE_TOC_MIN_CHARS: usize = 400;

/// Minimum non-whitespace characters required to recover a standalone `<nav>`
/// (or `role="navigation"`) outside `<header>`/`<footer>` when the page has no
/// other visible body text (e.g. W3C spec TOC pages).
const STANDALONE_NAV_TOC_MIN_CHARS: usize = 1_500;

impl Exclusions {
    pub(crate) fn new(dom: &Dom) -> Self {
        Self::new_with_scan(dom).0
    }

    pub(crate) fn new_with_scan(dom: &Dom) -> (Self, DomScan) {
        Self::new_with_scan_opts(dom, true)
    }

    pub(crate) fn new_with_scan_opts(dom: &Dom, exclude_comments: bool) -> (Self, DomScan) {
        let order = dom.descendants_or_self(dom.root);
        let excl = Self::build_with_order(dom, &order, true, exclude_comments);
        let n_nodes = dom.nodes.len();
        let mut order_index = vec![0usize; n_nodes];
        let mut eff_excluded = vec![false; n_nodes];
        let mut script_ids = Vec::with_capacity(8);
        let mut meta_ids = Vec::with_capacity(24);
        for (idx, &id) in order.iter().enumerate() {
            let u = id as usize;
            order_index[u] = idx;
            let parent_excl = dom.parent(id).is_some_and(|p| eff_excluded[p as usize]);
            eff_excluded[u] = excl.0[u] || parent_excl;
            let node = dom.node(id);
            if node.kind == NodeKind::Element {
                match node.tag.as_ref() {
                    "script" => {
                        script_ids.push(id);
                        meta_ids.push(id);
                    }
                    "html" | "title" | "h1" | "meta" | "link" | "time" => {
                        meta_ids.push(id);
                    }
                    _ => {}
                }
            }
        }
        (
            excl,
            DomScan {
                order,
                order_index,
                eff_excluded,
                script_ids,
                meta_ids,
            },
        )
    }

    fn build(dom: &Dom, exclude_toc: bool) -> Self {
        let order = dom.descendants_or_self(dom.root);
        Self::build_with_order(dom, &order, exclude_toc, true)
    }

    fn build_with_order(
        dom: &Dom,
        order: &[NodeId],
        exclude_toc: bool,
        exclude_comments: bool,
    ) -> Self {
        let n_nodes = dom.nodes.len();
        let mut wraps = vec![false; n_nodes];
        let mut excl = vec![false; n_nodes];
        for &id in order.iter().rev() {
            let u = id as usize;
            let node = dom.node(id);
            let mut own = false;
            if node.kind == NodeKind::Element {
                let tag = node.tag.as_ref();
                own = matches!(tag, "article" | "main")
                    || (!node.attrs.is_empty() && dom.attr(id, "role") == Some("main"));
            }
            let w = own || dom.children(id).iter().any(|&child| wraps[child as usize]);
            wraps[u] = w;
            excl[u] = excluded(dom, id, w, exclude_toc, exclude_comments);
        }
        Self(excl)
    }

    pub(crate) fn contains(&self, id: NodeId) -> bool {
        self.0.get(id as usize).copied().unwrap_or(false)
    }

    /// Conservatively exclude unmarked `<div>`/`<section>`/`<p>` chrome blocks
    /// inside `root` (donation banners, newsletter signup boxes, related-article
    /// link boxes, share prompts) when they lack semantic chrome tags/classes.
    ///
    /// Biased toward preserving prose: blocks with substantial prose or without
    /// corroborating chrome signals are always kept.
    pub(crate) fn filter_unmarked_chrome_with_scan(
        &mut self,
        dom: &Dom,
        root: NodeId,
        scan: &DomScan,
        node_stats: &[NodeTextStats],
    ) -> RemovedChromeSummary {
        #[derive(Clone, Copy, Default)]
        struct ChromeMeta {
            link_count: u32,
            long_prose_paragraphs: u32,
            flags: u8, // bit 0: has_protected_tag, bit 1: has_form_control, bit 2: is_prose_p
        }
        const FLAG_PROTECTED: u8 = 1 << 0;
        const FLAG_FORM: u8 = 1 << 1;
        const FLAG_PROSE_P: u8 = 1 << 2;

        let root_start = scan.order_index[root as usize];
        let root_end = node_stats[root as usize].subtree_end;
        let sub_order = &scan.order[root_start..=root_end];
        let root_visible_chars = node_stats[root as usize].chars;
        let n_nodes = dom.nodes.len();

        let mut scratch_text = String::with_capacity(256);
        let mut scratch_stack = Vec::with_capacity(32);
        let mut node_stack = Vec::with_capacity(32);
        let mut meta = vec![ChromeMeta::default(); n_nodes];

        for &id in sub_order.iter().rev() {
            let node = dom.node(id);
            let mut cur = ChromeMeta::default();
            let is_excluded = self.0[id as usize];

            if node.kind == NodeKind::Element {
                let tag = node.tag.as_ref();
                if matches!(tag, "form" | "button" | "select" | "textarea")
                    || (tag == "input"
                        && dom
                            .attr(id, "type")
                            .is_none_or(|t| !t.eq_ignore_ascii_case("hidden")))
                {
                    cur.flags |= FLAG_FORM;
                }
                if !is_excluded
                    && (matches!(
                        tag,
                        "article" | "main" | "h1" | "pre" | "table" | "blockquote"
                    ) || (!node.attrs.is_empty() && dom.attr(id, "role") == Some("main")))
                {
                    cur.flags |= FLAG_PROTECTED;
                }
            }

            for &child in dom.children(id) {
                let cm = meta[child as usize];
                cur.flags |= cm.flags & FLAG_FORM;
                if !is_excluded {
                    cur.link_count += cm.link_count;
                    cur.flags |= cm.flags & FLAG_PROTECTED;
                    cur.long_prose_paragraphs += cm.long_prose_paragraphs;
                }
            }

            if !is_excluded && node.kind == NodeKind::Element {
                let tag = node.tag.as_ref();
                if tag == "a" {
                    cur.link_count += 1;
                } else if tag == "p" {
                    let st = node_stats[id as usize];
                    let non_link = st.chars.saturating_sub(st.link_chars);
                    let density = st.link_chars as f64 / st.chars.max(1) as f64;
                    if non_link >= 80 && density < 0.35 && (cur.flags & FLAG_FORM == 0) {
                        visible_text_into(dom, self, id, &mut scratch_text, &mut scratch_stack);
                        if boilerplate_flags(&scratch_text) == 0 {
                            cur.flags |= FLAG_PROSE_P;
                            if non_link >= 120 {
                                cur.long_prose_paragraphs += 1;
                            }
                        }
                    }
                }
            }

            meta[id as usize] = cur;
        }

        // Locate main-prose boundaries inside `root` so peripheral blocks
        // (before the first or after the last real prose paragraph) get a mild
        // positional signal without misclassifying wrappers that contain prose.
        let mut first_prose_idx: Option<usize> = None;
        let mut last_prose_idx: Option<usize> = None;
        for (offset, &id) in sub_order.iter().enumerate() {
            if !scan.eff_excluded[id as usize] && (meta[id as usize].flags & FLAG_PROSE_P != 0) {
                let global_idx = root_start + offset;
                if first_prose_idx.is_none() {
                    first_prose_idx = Some(global_idx);
                }
                last_prose_idx = Some(global_idx);
            }
        }

        // Candidates are collected first and committed together: a page whose
        // "chrome" would be most of its text (a portal of link boxes, a feed of
        // cards with buttons, a landing page that is one signup box) has no
        // other body to keep, so nothing is removed there.
        let mut candidates: Vec<(NodeId, String)> = Vec::new();
        let mut reasons: Vec<&'static str> = Vec::with_capacity(8);
        let mut candidate_chars = 0usize;
        let mut covered_until: Option<usize> = None;
        for (offset, &id) in sub_order.iter().enumerate() {
            let global_idx = root_start + offset;
            if id == root || scan.eff_excluded[id as usize] {
                continue;
            }
            if covered_until.is_some_and(|end| global_idx <= end) {
                continue;
            }
            let node = dom.node(id);
            if node.kind != NodeKind::Element {
                continue;
            }
            let tag = node.tag.as_ref();
            if !matches!(tag, "div" | "section" | "p") {
                continue;
            }

            let cm = meta[id as usize];
            if cm.flags & FLAG_PROTECTED != 0 {
                continue;
            }
            let st = node_stats[id as usize];
            let has_form_control = cm.flags & FLAG_FORM != 0;
            if st.chars == 0 && !has_form_control {
                continue;
            }

            let non_link_chars = st.chars.saturating_sub(st.link_chars);
            // Hard conservative prose guards: never drop real article prose or
            // containers holding a substantial prose paragraph.
            if tag == "p" {
                if non_link_chars > 140 && !has_form_control {
                    continue;
                }
            } else if non_link_chars > 350 || cm.long_prose_paragraphs >= 1 {
                continue;
            }

            if has_form_control {
                block_text_with_controls_into(
                    dom,
                    self,
                    id,
                    &mut scratch_text,
                    &mut scratch_stack,
                    &mut node_stack,
                );
            } else {
                visible_text_into(dom, self, id, &mut scratch_text, &mut scratch_stack);
            }
            let bp_flags = boilerplate_flags(&scratch_text);

            // Require an explicit chrome cue (boilerplate keyword or embedded
            // form/button control) so plain link lists / feeds are never dropped.
            if bp_flags == 0 && !(has_form_control && non_link_chars <= 160) {
                continue;
            }

            let has_cta_link = cm.link_count > 0
                && block_has_cta_link(
                    dom,
                    self,
                    id,
                    &mut scratch_text,
                    &mut scratch_stack,
                    &mut node_stack,
                );

            let density = st.link_chars as f64 / st.chars.max(1) as f64;
            let is_before_prose = first_prose_idx.is_some_and(|first| st.subtree_end < first);
            let is_after_prose = last_prose_idx.is_some_and(|last| global_idx > last);

            let mut score: i32 = 0;
            reasons.clear();

            if bp_flags != 0 {
                score += 2;
                push_boilerplate_reasons(bp_flags, &mut reasons);
            }
            if has_form_control {
                score += 3;
                reasons.push("form_control");
            }
            if has_cta_link {
                score += 2;
                reasons.push("cta_link");
            }
            if (density >= 0.55 && cm.link_count >= 2) || (density >= 0.70 && cm.link_count >= 1) {
                score += 2;
                reasons.push("high_link_density");
            } else if density >= 0.35 && cm.link_count >= 2 {
                score += 1;
                reasons.push("elevated_link_density");
            } else if tag == "p" && density < 0.20 && !has_form_control {
                score -= 1;
            }

            if non_link_chars <= 120 {
                score += 1;
                reasons.push("short_prose");
            } else if non_link_chars > 220 {
                score -= 3;
            }

            if is_before_prose {
                score += 1;
                reasons.push("before_prose");
            } else if is_after_prose {
                score += 1;
                reasons.push("after_prose");
            }

            if score >= 4 {
                candidate_chars += st.chars;
                covered_until = Some(st.subtree_end);
                candidates.push((id, format!("{tag}: {} (score={score})", reasons.join(", "))));
            }
        }

        let root_meta = meta[root as usize];
        if root_meta.long_prose_paragraphs == 0 && candidate_chars * 2 >= root_visible_chars {
            return RemovedChromeSummary {
                removed_blocks: 0,
                reasons: Vec::new(),
                remaining_visible_chars: root_visible_chars,
            };
        }
        let mut summary = RemovedChromeSummary {
            removed_blocks: 0,
            reasons: Vec::with_capacity(candidates.len()),
            remaining_visible_chars: root_visible_chars.saturating_sub(candidate_chars),
        };
        for (id, reason) in candidates {
            self.0[id as usize] = true;
            summary.removed_blocks += 1;
            summary.reasons.push(reason);
        }
        summary
    }

    /// Recover standalone table-of-contents pages that would otherwise extract
    /// 0 visible characters because their body is marked with `"toc"` class/id
    /// tokens (such as the WHATWG HTML Standard multipage index) or lives in a
    /// large standalone `<nav>` outside `<header>`/`<footer>` (#224).
    ///
    /// Returns `None` for small chrome-only JS app shells so `empty` / `thin`
    /// classification stays intact (#123).
    pub(crate) fn recover_standalone_toc(&mut self, dom: &Dom) -> Option<NodeId> {
        let mut without_toc = Self::build(dom, false);
        let body_id = dom
            .descendants_or_self(dom.root)
            .into_iter()
            .find(|&id| dom.node(id).is_element() && dom.node(id).tag == "body")
            .unwrap_or(dom.root);

        let toc_chars = non_ws_chars(&plain_text(dom, &without_toc, body_id));
        if toc_chars >= STANDALONE_TOC_MIN_CHARS {
            *self = without_toc;
            return Some(body_id);
        }

        let mut best_nav: Option<(NodeId, usize)> = None;
        for id in dom.descendants_or_self(body_id) {
            if id == body_id {
                continue;
            }
            let node = dom.node(id);
            if node.kind != NodeKind::Element {
                continue;
            }
            let is_nav = node.tag == "nav"
                || dom
                    .attr(id, "role")
                    .is_some_and(|role| role.eq_ignore_ascii_case("navigation"));
            if !is_nav
                || is_hidden_element(dom, id)
                || chrome_names(dom, id, false)
                || dom
                    .parent(id)
                    .is_some_and(|p| has_excluded_ancestor(dom, &without_toc, p, body_id))
            {
                continue;
            }
            without_toc.0[id as usize] = false;
            let chars = non_ws_chars(&plain_text(dom, &without_toc, id));
            without_toc.0[id as usize] = true;
            if chars >= STANDALONE_NAV_TOC_MIN_CHARS
                && best_nav.is_none_or(|(_, best)| chars > best)
            {
                best_nav = Some((id, chars));
            }
        }
        if let Some((nav_id, _)) = best_nav {
            without_toc.0[nav_id as usize] = false;
            *self = without_toc;
            return Some(nav_id);
        }
        None
    }
}
