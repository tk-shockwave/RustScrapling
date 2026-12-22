//! The text blocks collected from a payload, and the page built from them.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockKind {
    Heading(u8),
    /// The title of a list entry that has no text of its own: an article in a
    /// feed or an item of a menu. Kept, but no evidence that the page was read.
    BareTitle,
    Paragraph,
}

pub(super) struct ExtractedBlock {
    pub(super) kind: BlockKind,
    pub(super) text: String,
}

pub(super) struct ExtractedBlocks {
    pub(super) title: Option<String>,
    pub(super) blocks: Vec<ExtractedBlock>,
    seen_hashes: HashSet<u64>,
}

impl ExtractedBlocks {
    pub(super) fn new() -> Self {
        Self {
            title: None,
            blocks: Vec::new(),
            seen_hashes: HashSet::new(),
        }
    }

    pub(super) fn consider_title(&mut self, raw: &str) {
        if self.title.is_some() {
            return;
        }
        let cleaned = normalize_prose(raw);
        let len = cleaned.chars().count();
        if (3..=240).contains(&len)
            && looks_like_human_text(&cleaned)
            && !looks_like_component_name(&cleaned)
        {
            self.title = Some(cleaned);
        }
    }

    /// Walk a list entry and keep its title as a heading above its text. Without
    /// it a feed keeps the summaries of its entries and loses what they are
    /// about (note.com).
    pub(super) fn walk_entry(&mut self, entry: &Value, walk: impl FnOnce(&mut Self)) {
        let start = self.blocks.len();
        self.push_entry_title(entry);
        let titled = self.blocks.len() > start;
        walk(self);
        let has_text = || {
            self.blocks[start..]
                .iter()
                .any(|block| block.kind == BlockKind::Paragraph)
        };
        if titled && !has_text() {
            let bare = |block: &&ExtractedBlock| block.kind == BlockKind::BareTitle;
            if self.blocks.iter().filter(bare).count() < MAX_BARE_TITLES {
                self.blocks[start].kind = BlockKind::BareTitle;
            } else {
                self.blocks.remove(start);
            }
        }
    }

    /// Short labels (tags) stay out.
    fn push_entry_title(&mut self, entry: &Value) {
        let Value::Object(map) = entry else {
            return;
        };
        if self.title.is_none() {
            return;
        }
        let title = map.iter().find_map(|(key, value)| {
            // `{"name": "viewport", "content": ...}` is a `<meta>` tag.
            let is_title = is_title_key(key) && !(key == "name" && map.contains_key("content"));
            is_title.then(|| value.as_str()).flatten()
        });
        if let Some(title) = title {
            if effective_text_score(title) >= MIN_ENTRY_TITLE_SCORE
                && !looks_like_component_name(title)
            {
                self.push_heading(title, 3);
            }
        }
    }

    pub(super) fn push_heading(&mut self, raw: &str, level: u8) {
        if self.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
            return;
        }
        let cleaned = normalize_prose(raw);
        let char_count = cleaned.chars().count();
        if !(3..=240).contains(&char_count) || !looks_like_human_text(&cleaned) {
            return;
        }
        if self.title.as_deref() == Some(cleaned.as_str()) {
            return;
        }
        let hash = fnv1a_64(cleaned.as_bytes());
        if self.seen_hashes.insert(hash) {
            self.blocks.push(ExtractedBlock {
                kind: BlockKind::Heading(level.clamp(2, 6)),
                text: cleaned,
            });
        }
    }

    pub(super) fn push_block(&mut self, raw: &str, preferred_key: bool) {
        if self.blocks.len() >= MAX_SSR_TEXT_BLOCKS {
            return;
        }
        let cleaned = normalize_prose(raw);
        let char_count = cleaned.chars().count();
        let min_chars = if preferred_key { 16 } else { 32 };
        if char_count < min_chars || !looks_like_human_text(&cleaned) {
            return;
        }
        if self.title.as_deref() == Some(cleaned.as_str()) {
            return;
        }
        let hash = fnv1a_64(cleaned.as_bytes());
        if self.seen_hashes.insert(hash) {
            self.blocks.push(ExtractedBlock {
                kind: BlockKind::Paragraph,
                text: cleaned,
            });
        }
    }
}

pub(super) fn build_hydration_result(
    kind: SsrPayloadKind,
    value: &Value,
    raw_json: &str,
    page_url: &str,
) -> Option<SsrHydrationResult> {
    let mut acc = ExtractedBlocks::new();

    // Focus framework-specific content roots first so article prose appears
    // ahead of layout/config metadata.
    if kind == SsrPayloadKind::NextData {
        if let Some(page_props) = value.get("props").and_then(|p| p.get("pageProps")) {
            walk_value(page_props, None, 0, &mut acc);
        } else {
            walk_value(value, None, 0, &mut acc);
        }
    } else if kind == SsrPayloadKind::RemixContext {
        if let Some(state) = value.get("state") {
            let mut walked_state = false;
            if let Some(Value::Object(loader_map)) = state.get("loaderData") {
                walked_state = true;
                // Walk leaf/page routes before `"root"` layout so the page
                // title & body win over global navigation/footer metadata.
                for (route_id, route_val) in loader_map {
                    if !route_id.eq_ignore_ascii_case("root") {
                        walk_value(route_val, None, 0, &mut acc);
                    }
                }
                if let Some(root_val) = loader_map.get("root") {
                    walk_value(root_val, None, 0, &mut acc);
                }
            } else if let Some(loader_data) = state.get("loaderData") {
                walked_state = true;
                walk_value(loader_data, None, 0, &mut acc);
            }
            if let Some(action_data) = state.get("actionData") {
                if !action_data.is_null() {
                    walked_state = true;
                    walk_value(action_data, None, 0, &mut acc);
                }
            }
            if !walked_state {
                walk_value(value, None, 0, &mut acc);
            }
        } else {
            walk_value(value, None, 0, &mut acc);
        }
    } else if kind == SsrPayloadKind::SvelteKitData {
        walk_sveltekit_value(value, &mut acc);
    } else if kind == SsrPayloadKind::VitePressData {
        walk_vitepress_value(value, 0, &mut acc);
    } else if kind == SsrPayloadKind::NuxtData {
        if let Value::Array(table) = value {
            if looks_like_nuxt3_devalue_table(table) {
                walk_nuxt3_devalue_array(table, &mut acc);
            } else {
                walk_value(value, None, 0, &mut acc);
            }
        } else {
            walk_value(value, None, 0, &mut acc);
        }
    } else {
        walk_value(value, None, 0, &mut acc);
    }

    finalize_hydration_result(kind, acc, raw_json, page_url)
}

pub(super) fn finalize_hydration_result(
    kind: SsrPayloadKind,
    acc: ExtractedBlocks,
    raw_json: &str,
    page_url: &str,
) -> Option<SsrHydrationResult> {
    let mut combined_text = String::new();
    if let Some(title) = &acc.title {
        combined_text.push_str(title);
        combined_text.push('\n');
    }
    let mut read_text = false;
    for block in &acc.blocks {
        if block.kind != BlockKind::BareTitle {
            read_text = true;
            combined_text.push_str(&block.text);
            combined_text.push('\n');
        }
    }
    if !read_text {
        return None;
    }

    let text_score = effective_text_score(&combined_text);
    let threshold = useful_text_threshold(&combined_text);
    if text_score < threshold {
        return None;
    }

    let mut html = String::with_capacity(combined_text.len() + 512);
    html.push_str("<!doctype html><html><head><meta charset=\"utf-8\">");
    if let Some(title) = &acc.title {
        let _ = write!(html, "<title>{}</title>", escape_html(title));
    }
    if !page_url.is_empty() {
        let _ = write!(
            html,
            "<link rel=\"canonical\" href=\"{}\">",
            escape_html(page_url)
        );
    }
    let _ = write!(
        html,
        "</head><body><main><article data-ssr-source=\"{}\">",
        kind.as_str()
    );
    if let Some(title) = &acc.title {
        let _ = write!(html, "<h1>{}</h1>", escape_html(title));
    }
    for block in &acc.blocks {
        match block.kind {
            BlockKind::Heading(level) => {
                let _ = write!(html, "<h{level}>{}</h{level}>", escape_html(&block.text));
            }
            BlockKind::BareTitle => {
                let _ = write!(html, "<h3>{}</h3>", escape_html(&block.text));
            }
            BlockKind::Paragraph => {
                let _ = write!(html, "<p>{}</p>", escape_html(&block.text));
            }
        }
    }
    html.push_str("</article></main></body></html>");

    let bounded_json = if raw_json.len() <= MAX_SSR_CAPTURED_JSON_BYTES {
        raw_json.to_owned()
    } else {
        let mut end = MAX_SSR_CAPTURED_JSON_BYTES;
        while end > 0 && !raw_json.is_char_boundary(end) {
            end -= 1;
        }
        raw_json[..end].to_owned()
    };

    Some(SsrHydrationResult {
        kind,
        title: acc.title,
        html,
        raw_json: bounded_json,
        text_score,
        blocks: acc.blocks.len(),
    })
}
