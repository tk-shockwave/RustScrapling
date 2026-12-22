//! The JavaScript that the passes run in the page.

use super::*;

pub(super) fn build_consent_probe_js(custom_selectors: &[String]) -> String {
    let custom_json = json!(custom_selectors).to_string();
    format!(
        r#"(() => {{
  const customSelectors = {custom_json};
  const list = [];
  const refs = [];
  const seen = new Set();

  function isVisible(el) {{
    if (!el || el.nodeType !== 1) return false;
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }}

  function descSelector(el) {{
    if (el.id) return '#' + el.id;
    const tag = (el.tagName || '').toLowerCase();
    const cls = typeof el.className === 'string'
      ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).join('.')
      : '';
    return cls ? tag + '.' + cls : tag;
  }}

  function pushCandidate(el, cmp, selector, isFixedOverlay, isClickable) {{
    if (!el || seen.has(el) || !isVisible(el)) return;
    seen.add(el);
    const idx = refs.length;
    refs.push(el);
    const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('title') || '').trim().slice(0, 120);
    const mode = el.getAttribute('mode');
    const sel = selector || descSelector(el) + (mode ? '[mode="' + mode + '"]' : '');
    list.push({{
      index: idx,
      cmp: cmp,
      selector: sel,
      tag: (el.tagName || '').toLowerCase(),
      text: text,
      id: el.id || '',
      classes: typeof el.className === 'string' ? el.className : '',
      is_fixed_overlay: !!isFixedOverlay,
      is_clickable_control: !!isClickable
    }});
  }}

  function collectButtons(root, cmp) {{
    if (!root) return;
    const nodes = root.querySelectorAll('button, [role="button"], input[type="button"], a');
    for (const btn of nodes) {{
      pushCandidate(btn, cmp, '', false, true);
    }}
  }}

  for (const sel of customSelectors) {{
    try {{
      for (const el of document.querySelectorAll(sel)) {{
        pushCandidate(el, 'playbook', sel, false, true);
      }}
    }} catch (_) {{}}
  }}

  const cmpContainers = [
    ['onetrust', '#onetrust-banner-sdk, #onetrust-consent-sdk, #onetrust-pc-sdk'],
    ['didomi', '#didomi-host, #didomi-notice, .didomi-popup-container'],
    ['quantcast', '.qc-cmp2-container, #qc-cmp2-main, #qc-cmp2-ui'],
    ['sourcepoint', '[id^="sp_message_container_"], .sp_message_container'],
    ['usercentrics', '#usercentrics-root, #uc-center-container, [data-testid="uc-container"]']
  ];
  for (const [cmp, sel] of cmpContainers) {{
    for (const container of document.querySelectorAll(sel)) {{
      if (!isVisible(container) && cmp !== 'usercentrics') continue;
      collectButtons(container, cmp);
      if (container.shadowRoot) {{
        collectButtons(container.shadowRoot, cmp);
      }}
    }}
  }}

  const consentRe = /(cookie|consent|gdpr|privacy|cmp|クッキー|プライバシー|同意)/i;
  const all = document.querySelectorAll('div, section, aside, dialog, [role="dialog"], [aria-modal="true"]');
  for (const el of all) {{
    if (!isVisible(el)) continue;
    if (el.querySelector('main, article')) continue;
    const style = window.getComputedStyle(el);
    if (style.position !== 'fixed' && style.position !== 'sticky') continue;
    const sig = (el.id || '') + ' ' + (typeof el.className === 'string' ? el.className : '') + ' ' + (el.getAttribute('aria-label') || '');
    const snippet = (el.innerText || '').slice(0, 300);
    if (!consentRe.test(sig) && !consentRe.test(snippet)) continue;
    collectButtons(el, 'generic');
    pushCandidate(el, 'generic', descSelector(el), true, false);
  }}

  window.__rsPreExtractConsent = refs;
  return {{ candidates: list }};
}})()"#
    )
}

pub(super) fn build_consent_click_js(index: usize) -> String {
    format!(
        r#"(() => {{
  const refs = window.__rsPreExtractConsent || [];
  const el = refs[{index}];
  delete window.__rsPreExtractConsent;
  if (!el) return false;
  try {{ el.click(); return true; }} catch (_) {{ return false; }}
}})()"#
    )
}

pub(super) fn build_consent_hide_js(index: usize) -> String {
    format!(
        r#"(() => {{
  const refs = window.__rsPreExtractConsent || [];
  const el = refs[{index}];
  delete window.__rsPreExtractConsent;
  if (!el) return false;
  try {{
    el.style.setProperty('display', 'none', 'important');
    el.style.setProperty('visibility', 'hidden', 'important');
    el.style.setProperty('pointer-events', 'none', 'important');
    if (document.documentElement && window.getComputedStyle(document.documentElement).overflow === 'hidden') {{
      document.documentElement.style.overflow = '';
    }}
    if (document.body && window.getComputedStyle(document.body).overflow === 'hidden') {{
      document.body.style.overflow = '';
    }}
    return true;
  }} catch (_) {{ return false; }}
}})()"#
    )
}

pub(super) fn build_expand_probe_js(custom_selectors: &[String]) -> String {
    let custom_json = json!(custom_selectors).to_string();
    format!(
        r#"(() => {{
  const customSelectors = {custom_json};
  const list = [];
  const refs = [];
  const seen = new Set();

  function isVisible(el) {{
    if (!el || el.nodeType !== 1) return false;
    if (el.dataset && el.dataset.rsExpanded === '1') return false;
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }}

  function descSelector(el) {{
    if (el.id) return '#' + el.id;
    const tag = (el.tagName || '').toLowerCase();
    const cls = typeof el.className === 'string'
      ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).join('.')
      : '';
    return cls ? tag + '.' + cls : tag;
  }}

  function pushCandidate(el, fromPlaybook, selector) {{
    if (!el || seen.has(el) || !isVisible(el)) return;
    seen.add(el);
    const idx = refs.length;
    refs.push(el);
    const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('title') || '').trim().slice(0, 120);
    const rawHref = el.getAttribute('href');
    const mutMethod = (
      el.getAttribute('formmethod') ||
      el.getAttribute('data-method') ||
      el.getAttribute('data-turbo-method') ||
      (el.hasAttribute('hx-post') ? 'post' : '') ||
      (el.hasAttribute('hx-put') ? 'put' : '') ||
      (el.hasAttribute('hx-delete') ? 'delete' : '') ||
      (el.hasAttribute('hx-patch') ? 'patch' : '')
    ).toLowerCase();
    list.push({{
      index: idx,
      selector: selector || descSelector(el),
      tag: (el.tagName || '').toLowerCase(),
      button_type: (el.getAttribute('type') || '').toLowerCase(),
      text: text,
      href: rawHref !== null ? rawHref : null,
      resolved_href: typeof el.href === 'string' && el.href ? el.href : null,
      target_attr: el.getAttribute('target') || '',
      in_form: Boolean(el.closest && el.closest('form')),
      has_form_action: Boolean(el.getAttribute('formaction')),
      mutating_method: mutMethod,
      onclick: el.getAttribute('onclick') || '',
      id: el.id || '',
      classes: typeof el.className === 'string' ? el.className : '',
      disabled: Boolean(el.disabled) || (el.getAttribute('aria-disabled') || '').toLowerCase() === 'true',
      from_playbook: !!fromPlaybook
    }});
  }}

  for (const sel of customSelectors) {{
    try {{
      for (const el of document.querySelectorAll(sel)) {{
        pushCandidate(el, true, sel);
      }}
    }} catch (_) {{}}
  }}

  const controls = document.querySelectorAll('button, [role="button"], a, summary, input[type="button"], input[type="submit"], span[onclick], div[onclick]');
  for (const el of controls) {{
    pushCandidate(el, false, '');
  }}

  window.__rsPreExtractExpand = refs;
  return {{ page_url: window.location.href || '', candidates: list }};
}})()"#
    )
}

pub(super) fn build_expand_click_js(index: usize) -> String {
    format!(
        r#"(() => {{
  const refs = window.__rsPreExtractExpand || [];
  const el = refs[{index}];
  delete window.__rsPreExtractExpand;
  if (!el) return false;
  try {{
    if (el.dataset) el.dataset.rsExpanded = '1';
    el.click();
    return true;
  }} catch (_) {{ return false; }}
}})()"#
    )
}

pub(super) fn build_unfold_details_probe_js() -> String {
    r#"(() => {
  const list = [];
  const refs = [];

  function hasHiddenAncestor(el) {
    let cur = el.parentElement;
    while (cur && cur !== document.documentElement) {
      if (cur.hasAttribute('hidden') || cur.hasAttribute('inert')) return true;
      if ((cur.getAttribute('aria-hidden') || '').toLowerCase() === 'true') return true;
      const st = window.getComputedStyle(cur);
      if (st && (st.display === 'none' || st.visibility === 'hidden')) return true;
      cur = cur.parentElement;
    }
    return false;
  }

  function descSelector(el) {
    if (el.id) return '#' + el.id;
    const cls = typeof el.className === 'string'
      ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).join('.')
      : '';
    return cls ? 'details.' + cls : 'details';
  }

  for (const el of document.querySelectorAll('details:not([open])')) {
    const idx = refs.length;
    refs.push(el);
    const summary = el.querySelector(':scope > summary') || el.querySelector('summary');
    const summaryText = summary ? (summary.innerText || summary.textContent || '').trim().slice(0, 120) : '';
    list.push({
      index: idx,
      selector: descSelector(el),
      summary_text: summaryText,
      id: el.id || '',
      classes: typeof el.className === 'string' ? el.className : '',
      hidden_ancestor: hasHiddenAncestor(el)
    });
  }

  window.__rsPreExtractDetails = refs;
  return { candidates: list };
})()"#
        .to_owned()
}

pub(super) fn build_unfold_details_open_js(indices: &[usize]) -> String {
    let idx_json = json!(indices).to_string();
    format!(
        r#"(() => {{
  const refs = window.__rsPreExtractDetails || [];
  delete window.__rsPreExtractDetails;
  const indices = {idx_json};
  let opened = 0;
  for (const i of indices) {{
    const el = refs[i];
    if (!el) continue;
    try {{
      el.open = true;
      el.setAttribute('open', '');
      opened++;
    }} catch (_) {{}}
  }}
  return opened;
}})()"#
    )
}

pub(super) fn build_unfold_accordion_probe_js() -> String {
    r#"(() => {
  const list = [];
  const refs = [];

  function isVisible(el) {
    if (!el || el.nodeType !== 1) return false;
    if (el.dataset && el.dataset.rsUnfolded === '1') return false;
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }

  function descSelector(el) {
    if (el.id) return '#' + el.id;
    const tag = (el.tagName || '').toLowerCase();
    const cls = typeof el.className === 'string'
      ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).join('.')
      : '';
    return cls ? tag + '.' + cls : tag;
  }

  for (const el of document.querySelectorAll('[aria-expanded="false"]')) {
    if (!isVisible(el)) continue;
    const idx = refs.length;
    refs.push(el);
    const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('title') || '').trim().slice(0, 120);
    const rawHref = el.getAttribute('href');
    const mutMethod = (
      el.getAttribute('formmethod') ||
      el.getAttribute('data-method') ||
      el.getAttribute('data-turbo-method') ||
      (el.hasAttribute('hx-post') ? 'post' : '') ||
      (el.hasAttribute('hx-put') ? 'put' : '') ||
      (el.hasAttribute('hx-delete') ? 'delete' : '') ||
      (el.hasAttribute('hx-patch') ? 'patch' : '')
    ).toLowerCase();
    list.push({
      index: idx,
      selector: descSelector(el),
      tag: (el.tagName || '').toLowerCase(),
      role: (el.getAttribute('role') || '').toLowerCase(),
      button_type: (el.getAttribute('type') || '').toLowerCase(),
      text: text,
      aria_expanded: (el.getAttribute('aria-expanded') || '').toLowerCase(),
      aria_haspopup: (el.getAttribute('aria-haspopup') || '').toLowerCase(),
      href: rawHref !== null ? rawHref : null,
      resolved_href: typeof el.href === 'string' && el.href ? el.href : null,
      target_attr: el.getAttribute('target') || '',
      in_form: Boolean(el.closest && el.closest('form')),
      has_form_action: Boolean(el.getAttribute('formaction')),
      mutating_method: mutMethod,
      onclick: el.getAttribute('onclick') || '',
      id: el.id || '',
      classes: typeof el.className === 'string' ? el.className : '',
      disabled: Boolean(el.disabled) || (el.getAttribute('aria-disabled') || '').toLowerCase() === 'true',
      in_chrome_landmark: Boolean(el.closest && el.closest('nav, footer, [role="navigation"], [role="banner"], [role="contentinfo"]'))
    });
  }

  window.__rsPreExtractAccordion = refs;
  return { page_url: window.location.href || '', candidates: list };
})()"#
        .to_owned()
}

pub(super) fn build_unfold_accordion_click_js(index: usize) -> String {
    format!(
        r#"(() => {{
  const refs = window.__rsPreExtractAccordion || [];
  const el = refs[{index}];
  delete window.__rsPreExtractAccordion;
  if (!el) return false;
  try {{
    if (el.dataset) el.dataset.rsUnfolded = '1';
    el.click();
    return true;
  }} catch (_) {{ return false; }}
}})()"#
    )
}

pub(super) fn build_unfold_tabs_probe_js() -> String {
    r#"(() => {
  const list = [];
  const refs = [];
  const groupEls = [];

  function isVisible(el) {
    if (!el || el.nodeType !== 1) return false;
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }

  function descSelector(el) {
    if (el.id) return '#' + el.id;
    const tag = (el.tagName || '').toLowerCase();
    const cls = typeof el.className === 'string'
      ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).join('.')
      : '';
    return cls ? tag + '.' + cls : tag;
  }

  function getGroupId(el) {
    const groupEl = (el.closest && el.closest('[role="tablist"]')) || el.parentElement || document.body;
    let gid = groupEls.indexOf(groupEl);
    if (gid === -1) {
      gid = groupEls.length;
      groupEls.push(groupEl);
    }
    return gid;
  }

  for (const el of document.querySelectorAll('[role="tab"]')) {
    if (!isVisible(el)) continue;
    const idx = refs.length;
    refs.push(el);
    const gid = getGroupId(el);
    const label = (el.innerText || el.getAttribute('aria-label') || el.getAttribute('title') || '').trim().slice(0, 120);
    const rawHref = el.getAttribute('href');
    const mutMethod = (
      el.getAttribute('formmethod') ||
      el.getAttribute('data-method') ||
      el.getAttribute('data-turbo-method') ||
      (el.hasAttribute('hx-post') ? 'post' : '') ||
      (el.hasAttribute('hx-put') ? 'put' : '') ||
      (el.hasAttribute('hx-delete') ? 'delete' : '') ||
      (el.hasAttribute('hx-patch') ? 'patch' : '')
    ).toLowerCase();
    list.push({
      index: idx,
      group_id: gid,
      selector: descSelector(el),
      label: label,
      tag: (el.tagName || '').toLowerCase(),
      button_type: (el.getAttribute('type') || '').toLowerCase(),
      aria_selected: (el.getAttribute('aria-selected') || '').toLowerCase(),
      aria_controls: el.getAttribute('aria-controls') || '',
      href: rawHref !== null ? rawHref : null,
      resolved_href: typeof el.href === 'string' && el.href ? el.href : null,
      target_attr: el.getAttribute('target') || '',
      in_form: Boolean(el.closest && el.closest('form')),
      has_form_action: Boolean(el.getAttribute('formaction')),
      mutating_method: mutMethod,
      onclick: el.getAttribute('onclick') || '',
      id: el.id || '',
      classes: typeof el.className === 'string' ? el.className : '',
      disabled: Boolean(el.disabled) || (el.getAttribute('aria-disabled') || '').toLowerCase() === 'true'
    });
  }

  window.__rsPreExtractTabs = refs;
  window.__rsPreExtractTabGroups = groupEls;
  window.__rsPreExtractTabPanels = {};
  return { page_url: window.location.href || '', candidates: list };
})()"#
        .to_owned()
}

pub(super) fn build_unfold_tab_activate_js(index: usize) -> String {
    format!(
        r#"(() => {{
  const refs = window.__rsPreExtractTabs || [];
  const el = refs[{index}];
  if (!el) return false;
  try {{
    if ((el.getAttribute('aria-selected') || '').toLowerCase() !== 'true') {{
      el.click();
    }}
    return true;
  }} catch (_) {{ return false; }}
}})()"#
    )
}

pub(super) fn build_unfold_tab_capture_js(index: usize, group_id: usize) -> String {
    format!(
        r#"(() => {{
  const refs = window.__rsPreExtractTabs || [];
  const groups = window.__rsPreExtractTabGroups || [];
  const panelsByGroup = window.__rsPreExtractTabPanels || (window.__rsPreExtractTabPanels = {{}});
  const el = refs[{index}];
  if (!el) return {{ label: '', html: '' }};
  const label = (el.innerText || el.getAttribute('aria-label') || el.getAttribute('title') || '').trim().slice(0, 120);

  function isVisible(node) {{
    if (!node || node.nodeType !== 1) return false;
    if (node.hasAttribute('hidden')) return false;
    const st = window.getComputedStyle(node);
    return !!st && st.display !== 'none' && st.visibility !== 'hidden';
  }}

  let panel = null;
  const controls = el.getAttribute('aria-controls');
  if (controls) {{
    panel = document.getElementById(controls);
  }}
  if (!panel && el.id) {{
    for (const cand of document.querySelectorAll('[role="tabpanel"][aria-labelledby]')) {{
      const ids = (cand.getAttribute('aria-labelledby') || '').trim().split(/\s+/);
      if (ids.includes(el.id)) {{
        panel = cand;
        break;
      }}
    }}
  }}
  if (!panel) {{
    const groupEl = groups[{group_id}];
    const scope = (groupEl && groupEl.parentElement) || document.body;
    for (const cand of scope.querySelectorAll('[role="tabpanel"]')) {{
      if (isVisible(cand)) {{
        panel = cand;
        break;
      }}
    }}
  }}
  if (!panel) return {{ label: label, html: '' }};

  const tracked = panelsByGroup[{group_id}] || (panelsByGroup[{group_id}] = []);
  if (!tracked.includes(panel)) tracked.push(panel);
  const html = (panel.innerHTML || '').trim();
  return {{ label: label, html: html }};
}})()"#
    )
}

pub(super) fn build_unfold_tab_inject_js(group_id: usize, combined_html: &str) -> String {
    let html_json = json!(combined_html).to_string();
    format!(
        r#"(() => {{
  const groups = window.__rsPreExtractTabGroups || [];
  const panelsByGroup = window.__rsPreExtractTabPanels || {{}};
  const groupEl = groups[{group_id}];
  const panels = panelsByGroup[{group_id}] || [];
  for (const p of panels) {{
    try {{ p.setAttribute('hidden', ''); }} catch (_) {{}}
  }}
  if (!groupEl) return false;
  try {{
    groupEl.insertAdjacentHTML('afterend', {html_json});
    return true;
  }} catch (_) {{ return false; }}
}})()"#
    )
}

pub(super) fn build_unfold_tabs_cleanup_js() -> String {
    r#"(() => {
  delete window.__rsPreExtractTabs;
  delete window.__rsPreExtractTabGroups;
  delete window.__rsPreExtractTabPanels;
  return true;
})()"#
        .to_owned()
}

pub(super) fn build_scroll_measure_js(selector: Option<&str>) -> String {
    let sel_json = json!(selector).to_string();
    format!(
        r#"(() => {{
  const sel = {sel_json};
  const root = sel ? document.querySelector(sel) : (document.scrollingElement || document.documentElement || document.body);
  if (!root) return null;
  const main = document.querySelector('main, [role="main"]') || document.body;
  const textLen = ((main && main.innerText) || '').replace(/\s+/g, '').length;
  return {{
    scroll_height: root.scrollHeight || 0,
    client_height: sel ? (root.clientHeight || 0) : (window.innerHeight || root.clientHeight || 0),
    scroll_top: sel ? (root.scrollTop || 0) : (window.scrollY || root.scrollTop || 0),
    text_len: textLen
  }};
}})()"#
    )
}

pub(super) fn build_scroll_to_js(selector: Option<&str>, y: u64) -> String {
    let sel_json = json!(selector).to_string();
    format!(
        r#"(() => {{
  const sel = {sel_json};
  if (sel) {{
    const el = document.querySelector(sel);
    if (!el) return false;
    el.scrollTop = {y};
    return true;
  }}
  window.scrollTo(0, {y});
  return true;
}})()"#
    )
}
