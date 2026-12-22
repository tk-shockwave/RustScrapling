//! Bounded pre-extraction interaction pass for the browser tier (#133).
//!
//! Runs after page load / `wait_after_load` and before final DOM capture:
//! 1. **Consent banner dismissal**: detects known CMPs (OneTrust, Didomi,
//!    Quantcast, Sourcepoint, Usercentrics) and clicks ONLY reject /
//!    essential-only buttons (never accept-all), or hides unknown
//!    fixed-position consent overlays that block content.
//! 2. **In-page expand buttons**: clicks up to a strict bound (default 3) of
//!    safe in-page prose expand buttons (`続きを読む`, `もっと見る`,
//!    `Read more`, `Show more`), refusing login, purchase, external
//!    navigation (`a[href]` leaving the page), and form submit buttons.
//! 3. **Bounded lazy-load scroll**: incrementally scrolls while lazy-loaded
//!    prose increases document height or text length, stopping early once
//!    content stabilizes or the step cap is reached.
//!
//! All decision logic is pure Rust so unit tests can verify every safety
//! invariant deterministically without launching a browser.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::time::sleep;
use url::Url;

use crate::BrowserPage;

mod chart_probe;
mod page_scripts;
mod rules;
mod webmcp;

pub use chart_probe::*;
use page_scripts::*;
pub use rules::*;
pub use webmcp::*;

#[cfg(test)]
mod tests;

/// Strict default maximum number of in-page expand button clicks.
pub const DEFAULT_MAX_EXPAND_CLICKS: usize = 3;
/// Default maximum number of closed `<details>` elements opened when `unfold` is enabled.
pub const DEFAULT_MAX_UNFOLD_DETAILS: usize = 50;
/// Default maximum number of `aria-expanded="false"` accordions clicked when `unfold` is enabled.
pub const DEFAULT_MAX_UNFOLD_ACCORDIONS: usize = 20;
/// Default maximum number of `[role="tab"]` controls harvested when `unfold` is enabled.
pub const DEFAULT_MAX_UNFOLD_TABS: usize = 20;
/// Default maximum number of read-only expand clicks when `unfold` is enabled.
pub const DEFAULT_MAX_UNFOLD_EXPAND_CLICKS: usize = 6;
/// Default maximum number of incremental lazy-load scroll steps.
pub const DEFAULT_MAX_SCROLL_STEPS: usize = 4;
/// Default settle delay (ms) after each scroll step for lazy prose to render.
pub const DEFAULT_SCROLL_SETTLE_MS: u64 = 250;
/// Default settle delay (ms) after a consent or expand click.
pub const DEFAULT_INTERACTION_SETTLE_MS: u64 = 150;

fn default_max_unfold_details() -> usize {
    DEFAULT_MAX_UNFOLD_DETAILS
}

fn default_max_unfold_accordions() -> usize {
    DEFAULT_MAX_UNFOLD_ACCORDIONS
}

fn default_max_unfold_tabs() -> usize {
    DEFAULT_MAX_UNFOLD_TABS
}

fn default_max_unfold_expand_clicks() -> usize {
    DEFAULT_MAX_UNFOLD_EXPAND_CLICKS
}

/// Kind of pre-extraction interaction recorded in output metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformedActionKind {
    Consent,
    Expand,
    Scroll,
}

/// One pre-extraction interaction performed on the page before DOM capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerformedAction {
    pub kind: PerformedActionKind,
    pub target: String,
}

/// Configuration for the pre-extraction interaction pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreExtractOptions {
    pub enabled: bool,
    pub dismiss_consent: bool,
    pub expand_content: bool,
    pub lazy_scroll: bool,
    /// Opt-in non-destructive UI auto-unfold & tab harvest (`--unfold`, #301).
    /// Disabled by default so D-018 hidden-element exclusion stays strict.
    #[serde(default)]
    pub unfold: bool,
    /// Opt-in CDP chart & canvas data probe (`--charts`, #290).
    /// Extracts Chart.js / ECharts / Highcharts / Plotly / ApexCharts / Vega
    /// data and raster chart fallback bounds into an embedded JSON script tag.
    #[serde(default)]
    pub extract_charts: bool,
    pub max_expand_clicks: usize,
    #[serde(default = "default_max_unfold_details")]
    pub max_unfold_details: usize,
    #[serde(default = "default_max_unfold_accordions")]
    pub max_unfold_accordions: usize,
    #[serde(default = "default_max_unfold_tabs")]
    pub max_unfold_tabs: usize,
    #[serde(default = "default_max_unfold_expand_clicks")]
    pub max_unfold_expand_clicks: usize,
    pub max_scroll_steps: usize,
    pub scroll_settle_ms: u64,
    pub interaction_settle_ms: u64,
    /// Optional playbook CSS selectors for reject/dismiss consent buttons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consent_selectors: Vec<String>,
    /// Optional playbook CSS selectors for safe in-page expand buttons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expand_selectors: Vec<String>,
    /// Optional playbook CSS selector for a scrollable container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_selector: Option<String>,
}

impl Default for PreExtractOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            dismiss_consent: true,
            expand_content: true,
            lazy_scroll: true,
            unfold: false,
            extract_charts: false,
            max_expand_clicks: DEFAULT_MAX_EXPAND_CLICKS,
            max_unfold_details: DEFAULT_MAX_UNFOLD_DETAILS,
            max_unfold_accordions: DEFAULT_MAX_UNFOLD_ACCORDIONS,
            max_unfold_tabs: DEFAULT_MAX_UNFOLD_TABS,
            max_unfold_expand_clicks: DEFAULT_MAX_UNFOLD_EXPAND_CLICKS,
            max_scroll_steps: DEFAULT_MAX_SCROLL_STEPS,
            scroll_settle_ms: DEFAULT_SCROLL_SETTLE_MS,
            interaction_settle_ms: DEFAULT_INTERACTION_SETTLE_MS,
            consent_selectors: Vec::new(),
            expand_selectors: Vec::new(),
            scroll_selector: None,
        }
    }
}

impl PreExtractOptions {
    /// Disable the pre-extraction interaction pass completely.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
}

/// DOM descriptor for a potential consent button or fixed-position overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentCandidate {
    pub index: usize,
    #[serde(default)]
    pub cmp: String,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub classes: String,
    #[serde(default)]
    pub is_fixed_overlay: bool,
    #[serde(default)]
    pub is_clickable_control: bool,
}

/// Action selected by [`select_consent_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentDecision {
    Click { index: usize, target: String },
    HideOverlay { index: usize, target: String },
}

/// DOM descriptor for a potential in-page expand button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpandCandidate {
    pub index: usize,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub button_type: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub resolved_href: Option<String>,
    #[serde(default)]
    pub target_attr: String,
    #[serde(default)]
    pub in_form: bool,
    #[serde(default)]
    pub has_form_action: bool,
    #[serde(default)]
    pub mutating_method: String,
    #[serde(default)]
    pub onclick: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub classes: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub from_playbook: bool,
}

/// DOM descriptor for a closed `<details>` element considered by `--unfold`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailsCandidate {
    pub index: usize,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub summary_text: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub classes: String,
    #[serde(default)]
    pub hidden_ancestor: bool,
}

/// DOM descriptor for an `aria-expanded="false"` accordion/FAQ toggle considered by `--unfold`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccordionCandidate {
    pub index: usize,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub button_type: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub aria_expanded: String,
    #[serde(default)]
    pub aria_haspopup: String,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub resolved_href: Option<String>,
    #[serde(default)]
    pub target_attr: String,
    #[serde(default)]
    pub in_form: bool,
    #[serde(default)]
    pub has_form_action: bool,
    #[serde(default)]
    pub mutating_method: String,
    #[serde(default)]
    pub onclick: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub classes: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub in_chrome_landmark: bool,
}

/// DOM descriptor for a `[role="tab"]` control considered by `--unfold`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabCandidate {
    pub index: usize,
    #[serde(default)]
    pub group_id: usize,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub button_type: String,
    #[serde(default)]
    pub aria_selected: String,
    #[serde(default)]
    pub aria_controls: String,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub resolved_href: Option<String>,
    #[serde(default)]
    pub target_attr: String,
    #[serde(default)]
    pub in_form: bool,
    #[serde(default)]
    pub has_form_action: bool,
    #[serde(default)]
    pub mutating_method: String,
    #[serde(default)]
    pub onclick: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub classes: String,
    #[serde(default)]
    pub disabled: bool,
}

/// One harvested tab panel (tab name + captured inner HTML) ready for DOM injection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarvestedTab {
    pub label: String,
    pub html: String,
}

/// Action selected by [`select_expand_candidate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandDecision {
    pub index: usize,
    pub target: String,
}

/// Document or container scroll geometry and rendered text length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollMetrics {
    pub scroll_height: u64,
    pub client_height: u64,
    pub scroll_top: u64,
    pub text_len: u64,
}

/// Result of comparing scroll metrics before and after one scroll step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStepOutcome {
    Grew { height_delta: u64, text_delta: u64 },
    Stabilized,
}

/// Run the full bounded pre-extraction pass on `page`.
///
/// Best-effort: JS evaluation failures or non-object mock responses never fail
/// the navigation; performed actions are returned in execution order.
pub async fn run_pre_extract(
    page: &BrowserPage,
    options: &PreExtractOptions,
) -> Vec<PerformedAction> {
    if !options.enabled {
        return Vec::new();
    }
    let mut actions = Vec::new();

    if options.dismiss_consent {
        if let Some(action) = run_consent_pass(page, options).await {
            actions.push(action);
            if options.interaction_settle_ms > 0 {
                sleep(Duration::from_millis(options.interaction_settle_ms)).await;
            }
        }
    }

    if options.unfold {
        if options.max_unfold_details > 0 {
            let details_actions = run_unfold_details_pass(page, options).await;
            actions.extend(details_actions);
        }
        if options.max_unfold_accordions > 0 {
            let accordion_actions = run_unfold_accordion_pass(page, options).await;
            actions.extend(accordion_actions);
        }
        if options.max_unfold_tabs > 0 {
            let tab_actions = run_unfold_tabs_pass(page, options).await;
            actions.extend(tab_actions);
        }
    }

    let effective_expand_cap = if options.unfold {
        options
            .max_expand_clicks
            .max(options.max_unfold_expand_clicks)
    } else {
        options.max_expand_clicks
    };
    if options.expand_content && effective_expand_cap > 0 {
        let expand_actions = run_expand_pass(page, options, effective_expand_cap).await;
        actions.extend(expand_actions);
    }

    if options.lazy_scroll && options.max_scroll_steps > 0 {
        let scroll_actions = run_scroll_pass(page, options).await;
        actions.extend(scroll_actions);
    }

    if options.extract_charts {
        if let Some(action) = run_chart_probe_pass(page).await {
            actions.push(action);
        }
    }

    actions
}

async fn run_consent_pass(
    page: &BrowserPage,
    options: &PreExtractOptions,
) -> Option<PerformedAction> {
    let probe_js = build_consent_probe_js(&options.consent_selectors);
    let mut value = page.evaluate(&probe_js).await.ok()?;
    let candidates_val = value.get_mut("candidates")?.take();
    let candidates: Vec<ConsentCandidate> = serde_json::from_value(candidates_val).ok()?;
    let decision = select_consent_action(&candidates)?;
    let (action_js, target) = match decision {
        ConsentDecision::Click { index, target } => (build_consent_click_js(index), target),
        ConsentDecision::HideOverlay { index, target } => (build_consent_hide_js(index), target),
    };
    let applied = page
        .evaluate(&action_js)
        .await
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if applied {
        Some(PerformedAction {
            kind: PerformedActionKind::Consent,
            target,
        })
    } else {
        None
    }
}

async fn run_unfold_details_pass(
    page: &BrowserPage,
    options: &PreExtractOptions,
) -> Vec<PerformedAction> {
    let probe_js = build_unfold_details_probe_js();
    let Ok(mut value) = page.evaluate(&probe_js).await else {
        return Vec::new();
    };
    let Some(candidates_val) = value.get_mut("candidates").map(Value::take) else {
        return Vec::new();
    };
    let Ok(candidates) = serde_json::from_value::<Vec<DetailsCandidate>>(candidates_val) else {
        return Vec::new();
    };
    let selected = select_unfold_details(&candidates, options.max_unfold_details);
    if selected.is_empty() {
        return Vec::new();
    }
    let indices: Vec<usize> = selected.iter().map(|c| c.index).collect();
    let open_js = build_unfold_details_open_js(&indices);
    let opened = page
        .evaluate(&open_js)
        .await
        .ok()
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    if opened == 0 {
        return Vec::new();
    }
    selected
        .into_iter()
        .take(opened)
        .map(|c| PerformedAction {
            kind: PerformedActionKind::Expand,
            target: format!("details:{}", display_target(&c.selector, &c.summary_text)),
        })
        .collect()
}

async fn run_unfold_accordion_pass(
    page: &BrowserPage,
    options: &PreExtractOptions,
) -> Vec<PerformedAction> {
    let mut performed = Vec::new();
    let probe_js = build_unfold_accordion_probe_js();
    for _ in 0..options.max_unfold_accordions {
        let Ok(mut value) = page.evaluate(&probe_js).await else {
            break;
        };
        let Some(candidates_val) = value.get_mut("candidates").map(Value::take) else {
            break;
        };
        let page_url = value
            .get("page_url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Ok(candidates) = serde_json::from_value::<Vec<AccordionCandidate>>(candidates_val)
        else {
            break;
        };
        let Some(decision) = select_unfold_accordion_candidate(&candidates, page_url) else {
            break;
        };
        let click_js = build_unfold_accordion_click_js(decision.index);
        let clicked = page
            .evaluate(&click_js)
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !clicked {
            break;
        }
        performed.push(PerformedAction {
            kind: PerformedActionKind::Expand,
            target: decision.target,
        });
        if options.interaction_settle_ms > 0 {
            sleep(Duration::from_millis(options.interaction_settle_ms)).await;
        }
    }
    performed
}

async fn run_unfold_tabs_pass(
    page: &BrowserPage,
    options: &PreExtractOptions,
) -> Vec<PerformedAction> {
    let mut performed = Vec::new();
    let probe_js = build_unfold_tabs_probe_js();
    let Ok(mut value) = page.evaluate(&probe_js).await else {
        return performed;
    };
    let Some(candidates_val) = value.get_mut("candidates").map(Value::take) else {
        return performed;
    };
    let page_url = value
        .get("page_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Ok(candidates) = serde_json::from_value::<Vec<TabCandidate>>(candidates_val) else {
        return performed;
    };
    let selected = select_unfold_tabs(&candidates, page_url, options.max_unfold_tabs);
    if selected.is_empty() {
        let _ = page.evaluate(&build_unfold_tabs_cleanup_js()).await;
        return performed;
    }

    let mut group_order = Vec::<usize>::new();
    let mut harvested_by_group = std::collections::HashMap::<usize, Vec<HarvestedTab>>::new();

    for tab in &selected {
        if !group_order.contains(&tab.group_id) {
            group_order.push(tab.group_id);
        }
        let activate_js = build_unfold_tab_activate_js(tab.index);
        let activated = page
            .evaluate(&activate_js)
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !activated {
            continue;
        }
        if !tab.aria_selected.eq_ignore_ascii_case("true") && options.interaction_settle_ms > 0 {
            sleep(Duration::from_millis(options.interaction_settle_ms)).await;
        }
        let capture_js = build_unfold_tab_capture_js(tab.index, tab.group_id);
        if let Ok(captured) = page.evaluate(&capture_js).await {
            let html = captured
                .get("html")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let label = captured
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&tab.label)
                .to_owned();
            if !html.trim().is_empty() {
                harvested_by_group
                    .entry(tab.group_id)
                    .or_default()
                    .push(HarvestedTab { label, html });
                performed.push(PerformedAction {
                    kind: PerformedActionKind::Expand,
                    target: format!("tab:{}", display_target(&tab.selector, &tab.label)),
                });
            }
        }
    }

    for group_id in group_order {
        if let Some(tabs) = harvested_by_group.get(&group_id) {
            let combined_html = build_tab_harvest_html(tabs);
            if !combined_html.is_empty() {
                let inject_js = build_unfold_tab_inject_js(group_id, &combined_html);
                let _ = page.evaluate(&inject_js).await;
            }
        }
    }

    let _ = page.evaluate(&build_unfold_tabs_cleanup_js()).await;
    performed
}

async fn run_expand_pass(
    page: &BrowserPage,
    options: &PreExtractOptions,
    max_clicks: usize,
) -> Vec<PerformedAction> {
    let mut performed = Vec::new();
    let probe_js = build_expand_probe_js(&options.expand_selectors);
    for _ in 0..max_clicks {
        let Ok(mut value) = page.evaluate(&probe_js).await else {
            break;
        };
        let Some(candidates_val) = value.get_mut("candidates").map(Value::take) else {
            break;
        };
        let page_url = value
            .get("page_url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Ok(candidates) = serde_json::from_value::<Vec<ExpandCandidate>>(candidates_val) else {
            break;
        };
        let Some(decision) =
            select_expand_candidate_for_mode(&candidates, page_url, options.unfold)
        else {
            break;
        };
        let click_js = build_expand_click_js(decision.index);
        let clicked = page
            .evaluate(&click_js)
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !clicked {
            break;
        }
        performed.push(PerformedAction {
            kind: PerformedActionKind::Expand,
            target: decision.target,
        });
        if options.interaction_settle_ms > 0 {
            sleep(Duration::from_millis(options.interaction_settle_ms)).await;
        }
    }
    performed
}

async fn run_scroll_pass(page: &BrowserPage, options: &PreExtractOptions) -> Vec<PerformedAction> {
    let mut performed = Vec::new();
    let measure_js = build_scroll_measure_js(options.scroll_selector.as_deref());
    let Some(mut current) = measure_scroll(page, &measure_js).await else {
        return performed;
    };
    if !should_scroll_initial(current) {
        return performed;
    }

    for step in 1..=options.max_scroll_steps {
        let next_y = next_scroll_position(current);
        let scroll_js = build_scroll_to_js(options.scroll_selector.as_deref(), next_y);
        if page.evaluate(&scroll_js).await.is_err() {
            break;
        }
        if options.scroll_settle_ms > 0 {
            sleep(Duration::from_millis(options.scroll_settle_ms)).await;
        }
        let Some(after) = measure_scroll(page, &measure_js).await else {
            break;
        };
        match evaluate_scroll_step(current, after) {
            ScrollStepOutcome::Grew {
                height_delta,
                text_delta,
            } => {
                let target = match options.scroll_selector.as_deref() {
                    Some(sel) => format!(
                        "{sel} step={step} y={next_y} (+{height_delta}h/+{text_delta}chars)"
                    ),
                    None => format!(
                        "window step={step} y={next_y} (+{height_delta}h/+{text_delta}chars)"
                    ),
                };
                performed.push(PerformedAction {
                    kind: PerformedActionKind::Scroll,
                    target,
                });
                current = after;
            }
            ScrollStepOutcome::Stabilized => {
                break;
            }
        }
    }
    performed
}

async fn measure_scroll(page: &BrowserPage, measure_js: &str) -> Option<ScrollMetrics> {
    let value = page.evaluate(measure_js).await.ok()?;
    let obj = value.as_object()?;
    Some(ScrollMetrics {
        scroll_height: obj.get("scroll_height")?.as_f64()? as u64,
        client_height: obj.get("client_height")?.as_f64()? as u64,
        scroll_top: obj.get("scroll_top")?.as_f64()? as u64,
        text_len: obj.get("text_len")?.as_f64()? as u64,
    })
}

async fn run_chart_probe_pass(page: &BrowserPage) -> Option<PerformedAction> {
    let probe_js = build_chart_probe_js();
    let payload = page.evaluate(&probe_js).await.ok()?;
    let (chart_count, fallback_count) = validate_chart_probe_payload(&payload)?;
    let inject_js = build_chart_inject_js(&payload);
    let injected = page
        .evaluate(&inject_js)
        .await
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if injected {
        Some(PerformedAction {
            kind: PerformedActionKind::Expand,
            target: format!("charts:{chart_count}:fallbacks:{fallback_count}"),
        })
    } else {
        None
    }
}
