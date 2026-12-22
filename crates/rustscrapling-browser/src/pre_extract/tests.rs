
use super::*;

fn consent_btn(cmp: &str, id: &str, text: &str, index: usize) -> ConsentCandidate {
    ConsentCandidate {
        index,
        cmp: cmp.to_owned(),
        selector: format!("#{id}"),
        tag: "button".to_owned(),
        text: text.to_owned(),
        id: id.to_owned(),
        classes: String::new(),
        is_fixed_overlay: false,
        is_clickable_control: true,
    }
}

fn expand_btn(tag: &str, text: &str, index: usize) -> ExpandCandidate {
    ExpandCandidate {
        index,
        selector: format!("{tag}.btn-{index}"),
        tag: tag.to_owned(),
        button_type: "button".to_owned(),
        text: text.to_owned(),
        href: None,
        resolved_href: None,
        target_attr: String::new(),
        in_form: false,
        has_form_action: false,
        mutating_method: String::new(),
        onclick: String::new(),
        id: String::new(),
        classes: String::new(),
        disabled: false,
        from_playbook: false,
    }
}

#[test]
fn cmp_selects_reject_only_and_never_accept_all() {
    // OneTrust: Accept All first, Reject All second -> must pick Reject All.
    let onetrust = vec![
        consent_btn("onetrust", "onetrust-accept-btn-handler", "Accept All", 0),
        consent_btn("onetrust", "onetrust-reject-all-handler", "Reject All", 1),
    ];
    assert_eq!(
        select_consent_action(&onetrust),
        Some(ConsentDecision::Click {
            index: 1,
            target: "onetrust:#onetrust-reject-all-handler (Reject All)".into(),
        })
    );

    // Didomi: Agree first, Disagree second -> must pick Disagree.
    let didomi = vec![
        consent_btn("didomi", "didomi-notice-agree-button", "Agree & Close", 0),
        consent_btn(
            "didomi",
            "didomi-notice-disagree-button",
            "Continue without agreeing",
            1,
        ),
    ];
    assert!(matches!(
        select_consent_action(&didomi),
        Some(ConsentDecision::Click { index: 1, .. })
    ));

    // Quantcast: primary (Accept) vs secondary (Reject).
    let quantcast = vec![
        ConsentCandidate {
            index: 0,
            cmp: "quantcast".into(),
            selector: r#"button[mode="primary"]"#.into(),
            tag: "button".into(),
            text: "AGREE".into(),
            id: String::new(),
            classes: "qc-cmp2-summary-buttons".into(),
            is_fixed_overlay: false,
            is_clickable_control: true,
        },
        ConsentCandidate {
            index: 1,
            cmp: "quantcast".into(),
            selector: r#"button[mode="secondary"]"#.into(),
            tag: "button".into(),
            text: "DISAGREE".into(),
            id: String::new(),
            classes: "qc-cmp2-disagree-btn".into(),
            is_fixed_overlay: false,
            is_clickable_control: true,
        },
    ];
    assert!(matches!(
        select_consent_action(&quantcast),
        Some(ConsentDecision::Click { index: 1, .. })
    ));

    // Sourcepoint & Usercentrics reject-only selection.
    let sourcepoint = vec![
        consent_btn("sourcepoint", "sp-accept", "Accept All", 0),
        ConsentCandidate {
            index: 1,
            cmp: "sourcepoint".into(),
            selector: "button.sp_choice_type_13".into(),
            tag: "button".into(),
            text: "Reject All".into(),
            id: String::new(),
            classes: "sp_choice_type_13".into(),
            is_fixed_overlay: false,
            is_clickable_control: true,
        },
    ];
    assert!(matches!(
        select_consent_action(&sourcepoint),
        Some(ConsentDecision::Click { index: 1, .. })
    ));

    let usercentrics = vec![
        consent_btn("usercentrics", "uc-accept-all-button", "Accept All", 0),
        consent_btn("usercentrics", "uc-deny-all-button", "Deny All", 1),
    ];
    assert!(matches!(
        select_consent_action(&usercentrics),
        Some(ConsentDecision::Click { index: 1, .. })
    ));

    // If ONLY Accept All exists, NEVER click it!
    let accept_only = vec![
        consent_btn("onetrust", "onetrust-accept-btn-handler", "Accept All", 0),
        consent_btn("generic", "ja-agree", "すべて同意", 1),
    ];
    assert_eq!(select_consent_action(&accept_only), None);
}

#[test]
fn unknown_fixed_consent_overlay_is_hidden_when_no_reject_button_exists() {
    let candidates = vec![
        consent_btn("generic", "accept-btn", "Accept Cookies", 0),
        ConsentCandidate {
            index: 1,
            cmp: "generic".into(),
            selector: "div.cookie-modal".into(),
            tag: "div".into(),
            text: "We use cookies".into(),
            id: String::new(),
            classes: "cookie-modal".into(),
            is_fixed_overlay: true,
            is_clickable_control: false,
        },
    ];
    assert_eq!(
        select_consent_action(&candidates),
        Some(ConsentDecision::HideOverlay {
            index: 1,
            target: "hide-overlay:div.cookie-modal".into(),
        })
    );
}

#[test]
fn expand_filter_allows_safe_prose_buttons_and_rejects_dangerous_controls() {
    let page_url = "https://example.com/articles/123";

    let read_more = expand_btn("button", "Read more", 0);
    let ja_more = expand_btn("button", "続きを読む", 1);
    let ja_show = expand_btn("button", "もっと見る", 2);
    let in_page_anchor = ExpandCandidate {
        href: Some("#more".into()),
        resolved_href: Some("https://example.com/articles/123#more".into()),
        ..expand_btn("a", "Show more", 3)
    };
    assert!(is_safe_expand_candidate(&read_more, page_url));
    assert!(is_safe_expand_candidate(&ja_more, page_url));
    assert!(is_safe_expand_candidate(&ja_show, page_url));
    assert!(is_safe_expand_candidate(&in_page_anchor, page_url));

    // Login, purchase, external link, and form submit must ALL be rejected.
    let login = expand_btn("button", "ログインして続きを読む", 4);
    let buy = expand_btn("button", "Buy now to Read more", 5);
    let external_link = ExpandCandidate {
        href: Some("/other-page".into()),
        resolved_href: Some("https://example.com/other-page".into()),
        ..expand_btn("a", "Read more", 6)
    };
    let submit_input = ExpandCandidate {
        tag: "input".into(),
        button_type: "submit".into(),
        ..expand_btn("input", "Read more", 7)
    };
    let form_default_button = ExpandCandidate {
        tag: "button".into(),
        button_type: String::new(),
        in_form: true,
        ..expand_btn("button", "Read more", 8)
    };
    assert!(!is_safe_expand_candidate(&login, page_url));
    assert!(!is_safe_expand_candidate(&buy, page_url));
    assert!(!is_safe_expand_candidate(&external_link, page_url));
    assert!(!is_safe_expand_candidate(&submit_input, page_url));
    assert!(!is_safe_expand_candidate(&form_default_button, page_url));
}

#[test]
fn scroll_step_evaluation_detects_growth_and_stabilization() {
    let initial = ScrollMetrics {
        scroll_height: 2000,
        client_height: 800,
        scroll_top: 0,
        text_len: 500,
    };
    assert!(should_scroll_initial(initial));
    assert_eq!(next_scroll_position(initial), 800);

    let grew = ScrollMetrics {
        scroll_height: 2800,
        client_height: 800,
        scroll_top: 800,
        text_len: 950,
    };
    assert_eq!(
        evaluate_scroll_step(initial, grew),
        ScrollStepOutcome::Grew {
            height_delta: 800,
            text_delta: 450,
        }
    );

    let stabilized = ScrollMetrics {
        scroll_height: 2800,
        client_height: 800,
        scroll_top: 1600,
        text_len: 950,
    };
    assert_eq!(
        evaluate_scroll_step(grew, stabilized),
        ScrollStepOutcome::Stabilized
    );
}

#[test]
fn performed_actions_serialize_with_expected_schema() {
    let actions = vec![
        PerformedAction {
            kind: PerformedActionKind::Consent,
            target: "onetrust:#onetrust-reject-all-handler".into(),
        },
        PerformedAction {
            kind: PerformedActionKind::Expand,
            target: "button.more (続きを読む)".into(),
        },
        PerformedAction {
            kind: PerformedActionKind::Scroll,
            target: "window step=1 y=800 (+600h/+400chars)".into(),
        },
    ];
    let val = serde_json::to_value(&actions).unwrap();
    assert_eq!(val[0]["kind"], "consent");
    assert_eq!(val[0]["target"], "onetrust:#onetrust-reject-all-handler");
    assert_eq!(val[1]["kind"], "expand");
    assert_eq!(val[2]["kind"], "scroll");
}

fn accordion_btn(text: &str, index: usize) -> AccordionCandidate {
    AccordionCandidate {
        index,
        selector: format!("button.faq-{index}"),
        tag: "button".to_owned(),
        role: String::new(),
        button_type: "button".to_owned(),
        text: text.to_owned(),
        aria_expanded: "false".to_owned(),
        aria_haspopup: String::new(),
        href: None,
        resolved_href: None,
        target_attr: String::new(),
        in_form: false,
        has_form_action: false,
        mutating_method: String::new(),
        onclick: String::new(),
        id: String::new(),
        classes: format!("faq-{index}"),
        disabled: false,
        in_chrome_landmark: false,
    }
}

fn tab_btn(group_id: usize, label: &str, index: usize) -> TabCandidate {
    TabCandidate {
        index,
        group_id,
        selector: format!("#tab-{index}"),
        label: label.to_owned(),
        tag: "button".to_owned(),
        button_type: "button".to_owned(),
        aria_selected: "false".to_owned(),
        aria_controls: format!("panel-{index}"),
        href: None,
        resolved_href: None,
        target_attr: String::new(),
        in_form: false,
        has_form_action: false,
        mutating_method: String::new(),
        onclick: String::new(),
        id: format!("tab-{index}"),
        classes: "tab".to_owned(),
        disabled: false,
    }
}

#[test]
fn unfold_is_opt_in_by_default() {
    let opts = PreExtractOptions::default();
    assert!(!opts.unfold);
    assert_eq!(opts.max_unfold_details, DEFAULT_MAX_UNFOLD_DETAILS);
    assert_eq!(opts.max_unfold_accordions, DEFAULT_MAX_UNFOLD_ACCORDIONS);
    assert_eq!(opts.max_unfold_tabs, DEFAULT_MAX_UNFOLD_TABS);
    assert_eq!(
        opts.max_unfold_expand_clicks,
        DEFAULT_MAX_UNFOLD_EXPAND_CLICKS
    );
}

#[test]
fn unfold_details_skips_hidden_ancestors_and_respects_cap() {
    let candidates = vec![
        DetailsCandidate {
            index: 0,
            selector: "#faq-1".into(),
            summary_text: "Question 1".into(),
            id: "faq-1".into(),
            classes: String::new(),
            hidden_ancestor: false,
        },
        DetailsCandidate {
            index: 1,
            selector: "#trap".into(),
            summary_text: "Hidden trap".into(),
            id: "trap".into(),
            classes: String::new(),
            hidden_ancestor: true,
        },
        DetailsCandidate {
            index: 2,
            selector: "#faq-2".into(),
            summary_text: "Question 2".into(),
            id: "faq-2".into(),
            classes: String::new(),
            hidden_ancestor: false,
        },
        DetailsCandidate {
            index: 3,
            selector: "#faq-3".into(),
            summary_text: "Question 3".into(),
            id: "faq-3".into(),
            classes: String::new(),
            hidden_ancestor: false,
        },
    ];
    let picked = select_unfold_details(&candidates, 2);
    let indices: Vec<usize> = picked.iter().map(|c| c.index).collect();
    assert_eq!(indices, vec![0, 2]);
}

#[test]
fn unfold_accordion_guard_allows_safe_faq_and_blocks_destructive_controls() {
    let page_url = "https://docs.example.test/api";

    // Safe FAQ accordions including benign words containing short substrings
    // ("PostgreSQL", "payload", "border").
    assert!(is_safe_unfold_accordion_candidate(
        &accordion_btn("How do I configure PostgreSQL payload borders?", 0),
        page_url
    ));
    assert!(is_safe_unfold_accordion_candidate(
        &accordion_btn("よくある質問：料金プランの違い", 1),
        page_url
    ));

    // Already expanded, role="tab", chrome landmark, or popup menu -> rejected.
    assert!(!is_safe_unfold_accordion_candidate(
        &AccordionCandidate {
            aria_expanded: "true".into(),
            ..accordion_btn("Already open", 2)
        },
        page_url
    ));
    assert!(!is_safe_unfold_accordion_candidate(
        &AccordionCandidate {
            role: "tab".into(),
            ..accordion_btn("Python", 3)
        },
        page_url
    ));
    assert!(!is_safe_unfold_accordion_candidate(
        &AccordionCandidate {
            in_chrome_landmark: true,
            ..accordion_btn("Navigation Menu", 4)
        },
        page_url
    ));
    assert!(!is_safe_unfold_accordion_candidate(
        &AccordionCandidate {
            aria_haspopup: "menu".into(),
            ..accordion_btn("More options", 5)
        },
        page_url
    ));

    // Form submit, mutating HTTP method, delete/auth/purchase/POST, external link, disabled -> rejected.
    let dangerous = [
        AccordionCandidate {
            in_form: true,
            button_type: String::new(),
            ..accordion_btn("FAQ Question", 10)
        },
        AccordionCandidate {
            button_type: "submit".into(),
            ..accordion_btn("FAQ Question", 11)
        },
        AccordionCandidate {
            mutating_method: "post".into(),
            ..accordion_btn("FAQ Question", 12)
        },
        AccordionCandidate {
            mutating_method: "delete".into(),
            ..accordion_btn("FAQ Question", 13)
        },
        AccordionCandidate {
            onclick: "fetch('/api/delete')".into(),
            ..accordion_btn("FAQ Question", 14)
        },
        accordion_btn("Delete account", 15),
        accordion_btn("アカウントを削除する", 16),
        accordion_btn("Sign in to view", 17),
        accordion_btn("Buy pro plan", 18),
        accordion_btn("Post comment", 19),
        AccordionCandidate {
            tag: "a".into(),
            href: Some("https://other.example/login".into()),
            resolved_href: Some("https://other.example/login".into()),
            ..accordion_btn("FAQ Question", 20)
        },
        AccordionCandidate {
            disabled: true,
            ..accordion_btn("FAQ Question", 21)
        },
    ];
    for cand in &dangerous {
        assert!(
            !is_safe_unfold_accordion_candidate(cand, page_url),
            "should block dangerous accordion: {cand:?}"
        );
    }
}

#[test]
fn unfold_tabs_selects_safe_groups_filters_unsafe_and_builds_headed_html() {
    let page_url = "https://docs.example.test/sdk";
    let candidates = vec![
        TabCandidate {
            aria_selected: "true".into(),
            ..tab_btn(0, "Python", 0)
        },
        tab_btn(0, "Rust", 1),
        tab_btn(0, "curl", 2),
        // Unsafe tab in same group (form submit / delete) -> filtered out.
        TabCandidate {
            in_form: true,
            button_type: "submit".into(),
            ..tab_btn(0, "Submit", 3)
        },
        // Single-tab group -> ignored.
        tab_btn(1, "Solo Tab", 4),
    ];

    let selected = select_unfold_tabs(&candidates, page_url, 10);
    let labels: Vec<&str> = selected.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, vec!["Python", "Rust", "curl"]);

    // Cap is strictly enforced.
    let capped = select_unfold_tabs(&candidates, page_url, 2);
    assert_eq!(capped.len(), 2);

    // Harvest HTML includes escaped <h3> headings and skips empty panels.
    let html = build_tab_harvest_html(&[
        HarvestedTab {
            label: "Python <3.12>".into(),
            html: "<pre><code>print('hi')</code></pre>".into(),
        },
        HarvestedTab {
            label: "Empty".into(),
            html: "   ".into(),
        },
        HarvestedTab {
            label: "Rust".into(),
            html: "<pre><code>println!(\"hi\");</code></pre>".into(),
        },
    ]);
    assert!(html.starts_with("<section data-rs-unfolded-tabs=\"1\">"));
    assert!(html.contains("<h3>Python &lt;3.12&gt;</h3>"));
    assert!(html.contains("<h3>Rust</h3>"));
    assert!(!html.contains("<h3>Empty</h3>"));
}

#[test]
fn unfold_mode_extends_safe_expand_phrases_without_weakening_safety_guard() {
    let page_url = "https://example.test/compare";
    let show_all_ja = expand_btn("button", "すべて表示", 0);
    let show_all_en = expand_btn("button", "Show all", 1);
    let dangerous_delete = expand_btn("button", "削除してすべて表示", 2);
    let dangerous_post = ExpandCandidate {
        mutating_method: "post".into(),
        ..expand_btn("button", "Show all", 3)
    };

    // Without --unfold: extended phrases are NOT clicked.
    assert!(!is_safe_expand_candidate_for_mode(
        &show_all_ja,
        page_url,
        false
    ));
    assert!(!is_safe_expand_candidate_for_mode(
        &show_all_en,
        page_url,
        false
    ));

    // With --unfold: safe read-only phrases ARE clicked, dangerous controls remain blocked.
    assert!(is_safe_expand_candidate_for_mode(
        &show_all_ja,
        page_url,
        true
    ));
    assert!(is_safe_expand_candidate_for_mode(
        &show_all_en,
        page_url,
        true
    ));
    assert!(!is_safe_expand_candidate_for_mode(
        &dangerous_delete,
        page_url,
        true
    ));
    assert!(!is_safe_expand_candidate_for_mode(
        &dangerous_post,
        page_url,
        true
    ));
}

#[test]
fn chart_probe_js_and_validation_cover_major_libraries_and_escape_script_tags() {
    let probe = build_chart_probe_js();
    for needle in [
        "window.Chart",
        "window.echarts",
        "window.Highcharts",
        ".js-plotly-plot",
        "window.Apex",
        "rasterFallbacks",
    ] {
        assert!(probe.contains(needle), "probe JS missing {needle}");
    }

    assert_eq!(validate_chart_probe_payload(&json!({})), None);
    assert_eq!(
        validate_chart_probe_payload(&json!({"charts": [], "raster_fallbacks": []})),
        None
    );

    let payload = json!({
        "charts": [
            {
                "source": "chart_js",
                "chart_type": "bar",
                "title": "Sales </script> Q1",
                "labels": ["Jan", "Feb"],
                "series": [{ "name": "Rev", "values": [10, 20] }]
            },
            {
                "source": "echarts",
                "chart_type": "line",
                "title": "Latency",
                "labels": ["T1"],
                "series": [{ "name": "P99", "values": [42] }]
            }
        ],
        "raster_fallbacks": [
            { "element": "canvas", "selector": "#raw", "bounds": { "x": 0, "y": 0, "width": 200, "height": 100 } }
        ]
    });
    assert_eq!(validate_chart_probe_payload(&payload), Some((2, 1)));

    let inject = build_chart_inject_js(&payload);
    assert!(inject.contains("data-rustscrapling-charts"));
    assert!(!inject.contains("</script>"));
}

#[tokio::test]
async fn mock_cdp_chart_probe_extracts_and_injects_chart_payload() {
    use futures_util::{SinkExt, StreamExt};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    let probed = Arc::new(AtomicBool::new(false));
    let injected = Arc::new(AtomicBool::new(false));
    let probed_srv = Arc::clone(&probed);
    let injected_srv = Arc::clone(&injected);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let request: Value = serde_json::from_str(&text).unwrap();
            let method = request["method"].as_str().unwrap_or_default();
            let result = match method {
                "Target.createTarget" => json!({"targetId": "chart-tab"}),
                "Target.attachToTarget" => json!({"sessionId": "chart-session"}),
                "Page.enable"
                | "Page.setLifecycleEventsEnabled"
                | "Emulation.setFocusEmulationEnabled"
                | "Network.enable" => json!({}),
                "Page.navigate" => json!({"frameId": "chart-tab", "loaderId": "nav"}),
                "Page.getFrameTree" => {
                    json!({"frameTree":{"frame":{"id": "chart-tab", "url": "https://example.test/charts"}}})
                }
                "DOM.getDocument" => json!({"root":{
                    "nodeId": 1, "backendNodeId": 1, "nodeType": 9, "nodeName": "#document",
                    "localName": "", "nodeValue": ""
                }}),
                "DOM.getOuterHTML" => {
                    json!({"outerHTML": "<html><body><canvas id=\"c1\"></canvas></body></html>"})
                }
                "Runtime.evaluate" => {
                    let expr = request["params"]["expression"].as_str().unwrap_or_default();
                    let val = if expr.contains("window.Chart") && expr.contains(".js-plotly-plot") {
                        probed_srv.store(true, Ordering::SeqCst);
                        json!({
                            "charts": [
                                {
                                    "source": "chart_js",
                                    "chart_type": "bar",
                                    "title": "Revenue",
                                    "labels": ["Q1", "Q2"],
                                    "series": [{"name": "2026", "values": [100, 140]}]
                                }
                            ],
                            "raster_fallbacks": []
                        })
                    } else if expr.contains("data-rustscrapling-charts") {
                        injected_srv.store(true, Ordering::SeqCst);
                        json!(true)
                    } else {
                        json!({"candidates": [], "page_url": "https://example.test/charts"})
                    };
                    json!({"result": {"value": val}})
                }
                _ => json!({}),
            };
            ws.send(Message::Text(
                json!({"id": request["id"], "result": result})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            if method == "Page.navigate" {
                for ev in [
                    json!({"method":"Network.responseReceived","sessionId":"chart-session","params":{"requestId":"doc","type":"Document","response":{"url":"https://example.test/charts","status":200,"mimeType":"text/html","headers":{"Content-Type":"text/html"}}}}),
                    json!({"method":"Page.frameNavigated","sessionId":"chart-session","params":{"frame":{"id":"chart-tab","loaderId":"nav","url":"https://example.test/charts"}}}),
                    json!({"method":"Page.loadEventFired","sessionId":"chart-session","params":{"timestamp":1.0}}),
                ] {
                    ws.send(Message::Text(ev.to_string().into())).await.unwrap();
                }
            }
        }
    });

    let client = crate::BrowserClient::connect(&endpoint).await.unwrap();
    let resp = client
        .get(
            "https://example.test/charts",
            crate::BrowserGetOptions {
                navigation_timeout: Duration::from_secs(5),
                pre_extract: PreExtractOptions {
                    enabled: true,
                    dismiss_consent: false,
                    expand_content: false,
                    lazy_scroll: false,
                    extract_charts: true,
                    ..PreExtractOptions::default()
                },
                ..crate::BrowserGetOptions::default()
            },
        )
        .await
        .unwrap();

    assert!(probed.load(Ordering::SeqCst), "chart probe should have run");
    assert!(
        injected.load(Ordering::SeqCst),
        "chart payload should have been injected"
    );
    assert_eq!(resp.actions.len(), 1);
    assert_eq!(resp.actions[0].target, "charts:1:fallbacks:0");
}
