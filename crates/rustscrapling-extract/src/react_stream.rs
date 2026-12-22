//! Finish the DOM of a server-streamed React page.
//!
//! React streams a suspended part of a page as hidden markup at the end of the
//! document and moves it into place with a short inline script (`$RC`, `$RR`,
//! `$RS`). Without running the script, the article is a hidden `<div>` and the
//! reader sees only the fallback, such as `Loading...` (#513). The markup is all
//! there, so the same moves are made here on the parsed DOM.

use rustscrapling_dom::html5_backend::{parse_html, Html5Options};
use rustscrapling_dom::{Dom, NodeId, NodeKind};
use std::collections::HashMap;

/// One call of React's inline runtime.
#[derive(Debug, PartialEq)]
enum Reveal<'a> {
    /// `$RC("B:0","S:0")` / `$RR("B:0","S:0",[..])`: replace the fallback of a
    /// boundary with a segment.
    Boundary { template: &'a str, segment: &'a str },
    /// `$RS("S:1","P:1")`: replace a placeholder with a segment.
    Segment { template: &'a str, segment: &'a str },
}

/// The runtime calls in `source`, in order.
fn reveal_calls(source: &str) -> impl Iterator<Item = Reveal<'_>> {
    source.match_indices("$R").filter_map(|(at, _)| {
        let call = &source[at + 2..];
        let (first, rest) = call.get(1..)?.strip_prefix("(\"")?.split_once('"')?;
        let (second, _) = rest.strip_prefix(",\"")?.split_once('"')?;
        match call.as_bytes()[0] {
            b'C' | b'R' => Some(Reveal::Boundary {
                template: first,
                segment: second,
            }),
            b'S' => Some(Reveal::Segment {
                template: second,
                segment: first,
            }),
            _ => None,
        }
    })
}

/// Parse a page for reading: like [`parse_html`], with React's streamed
/// segments moved to where the browser would show them.
pub fn parse_page(html: &str) -> Result<Dom, String> {
    if reveal_calls(html).next().is_none() {
        return parse_html(html, &Html5Options::default());
    }
    // Comments mark where a boundary ends.
    let mut dom = parse_html(
        html,
        &Html5Options {
            keep_comments: true,
        },
    )?;
    reveal_segments(&mut dom);
    Ok(without_comments(dom))
}

/// Whether the page still waits for a streamed part that the document does not
/// bring: only a browser can show what belongs there.
pub fn has_pending_boundary(html: &str) -> bool {
    const PENDING: &str = "<!--$?--><template id=\"";
    html.match_indices(PENDING).any(|(at, _)| {
        let id = html[at + PENDING.len()..].split('"').next().unwrap_or("");
        !reveal_calls(html).any(|call| {
            matches!(call, Reveal::Boundary { template, segment }
                if template == id && html.contains(&format!("id=\"{segment}\"")))
        })
    })
}

fn reveal_segments(dom: &mut Dom) {
    let mut ids: HashMap<String, NodeId> = HashMap::new();
    let mut scripts = Vec::new();
    for id in dom.descendants_or_self(dom.root) {
        if let Some(name) = dom.attr(id, "id") {
            ids.entry(name.to_owned()).or_insert(id);
        }
        if dom.node(id).tag == "script" {
            scripts.push(dom.text_content(id));
        }
    }
    for call in scripts.iter().flat_map(|script| reveal_calls(script)) {
        let (Reveal::Boundary { template, segment } | Reveal::Segment { template, segment }) = call;
        let (Some(&template), Some(&segment)) = (ids.get(template), ids.get(segment)) else {
            continue;
        };
        // A segment around its own template would become its own descendant.
        if dom.node(template).tag != "template"
            || template == segment
            || dom.ancestors(template).contains(&segment)
        {
            continue;
        }
        let Some(replaced) = replaced_nodes(dom, template, &call) else {
            continue;
        };
        dom.detach(segment);
        for child in dom.children(segment).to_vec() {
            dom.insert_before(template, child);
        }
        for node in replaced {
            dom.detach(node);
        }
    }
}

/// The nodes a call removes: the placeholder alone, or the template and the
/// fallback up to the end of its boundary. `None` when the boundary has no end.
fn replaced_nodes(dom: &Dom, template: NodeId, call: &Reveal<'_>) -> Option<Vec<NodeId>> {
    if matches!(call, Reveal::Segment { .. }) {
        return Some(vec![template]);
    }
    let siblings = dom.children(dom.parent(template)?);
    let start = siblings.iter().position(|&id| id == template)?;
    let mut depth = 0usize;
    for (offset, &id) in siblings[start..].iter().enumerate() {
        let node = dom.node(id);
        if node.kind != NodeKind::Comment {
            continue;
        }
        match node.data.as_str() {
            "/$" | "/&" if depth == 0 => return Some(siblings[start..start + offset].to_vec()),
            "/$" | "/&" => depth -= 1,
            "$" | "$?" | "$~" | "$!" | "&" => depth += 1,
            _ => {}
        }
    }
    None
}

/// Copy the tree without its comments. Text they split is joined, and node ids
/// follow document order again after the moves.
fn without_comments(mut dom: Dom) -> Dom {
    let mut clean = Dom::with_capacity(dom.nodes.len());
    let mut stack: Vec<(NodeId, NodeId)> = Vec::new();
    let root = clean.root;
    stack.extend(dom.children(dom.root).iter().rev().map(|&id| (id, root)));
    while let Some((id, parent)) = stack.pop() {
        let node = &mut dom.nodes[id as usize];
        match node.kind {
            NodeKind::Comment => {}
            NodeKind::Text => {
                clean.add_text(parent, node.data.as_str());
            }
            _ => {
                let children = std::mem::take(&mut node.children);
                let copy = clean.append_child(parent, node.clone());
                stack.extend(children.iter().rev().map(|&child| (child, copy)));
            }
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{extract, markdown, ExtractOptions};

    fn body_text(html: &str) -> String {
        let dom = parse_page(&format!("<body>{html}")).unwrap();
        // Scripts keep their text, so read only what stands before them.
        dom.text_content(dom.root)
            .split("$R")
            .next()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn boundary_shows_its_segment_instead_of_the_fallback() {
        for call in [r#"$RC("B:0","S:0")"#, r#"$RR("B:0","S:0",[["a.css"]])"#] {
            let html = format!(
                "<p>before </p><!--$?--><template id=\"B:0\"></template><p>Loading...</p>\
                 <!--$--><p>inner</p><!--/$--><!--/$--><p>after </p>\
                 <div hidden id=\"S:0\"><p>© <!-- -->2026<!-- --> story </p></div>\
                 <script>{call}</script>"
            );
            assert_eq!(body_text(&html), "before © 2026 story after ", "{call}");
            assert!(!has_pending_boundary(&html));
        }
    }

    #[test]
    fn nested_boundaries_and_segments_are_all_placed() {
        let html = r#"<!--$?--><template id="B:0"></template>wait<!--/$-->
<div hidden id="S:0">one <template id="P:1"></template><!--$?--><template id="B:1"></template>wait<!--/$--></div>
<div hidden id="S:1">two </div><script>$RS("S:1","P:1")</script><script>$RC("B:0","S:0")</script>
<div hidden id="S:2">three</div><script>$RC("B:1","S:2")</script>"#;
        let text = body_text(html);
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["one", "two", "three"]
        );
    }

    #[test]
    fn incomplete_streams_are_left_alone() {
        for (html, pending) in [
            // The segment never arrived.
            (
                r#"<!--$?--><template id="B:0"></template>wait<!--/$-->"#,
                true,
            ),
            (
                r#"<!--$?--><template id="B:0"></template>wait<!--/$--><script>$RC("B:0","S:0")</script>"#,
                true,
            ),
            // The server gave up on the boundary.
            (
                r#"<!--$?--><template id="B:0"></template>wait<!--/$--><script>$RX("B:0","1")</script>"#,
                true,
            ),
            // The boundary has no end.
            (
                r#"<template id="B:0"></template>wait<div hidden id="S:0">x</div><script>$RC("B:0","S:0")</script>"#,
                false,
            ),
            // A segment cannot replace a part of itself.
            (
                r#"<div id="S:0">wait<!--$--><template id="B:0"></template><!--/$--></div><script>$RC("B:0","S:0")</script>"#,
                false,
            ),
        ] {
            assert!(body_text(html).starts_with("wait"), "{html}");
            assert_eq!(has_pending_boundary(html), pending, "{html}");
        }
    }

    #[test]
    fn calls_quoted_in_prose_do_nothing() {
        let html = r#"<!--$?--><template id="B:0"></template>wait<!--/$--><div hidden id="S:0">x</div><pre>$RC("B:0","S:0")</pre>"#;
        assert!(body_text(html).starts_with("wait"));
    }

    #[test]
    fn article_of_a_streamed_next_page_is_extracted() {
        let html = include_str!("../tests/fixtures/react_suspense_stream.html");
        let page = extract(html, ExtractOptions::default()).unwrap();
        for text in [&page.text, &page.markdown, &markdown(html).unwrap()] {
            assert!(text.contains("Prepare the captions"), "{text}");
            assert!(text.contains("The last paragraph"), "{text}");
            assert!(!text.contains("Loading"), "{text}");
        }
    }
}
