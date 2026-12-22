//! Which consent, expand, accordion and tab controls are safe to click.

use super::*;

const KNOWN_CMPS: &[&str] = &[
    "onetrust",
    "didomi",
    "quantcast",
    "sourcepoint",
    "usercentrics",
];

const ACCEPT_ALL_PHRASES: &[&str] = &[
    "accept all",
    "allow all",
    "agree all",
    "agree to all",
    "enable all",
    "accept & continue",
    "accept and continue",
    "agree & close",
    "agree and close",
    "accept cookies",
    "allow cookies",
    "i accept",
    "i agree",
    "yes, i agree",
    "ok, accept",
    "すべて同意",
    "全て同意",
    "すべて許可",
    "全て許可",
    "すべて承認",
    "全て承認",
    "同意して続行",
    "同意する",
    "承諾する",
    "許可する",
];

const ACCEPT_ALL_ATTR_TOKENS: &[&str] = &[
    "onetrust-accept-btn-handler",
    "accept-btn",
    "accept-all",
    "accept_all",
    "acceptall",
    "didomi-notice-agree-button",
    "agree-button",
    "agree-all",
    "allow-all",
    "uc-accept-all",
    "sp_choice_type_11",
];

const REJECT_PHRASES: &[&str] = &[
    "reject all",
    "reject non-essential",
    "reject optional",
    "reject",
    "decline all",
    "decline",
    "deny all",
    "deny",
    "refuse all",
    "refuse",
    "disagree",
    "do not consent",
    "do not accept",
    "essential only",
    "only essential",
    "necessary only",
    "only necessary",
    "strictly necessary",
    "use necessary cookies only",
    "continue without accepting",
    "continue without agreeing",
    "すべて拒否",
    "全て拒否",
    "拒否する",
    "拒否",
    "必須のみ",
    "必須クッキーのみ",
    "必要なクッキーのみ",
    "同意しない",
    "許可しない",
];

const KNOWN_CMP_REJECT_TOKENS: &[&str] = &[
    "onetrust-reject-all-handler",
    "ot-pc-refuse-all-handler",
    "didomi-notice-disagree-button",
    "didomi-continue-without-agreeing",
    "disagree-button",
    "qc-cmp2-disagree-btn",
    "sp_choice_type_13",
    "uc-deny-all-button",
    "uc-btn-deny-banner",
];

const EXPAND_PHRASES: &[&str] = &["続きを読む", "もっと見る", "read more", "show more"];

const UNFOLD_EXPAND_PHRASES: &[&str] = &[
    "すべて表示",
    "全て表示",
    "もっと表示",
    "すべて見る",
    "全て見る",
    "show all",
    "view all",
    "load more",
    "expand all",
    "see more",
    "see all",
];

const FORBIDDEN_EXPAND_TEXT_TOKENS: &[&str] = &[
    "login",
    "log in",
    "sign in",
    "signin",
    "sign up",
    "signup",
    "logout",
    "log out",
    "sign out",
    "signout",
    "register",
    "subscribe",
    "membership",
    "buy",
    "purchase",
    "checkout",
    "add to cart",
    "cart",
    "order",
    "pay",
    "payment",
    "pricing",
    "upgrade",
    "submit",
    "delete",
    "remove",
    "destroy",
    "unsubscribe",
    "revoke",
    "deactivate",
    "ログイン",
    "サインイン",
    "ログアウト",
    "サインアウト",
    "会員登録",
    "新規登録",
    "有料会員",
    "購入",
    "買う",
    "カート",
    "注文",
    "申し込む",
    "購読",
    "決済",
    "支払い",
    "送信",
    "削除",
    "消去",
    "退会",
    "解約",
];

const FORBIDDEN_EXPAND_ATTR_TOKENS: &[&str] = &[
    "login",
    "signin",
    "sign-in",
    "signup",
    "sign-up",
    "logout",
    "signout",
    "sign-out",
    "register",
    "checkout",
    "purchase",
    "buy-now",
    "add-to-cart",
    "paywall",
    "subscribe",
    "delete",
    "remove",
    "destroy",
    "submit",
    "form-submit",
    "post-action",
    "billing",
    "payment",
];

/// Unambiguous substring blocklist for `--unfold` interactive controls
/// (`aria-expanded="false"`, `[role="tab"]`, and unfold expand buttons).
const FORBIDDEN_UNFOLD_TEXT_SUBSTRINGS: &[&str] = &[
    "login",
    "log in",
    "sign in",
    "signin",
    "sign up",
    "signup",
    "logout",
    "log out",
    "sign out",
    "signout",
    "register",
    "subscribe",
    "unsubscribe",
    "membership",
    "purchase",
    "checkout",
    "add to cart",
    "payment",
    "upgrade",
    "submit",
    "delete",
    "remove",
    "destroy",
    "revoke",
    "deactivate",
    "ログイン",
    "サインイン",
    "ログアウト",
    "サインアウト",
    "会員登録",
    "新規登録",
    "有料会員",
    "購入",
    "買う",
    "カート",
    "注文",
    "申し込む",
    "購読",
    "決済",
    "支払い",
    "送信",
    "削除",
    "消去",
    "退会",
    "解約",
    "投稿",
];

/// Short ASCII tokens matched on word boundaries so words like "payload",
/// "border", or "postgresql" are never falsely rejected.
const FORBIDDEN_UNFOLD_TEXT_WORDS: &[&str] = &[
    "buy", "cart", "order", "pay", "post", "send", "drop", "erase", "auth",
];

const FORBIDDEN_ONCLICK_TOKENS: &[&str] = &[
    "submit(",
    "fetch(",
    "xmlhttprequest",
    ".post(",
    ".delete(",
    "delete",
    "remove",
    "logout",
    "signout",
    "checkout",
    "purchase",
    "confirm(",
];

fn normalize_text_into(raw: &str, out: &mut String) {
    out.clear();
    if raw.is_ascii() {
        let mut need_space = false;
        for &b in raw.as_bytes() {
            if b.is_ascii_whitespace() {
                if !out.is_empty() {
                    need_space = true;
                }
            } else {
                if need_space {
                    out.push(' ');
                    need_space = false;
                }
                out.push(b.to_ascii_lowercase() as char);
            }
        }
        return;
    }
    let mut first = true;
    for part in raw.split_whitespace() {
        if !first {
            out.push(' ');
        }
        first = false;
        for ch in part.chars() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
}

fn normalize_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    normalize_text_into(raw, &mut out);
    out
}

#[inline]
fn fields_contain_any_ascii_token(fields: &[&str], tokens: &[&str]) -> bool {
    for &field in fields {
        if field.is_empty() {
            continue;
        }
        let bytes = field.as_bytes();
        for &tok in tokens {
            if crate::network::contains_ascii_ignore_case(bytes, tok.as_bytes()) {
                return true;
            }
        }
    }
    false
}

#[inline]
fn is_reject_or_essential_normalized(text: &str) -> bool {
    if text.is_empty() || text.chars().count() > 80 {
        return false;
    }
    REJECT_PHRASES.iter().any(|p| text.contains(p))
}

fn is_accept_all_candidate_with_normalized(c: &ConsentCandidate, normalized_text: &str) -> bool {
    // Reject-prefixed phrases like "do not accept" or "同意しない" are NOT accept-all.
    if is_reject_or_essential_normalized(normalized_text) {
        return false;
    }
    if ACCEPT_ALL_PHRASES
        .iter()
        .any(|p| normalized_text.contains(p))
    {
        return true;
    }
    let fields = [c.id.as_str(), c.classes.as_str(), c.selector.as_str()];
    if fields_contain_any_ascii_token(&fields, ACCEPT_ALL_ATTR_TOKENS) {
        return true;
    }
    // Quantcast primary mode button is Accept All.
    if c.cmp == "quantcast" && fields_contain_any_ascii_token(&fields, &["mode=\"primary\""]) {
        return true;
    }
    false
}

/// Returns true if a consent candidate appears to be an accept-all / agree button.
pub fn is_accept_all_candidate(c: &ConsentCandidate) -> bool {
    let text = normalize_text(&c.text);
    is_accept_all_candidate_with_normalized(c, &text)
}

/// Returns true if text explicitly indicates rejecting or keeping essential-only cookies.
pub fn is_reject_or_essential_text(raw: &str) -> bool {
    let text = normalize_text(raw);
    is_reject_or_essential_normalized(&text)
}

/// Returns true if a candidate matches a known CMP reject-only selector/id/class.
pub fn is_known_cmp_reject_candidate(c: &ConsentCandidate) -> bool {
    fields_contain_any_ascii_token(
        &[c.id.as_str(), c.classes.as_str(), c.selector.as_str()],
        KNOWN_CMP_REJECT_TOKENS,
    )
}

/// Select the safest consent dismissal action from DOM candidates.
///
/// Priority:
/// 1. Playbook-provided consent selector (still guarded against accept-all).
/// 2. Known CMP (OneTrust, Didomi, Quantcast, Sourcepoint, Usercentrics) reject/essential button.
/// 3. Generic consent banner reject/essential button.
/// 4. Unknown fixed-position consent overlay -> hide cleanly.
///
/// NEVER selects an accept-all button.
pub fn select_consent_action(candidates: &[ConsentCandidate]) -> Option<ConsentDecision> {
    let mut text_buf = String::new();

    // 1. Custom playbook selector (reject-only safety invariant still enforced).
    for c in candidates {
        if c.cmp == "playbook" && c.is_clickable_control {
            normalize_text_into(&c.text, &mut text_buf);
            if !is_accept_all_candidate_with_normalized(c, &text_buf) {
                return Some(ConsentDecision::Click {
                    index: c.index,
                    target: format!("playbook:{}", display_target(&c.selector, &c.text)),
                });
            }
        }
    }

    // 2. Known CMP reject / essential-only buttons.
    for c in candidates {
        if c.is_clickable_control && KNOWN_CMPS.contains(&c.cmp.as_str()) {
            normalize_text_into(&c.text, &mut text_buf);
            if !is_accept_all_candidate_with_normalized(c, &text_buf)
                && (is_known_cmp_reject_candidate(c)
                    || is_reject_or_essential_normalized(&text_buf))
            {
                return Some(ConsentDecision::Click {
                    index: c.index,
                    target: format!("{}:{}", c.cmp, display_target(&c.selector, &c.text)),
                });
            }
        }
    }

    // 3. Generic consent banner reject / essential-only buttons.
    for c in candidates {
        if c.is_clickable_control && c.cmp == "generic" {
            normalize_text_into(&c.text, &mut text_buf);
            if is_reject_or_essential_normalized(&text_buf)
                && !is_accept_all_candidate_with_normalized(c, &text_buf)
            {
                return Some(ConsentDecision::Click {
                    index: c.index,
                    target: display_target(&c.selector, &c.text),
                });
            }
        }
    }

    // 4. Unknown fixed-position consent overlay blocking content -> hide element.
    for c in candidates {
        if c.is_fixed_overlay {
            return Some(ConsentDecision::HideOverlay {
                index: c.index,
                target: format!("hide-overlay:{}", display_target(&c.selector, &c.id)),
            });
        }
    }

    None
}

#[inline]
fn is_expand_button_text_normalized(text: &str) -> bool {
    if text.is_empty() || text.chars().count() > 40 {
        return false;
    }
    EXPAND_PHRASES.iter().any(|phrase| text.contains(phrase))
}

#[inline]
fn is_unfold_expand_button_text_normalized(text: &str) -> bool {
    if text.is_empty() || text.chars().count() > 48 {
        return false;
    }
    UNFOLD_EXPAND_PHRASES
        .iter()
        .any(|phrase| text.contains(phrase))
}

/// Returns true if button text matches one of the safe prose expand labels.
pub fn is_expand_button_text(raw: &str) -> bool {
    let text = normalize_text(raw);
    is_expand_button_text_normalized(&text)
}

/// Returns true if button text matches one of the extended read-only unfold labels
/// enabled only when `--unfold` is explicitly requested.
pub fn is_unfold_expand_button_text(raw: &str) -> bool {
    let text = normalize_text(raw);
    is_unfold_expand_button_text_normalized(&text)
}

fn contains_ascii_word(haystack: &str, word: &str) -> bool {
    haystack
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|part| part == word)
}

fn is_mutating_http_method(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("get")
}

struct ControlGuard<'a> {
    tag: &'a str,
    button_type: &'a str,
    text: &'a str,
    href: Option<&'a str>,
    resolved_href: Option<&'a str>,
    target_attr: &'a str,
    in_form: bool,
    has_form_action: bool,
    mutating_method: &'a str,
    onclick: &'a str,
    id: &'a str,
    classes: &'a str,
    selector: &'a str,
    disabled: bool,
}

fn is_non_destructive_control_with_buf(
    c: &ControlGuard<'_>,
    page_url: &str,
    parsed_page_url: &mut Option<Option<Url>>,
    strict_expand_words: bool,
    text_buf: &mut String,
) -> bool {
    if c.disabled {
        return false;
    }

    // Never click form submit/image/reset controls.
    if c.tag.eq_ignore_ascii_case("input")
        && (c.button_type.eq_ignore_ascii_case("submit")
            || c.button_type.eq_ignore_ascii_case("image")
            || c.button_type.eq_ignore_ascii_case("reset"))
    {
        return false;
    }
    if c.tag.eq_ignore_ascii_case("button") {
        if c.button_type.eq_ignore_ascii_case("submit")
            || c.button_type.eq_ignore_ascii_case("reset")
        {
            return false;
        }
        // HTML default <button> inside <form> without explicit type="button" submits the form.
        if c.in_form && !c.button_type.eq_ignore_ascii_case("button") {
            return false;
        }
    }
    if c.has_form_action || is_mutating_http_method(c.mutating_method) {
        return false;
    }

    if !c.onclick.is_empty()
        && fields_contain_any_ascii_token(&[c.onclick], FORBIDDEN_ONCLICK_TOKENS)
    {
        return false;
    }

    // Never follow links that open a new tab or navigate off-page.
    if c.target_attr.eq_ignore_ascii_case("_blank") {
        return false;
    }
    if c.tag.eq_ignore_ascii_case("a") {
        if let Some(raw_href) = c.href {
            if !is_safe_in_page_href_cached(raw_href, c.resolved_href, page_url, parsed_page_url) {
                return false;
            }
        }
    }

    // Never click login, purchase, checkout, delete, POST, or submit controls.
    normalize_text_into(c.text, text_buf);
    if strict_expand_words {
        if FORBIDDEN_EXPAND_TEXT_TOKENS
            .iter()
            .any(|tok| text_buf.contains(tok))
        {
            return false;
        }
    } else if FORBIDDEN_UNFOLD_TEXT_SUBSTRINGS
        .iter()
        .any(|tok| text_buf.contains(tok))
        || FORBIDDEN_UNFOLD_TEXT_WORDS
            .iter()
            .any(|word| contains_ascii_word(text_buf, word))
    {
        return false;
    }

    !fields_contain_any_ascii_token(
        &[c.id, c.classes, c.selector, c.href.unwrap_or("")],
        FORBIDDEN_EXPAND_ATTR_TOKENS,
    )
}

fn is_safe_in_page_href_cached(
    raw_href: &str,
    resolved_href: Option<&str>,
    page_url: &str,
    parsed_page_url: &mut Option<Option<Url>>,
) -> bool {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return true;
    }
    if trimmed.eq_ignore_ascii_case("javascript:void(0)")
        || trimmed.eq_ignore_ascii_case("javascript:void(0);")
        || trimmed.eq_ignore_ascii_case("javascript:;")
        || trimmed.eq_ignore_ascii_case("javascript:")
    {
        return true;
    }
    // Check if resolved URL stays on the exact same page (ignoring fragment).
    let Some(resolved) = resolved_href else {
        return false;
    };
    if !resolved.contains('#') {
        return false;
    }
    let current = parsed_page_url.get_or_insert_with(|| {
        Url::parse(page_url).ok().map(|mut u| {
            u.set_fragment(None);
            u
        })
    });
    if let Some(current) = current.as_ref() {
        if let Ok(mut target) = Url::parse(resolved) {
            target.set_fragment(None);
            if current == &target {
                return true;
            }
        }
    }
    false
}

/// Returns true if an expand candidate is safe to click (in-page prose expansion only).
pub fn is_safe_expand_candidate(c: &ExpandCandidate, page_url: &str) -> bool {
    is_safe_expand_candidate_for_mode(c, page_url, false)
}

fn is_safe_expand_candidate_cached(
    c: &ExpandCandidate,
    page_url: &str,
    parsed_page_url: &mut Option<Option<Url>>,
    unfold: bool,
    text_buf: &mut String,
) -> bool {
    let guard = ControlGuard {
        tag: &c.tag,
        button_type: &c.button_type,
        text: &c.text,
        href: c.href.as_deref(),
        resolved_href: c.resolved_href.as_deref(),
        target_attr: &c.target_attr,
        in_form: c.in_form,
        has_form_action: c.has_form_action,
        mutating_method: &c.mutating_method,
        onclick: &c.onclick,
        id: &c.id,
        classes: &c.classes,
        selector: &c.selector,
        disabled: c.disabled,
    };
    if !is_non_destructive_control_with_buf(&guard, page_url, parsed_page_url, true, text_buf) {
        return false;
    }

    // Must match playbook selector or safe expand button text.
    c.from_playbook
        || is_expand_button_text_normalized(text_buf)
        || (unfold && is_unfold_expand_button_text_normalized(text_buf))
}

/// Returns true if an expand candidate is safe to click under the given `unfold` mode.
pub fn is_safe_expand_candidate_for_mode(
    c: &ExpandCandidate,
    page_url: &str,
    unfold: bool,
) -> bool {
    let mut parsed_page_url = None;
    let mut text_buf = String::new();
    is_safe_expand_candidate_cached(c, page_url, &mut parsed_page_url, unfold, &mut text_buf)
}

/// Choose the next safe in-page expand button to click.
pub fn select_expand_candidate(
    candidates: &[ExpandCandidate],
    page_url: &str,
) -> Option<ExpandDecision> {
    select_expand_candidate_for_mode(candidates, page_url, false)
}

/// Choose the next safe in-page expand button to click under the given `unfold` mode.
pub fn select_expand_candidate_for_mode(
    candidates: &[ExpandCandidate],
    page_url: &str,
    unfold: bool,
) -> Option<ExpandDecision> {
    let mut parsed_page_url = None;
    let mut text_buf = String::new();
    candidates
        .iter()
        .find(|c| {
            is_safe_expand_candidate_cached(
                c,
                page_url,
                &mut parsed_page_url,
                unfold,
                &mut text_buf,
            )
        })
        .map(|c| ExpandDecision {
            index: c.index,
            target: display_target(&c.selector, &c.text),
        })
}

/// Returns true if a closed `<details>` candidate is safe to unfold.
///
/// Opening `<details>` only sets the DOM `open` attribute (never triggers form
/// submission or network mutations), so only hidden-ancestor traps are excluded.
pub fn is_safe_unfold_details_candidate(c: &DetailsCandidate) -> bool {
    !c.hidden_ancestor
}

/// Select up to `max_details` safe closed `<details>` elements to unfold.
pub fn select_unfold_details(
    candidates: &[DetailsCandidate],
    max_details: usize,
) -> Vec<DetailsCandidate> {
    candidates
        .iter()
        .filter(|c| is_safe_unfold_details_candidate(c))
        .take(max_details)
        .cloned()
        .collect()
}

fn is_safe_unfold_accordion_candidate_cached(
    c: &AccordionCandidate,
    page_url: &str,
    parsed_page_url: &mut Option<Option<Url>>,
    text_buf: &mut String,
) -> bool {
    if !c.aria_expanded.eq_ignore_ascii_case("false") {
        return false;
    }
    if c.role.eq_ignore_ascii_case("tab") {
        return false;
    }
    if c.in_chrome_landmark {
        return false;
    }
    let haspopup = c.aria_haspopup.trim();
    if !haspopup.is_empty() && !haspopup.eq_ignore_ascii_case("false") {
        return false;
    }
    let guard = ControlGuard {
        tag: &c.tag,
        button_type: &c.button_type,
        text: &c.text,
        href: c.href.as_deref(),
        resolved_href: c.resolved_href.as_deref(),
        target_attr: &c.target_attr,
        in_form: c.in_form,
        has_form_action: c.has_form_action,
        mutating_method: &c.mutating_method,
        onclick: &c.onclick,
        id: &c.id,
        classes: &c.classes,
        selector: &c.selector,
        disabled: c.disabled,
    };
    is_non_destructive_control_with_buf(&guard, page_url, parsed_page_url, false, text_buf)
}

/// Returns true if an `aria-expanded="false"` accordion/FAQ toggle is safe to click.
pub fn is_safe_unfold_accordion_candidate(c: &AccordionCandidate, page_url: &str) -> bool {
    let mut parsed_page_url = None;
    let mut text_buf = String::new();
    is_safe_unfold_accordion_candidate_cached(c, page_url, &mut parsed_page_url, &mut text_buf)
}

/// Choose the next safe `aria-expanded="false"` accordion toggle to click.
pub fn select_unfold_accordion_candidate(
    candidates: &[AccordionCandidate],
    page_url: &str,
) -> Option<ExpandDecision> {
    let mut parsed_page_url = None;
    let mut text_buf = String::new();
    candidates
        .iter()
        .find(|c| {
            is_safe_unfold_accordion_candidate_cached(
                c,
                page_url,
                &mut parsed_page_url,
                &mut text_buf,
            )
        })
        .map(|c| ExpandDecision {
            index: c.index,
            target: format!("accordion:{}", display_target(&c.selector, &c.text)),
        })
}

fn is_safe_unfold_tab_candidate_cached(
    c: &TabCandidate,
    page_url: &str,
    parsed_page_url: &mut Option<Option<Url>>,
    text_buf: &mut String,
) -> bool {
    let guard = ControlGuard {
        tag: &c.tag,
        button_type: &c.button_type,
        text: &c.label,
        href: c.href.as_deref(),
        resolved_href: c.resolved_href.as_deref(),
        target_attr: &c.target_attr,
        in_form: c.in_form,
        has_form_action: c.has_form_action,
        mutating_method: &c.mutating_method,
        onclick: &c.onclick,
        id: &c.id,
        classes: &c.classes,
        selector: &c.selector,
        disabled: c.disabled,
    };
    is_non_destructive_control_with_buf(&guard, page_url, parsed_page_url, false, text_buf)
}

/// Returns true if a `[role="tab"]` control is safe to click for tab harvesting.
pub fn is_safe_unfold_tab_candidate(c: &TabCandidate, page_url: &str) -> bool {
    let mut parsed_page_url = None;
    let mut text_buf = String::new();
    is_safe_unfold_tab_candidate_cached(c, page_url, &mut parsed_page_url, &mut text_buf)
}

/// Select safe `[role="tab"]` controls in document order for tablists that have
/// at least 2 safe tabs, bounded by `max_tabs`.
pub fn select_unfold_tabs(
    candidates: &[TabCandidate],
    page_url: &str,
    max_tabs: usize,
) -> Vec<TabCandidate> {
    if max_tabs == 0 {
        return Vec::new();
    }
    let mut parsed_page_url = None;
    let mut text_buf = String::new();
    let mut safe: Vec<&TabCandidate> = Vec::with_capacity(candidates.len());
    let mut group_counts = std::collections::HashMap::<usize, usize>::new();
    for c in candidates {
        if is_safe_unfold_tab_candidate_cached(c, page_url, &mut parsed_page_url, &mut text_buf) {
            *group_counts.entry(c.group_id).or_insert(0) += 1;
            safe.push(c);
        }
    }
    safe.into_iter()
        .filter(|c| group_counts.get(&c.group_id).copied().unwrap_or(0) >= 2)
        .take(max_tabs)
        .cloned()
        .collect()
}

fn push_escaped_html(out: &mut String, raw: &str) {
    let bytes = raw.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        if last < i {
            out.push_str(&raw[last..i]);
        }
        out.push_str(esc);
        last = i + 1;
    }
    if last < bytes.len() {
        out.push_str(&raw[last..]);
    }
}

/// Render harvested tab panels as a visible semantic `<section>` with `<h3>`
/// headings so `rustscrapling-extract` captures every tab in document order.
pub fn build_tab_harvest_html(tabs: &[HarvestedTab]) -> String {
    let mut total_bytes = 0usize;
    let mut non_empty_count = 0usize;
    for t in tabs {
        let html = t.html.trim();
        if !html.is_empty() {
            non_empty_count += 1;
            total_bytes += html.len() + t.label.len() + 48;
        }
    }
    if non_empty_count == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(total_bytes + 56);
    out.push_str("<section data-rs-unfolded-tabs=\"1\">");
    let mut idx = 0usize;
    for tab in tabs {
        let html = tab.html.trim();
        if html.is_empty() {
            continue;
        }
        idx += 1;
        out.push_str("<div data-rs-unfolded-tab=\"1\"><h3>");
        let label = tab.label.trim();
        if label.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(out, "Tab {idx}");
        } else {
            push_escaped_html(&mut out, label);
        }
        out.push_str("</h3>");
        out.push_str(html);
        out.push_str("</div>");
    }
    out.push_str("</section>");
    out
}

/// Whether the document/container has scrollable overflow worth probing.
pub fn should_scroll_initial(metrics: ScrollMetrics) -> bool {
    metrics.scroll_height > metrics.client_height && metrics.client_height > 0
}

/// Next incremental scroll position, bounded by `scroll_height`.
pub fn next_scroll_position(metrics: ScrollMetrics) -> u64 {
    let step = metrics.client_height.max(800);
    metrics
        .scroll_top
        .saturating_add(step)
        .min(metrics.scroll_height)
}

/// Evaluate whether a scroll step loaded additional prose or stabilized.
pub fn evaluate_scroll_step(before: ScrollMetrics, after: ScrollMetrics) -> ScrollStepOutcome {
    let height_delta = after.scroll_height.saturating_sub(before.scroll_height);
    let text_delta = after.text_len.saturating_sub(before.text_len);
    if height_delta > 0 || text_delta > 0 {
        ScrollStepOutcome::Grew {
            height_delta,
            text_delta,
        }
    } else {
        ScrollStepOutcome::Stabilized
    }
}

pub(super) fn display_target(selector: &str, label: &str) -> String {
    let sel = selector.trim();
    let max_chars = if sel.is_empty() { 48 } else { 32 };
    let mut lbl = String::with_capacity(label.len().min(max_chars * 4));
    let mut count = 0usize;
    let mut need_space = false;
    for ch in label.chars() {
        if ch.is_whitespace() {
            if !lbl.is_empty() {
                need_space = true;
            }
        } else {
            if need_space {
                if count >= max_chars {
                    break;
                }
                lbl.push(' ');
                count += 1;
                need_space = false;
            }
            if count >= max_chars {
                break;
            }
            lbl.push(ch);
            count += 1;
        }
    }
    match (sel.is_empty(), lbl.is_empty()) {
        (false, false) => {
            if sel.contains(&lbl) {
                sel.to_owned()
            } else {
                format!("{sel} ({lbl})")
            }
        }
        (false, true) => sel.to_owned(),
        (true, false) => lbl,
        (true, true) => "element".to_owned(),
    }
}
