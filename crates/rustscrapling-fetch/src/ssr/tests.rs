
use super::*;

#[test]
fn extracts_next_data_payload_into_semantic_html() {
    let html = r#"<!doctype html><html><head><title>App</title></head><body>
            <div id="__next"></div>
            <script id="__NEXT_DATA__" type="application/json">{
                "props": {
                    "pageProps": {
                        "article": {
                            "title": "Zero-Browser SSR Hydration in Rust",
                            "articleBody": "Modern Next.js sites frequently ship the full article body inside the embedded __NEXT_DATA__ script payload even when the initial DOM shell is minimal. Extracting this payload directly on the HTTP tier eliminates headless browser startup latency and cuts memory usage dramatically.",
                            "slug": "zero-browser-ssr-hydration",
                            "url": "https://example.test/articles/ssr"
                        }
                    }
                },
                "buildId": "abc123def456"
            }</script>
            <script src="/_next/static/chunks/main.js"></script>
        </body></html>"#;

    let res = extract_ssr_hydration(html, "https://example.test/articles/ssr")
        .expect("should extract Next.js SSR payload");
    assert_eq!(res.kind, SsrPayloadKind::NextData);
    assert_eq!(
        res.title.as_deref(),
        Some("Zero-Browser SSR Hydration in Rust")
    );
    assert!(res.html.contains("data-ssr-source=\"next_data\""));
    assert!(res
        .html
        .contains("eliminates headless browser startup latency"));
    assert!(!res.html.contains("abc123def456"));
}

#[test]
fn extracts_nuxt_and_initial_state_and_json_ld() {
    let nuxt_html = r#"<!doctype html><html><body><div id="__nuxt"></div>
            <script>window.__NUXT__={"data":[{"title":"Nuxt Hydrated Report","body":"This Nuxt server-rendered payload carries the complete technical report inside window.__NUXT__ so the HTTP tier can hydrate it cleanly without launching Chrome or executing untrusted JavaScript bundles on the client."}]};</script>
        </body></html>"#;
    let nuxt = extract_ssr_hydration(nuxt_html, "https://example.test/nuxt")
        .expect("should extract Nuxt payload");
    assert_eq!(nuxt.kind, SsrPayloadKind::NuxtData);
    assert!(nuxt.html.contains("Nuxt Hydrated Report"));

    let state_html = r#"<!doctype html><html><body><div id="root"></div>
            <script>window.__INITIAL_STATE__ = JSON.parse("{\"headline\":\"Initial State Story\",\"content\":\"Embedded Redux and Apollo initial state payloads often wrap serialized JSON inside JSON.parse string literals. Unescaping and parsing the literal safely yields the full article prose directly on the HTTP tier.\"}");</script>
        </body></html>"#;
    let state = extract_ssr_hydration(state_html, "https://example.test/state")
        .expect("should extract window.__INITIAL_STATE__ JSON.parse payload");
    assert_eq!(state.kind, SsrPayloadKind::InitialState);
    assert!(state.html.contains("Initial State Story"));

    let ld_html = r#"<!doctype html><html><head>
            <script type="application/ld+json">{
                "@context": "https://schema.org",
                "@type": "NewsArticle",
                "headline": "Schema.org JSON-LD Article Extraction",
                "articleBody": "News publishers routinely embed the complete article text inside Schema.org JSON-LD structured data blocks. When the visible DOM is gated behind a client-side shell, extracting the JSON-LD articleBody recovers the full text cleanly."
            }</script>
        </head><body><div id="app"></div><script src="/bundle.js"></script></body></html>"#;
    let ld = extract_ssr_hydration(ld_html, "https://example.test/news")
        .expect("should extract rich JSON-LD payload");
    assert_eq!(ld.kind, SsrPayloadKind::JsonLd);
    assert!(ld.html.contains("Schema.org JSON-LD Article Extraction"));
}

#[test]
fn rejects_tiny_metadata_only_json_ld_and_empty_next_data() {
    let tiny_ld = r#"<html><head><script type="application/ld+json">{"name":"metadata"}</script></head><body></body></html>"#;
    assert!(extract_ssr_hydration(tiny_ld, "https://example.test/").is_none());

    let empty_next = r#"<html><body><div id="__next"></div><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{}},"buildId":"123"}</script></body></html>"#;
    assert!(extract_ssr_hydration(empty_next, "https://example.test/").is_none());
}

#[test]
fn a_payload_that_only_repeats_the_head_description_is_not_the_page() {
    // nhk.or.jp: a `WebSite` node above an empty application root.
    let description = "公式ホームページ。ニュースのご紹介をはじめ、朝ドラ・大河ドラマ・紅白歌合戦など多彩な番組、イベント情報、受信契約や経営情報、オンラインサービスもご案内します。";
    let page = |body: &str| {
        format!(
            r#"<html><head><meta name="description" content="{description}">
                <meta property="og:description" content="{description}">
                <script type="application/ld+json">{{"@type":"Website","name":"日本放送協会","description":"{description}"{body}}}</script>
                </head><body><div id="app"></div></body></html>"#
        )
    };
    assert!(extract_ssr_hydration(&page(""), "https://example.jp/").is_none());
    // The names of other nodes are headings, not content.
    let publisher = r#","publisher":[{"@type":"Organization","name":"NHK放送センターの案内"}]"#;
    assert!(extract_ssr_hydration(&page(publisher), "https://example.jp/").is_none());
    let with_body = format!(r#","text":"{}""#, "本文はここに続きます。".repeat(10));
    let hydrated = extract_ssr_hydration(&page(&with_body), "https://example.jp/")
        .expect("text beyond the description is content");
    assert!(hydrated.html.contains("本文はここに続きます"));
}

#[test]
fn a_menu_is_not_content() {
    let menu = (1..=20)
        .map(|n| format!(r#"{{"title":"会社概要とアクセスの案内{n}","url":"/{n}"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let html = format!(
        r#"<html><body><div id="__next"></div><script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"title":"株式会社サンプル","menu":[{menu}]}}}}}}</script></body></html>"#
    );
    assert!(extract_ssr_hydration(&html, "https://example.jp/").is_none());
}

#[test]
fn a_feed_keeps_the_titles_of_its_entries() {
    let summary =
        "毎日の暮らしの中で見つけた小さな工夫を、写真と一緒に丁寧に紹介している記事です。";
    let html = format!(
        r#"<html><body><div id="__next"></div><script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{
                "name":"Next.MetadataOutlet","heading":{{"title":"今日の注目記事"}},
                "menu":[{{"title":"Login"}}],
                "meta":[{{"name":"twitter:app:name:iphone","content":"x"}}],
                "ranking":[{{"name":"説明のない記事でも題名は残る","url":"/n/1"}}],
                "notes":[{{"name":"家のごはんが増える話","description":"{summary}その一"}},{{"name":"京都で過ごした特別な時間","description":"{summary}その二"}}]
            }}}}}}</script></body></html>"#
    );
    let hydrated = extract_ssr_hydration(&html, "https://example.jp/").unwrap();
    assert_eq!(hydrated.title.as_deref(), Some("今日の注目記事"));
    for title in [
        "説明のない記事でも題名は残る",
        "家のごはんが増える話",
        "京都で過ごした特別な時間",
    ] {
        assert!(
            hydrated.html.contains(&format!("<h3>{title}</h3>")),
            "{title}"
        );
    }
    for noise in ["MetadataOutlet", "Login", "twitter:app"] {
        assert!(!hydrated.html.contains(noise), "{noise}");
    }
    for real in ["GitHub", "JavaScript", "Node.js", "Claude Code"] {
        assert!(!looks_like_component_name(real), "{real}");
    }
}

#[test]
fn extracts_cjk_ssr_payload_with_cjk_threshold() {
    let jp_html = r#"<!doctype html><html><body><div id="__next"></div>
            <script id="__NEXT_DATA__" type="application/json">{
                "props": {
                    "pageProps": {
                        "title": "日本語SSRハイドレーション検証",
                        "articleBody": "サーバーサイドレンダリングされた日本語記事の本文データが埋め込みJSONに含まれている場合、ヘッドレスブラウザを起動せずにHTTP層で高速に抽出できます。"
                    }
                }
            }</script>
        </body></html>"#;
    let res = extract_ssr_hydration(jp_html, "https://example.jp/article")
        .expect("should extract CJK SSR payload");
    assert_eq!(res.kind, SsrPayloadKind::NextData);
    assert!(res.html.contains("日本語SSRハイドレーション検証"));
}

#[test]
fn extracts_sveltekit_unquoted_devalue_and_fetched_scripts() {
    // 1. SvelteKit 2.x `devalue.uneval` with unquoted keys, `void 0`, `new Date`,
    //    single-quoted strings with braces, and root vs leaf route priority.
    let uneval_html = r#"<!doctype html><html><head><title>App</title></head><body>
            <script>
            {
                __sveltekit_9f8e7d = { base: "" };
                const data = [
                    {type:"data",data:{siteTitle:"Global Layout Shell",meta:void 0},uses:{}},
                    {type:"data",data:{published:new Date("2026-12-15T00:00:00Z"),article:{title:'SvelteKit Devalue Zero-DOM {Fast} Extraction',body:"SvelteKit frequently serializes route data using unquoted JS object keys, single-quoted strings, and void 0 sentinels. Normalizing JS literals cleanly without a DOM parser recovers the full article on Tier 1.5 HTTP."}},uses:{params:["slug"]},}
                ];
            }
            </script>
        </body></html>"#;

    let res = extract_ssr_hydration(uneval_html, "https://example.test/svelte-uneval")
        .expect("should extract SvelteKit devalue.uneval payload");
    assert_eq!(res.kind, SsrPayloadKind::SvelteKitData);
    assert_eq!(
        res.title.as_deref(),
        Some("SvelteKit Devalue Zero-DOM {Fast} Extraction")
    );
    assert!(res.html.contains("Normalizing JS literals cleanly"));

    // 2. Standalone `<script type="application/json" data-sveltekit-fetched>`
    //    with double-encoded JSON `body` and no `__sveltekit_` marker.
    let fetched_html = r#"<!doctype html><html><body>
            <script type="application/json" data-sveltekit-fetched data-url="/api/posts/42">{"status":200,"statusText":"OK","headers":{"content-type":"application/json"},"body":"{\"title\":\"SvelteKit Fetched API Hydration\",\"articleBody\":\"Server-side load functions in SvelteKit serialize fetch() responses directly into data-sveltekit-fetched script tags. Unwrapping the nested JSON body string yields the primary article content in microseconds without launching a browser.\"}"}</script>
        </body></html>"#;

    assert!(has_ssr_markers(fetched_html.as_bytes()));
    let fetched = extract_ssr_hydration(fetched_html, "https://example.test/posts/42")
        .expect("should extract data-sveltekit-fetched payload");
    assert_eq!(fetched.kind, SsrPayloadKind::SvelteKitData);
    assert_eq!(
        fetched.title.as_deref(),
        Some("SvelteKit Fetched API Hydration")
    );
    assert!(fetched
        .html
        .contains("Unwrapping the nested JSON body string"));
}

#[test]
fn extracts_remix_context_with_guard_and_leaf_route_priority() {
    let html = r#"<!doctype html><html><body>
            <script>
            if (!window.__remixContext) {
                window.__remixContext = {
                    "url": "/blog/remix-perf",
                    "state": {
                        "loaderData": {
                            "root": {
                                "title": "Global Site Brand Header",
                                "nav": ["Home", "Docs"]
                            },
                            "routes/blog.$slug": {
                                "title": "Remix Zero-DOM Leaf Route Extraction",
                                "content": "Remix applications embed both root layout loaderData and leaf route loaderData inside window.__remixContext. Prioritizing non-root routes ensures the actual article headline and prose win over global site chrome.",
                                "error": undefined
                            }
                        }
                    }
                };
            }
            </script>
        </body></html>"#;

    let res = extract_ssr_hydration(html, "https://example.test/blog/remix-perf")
        .expect("should extract guarded Remix context");
    assert_eq!(res.kind, SsrPayloadKind::RemixContext);
    assert_eq!(
        res.title.as_deref(),
        Some("Remix Zero-DOM Leaf Route Extraction")
    );
    assert!(res.html.contains("Prioritizing non-root routes"));
}

#[test]
fn extracts_vitepress_and_vuepress_hydration_payloads() {
    // 1. VitePress `window.__VP_PAGE_DATA__ = JSON.parse("...")` with headers & themeConfig noise.
    let vp_html = r#"<!doctype html><html><body>
            <script>window.__VP_PAGE_DATA__ = JSON.parse("{\"title\":\"VitePress Zero-DOM Guide\",\"description\":\"Fast static documentation generator powered by Vite and Vue 3.\",\"frontmatter\":{\"title\":\"VitePress Zero-DOM Guide\"},\"headers\":[{\"level\":2,\"title\":\"Architecture Overview\",\"slug\":\"architecture-overview\"}],\"content\":\"VitePress embeds structured page data, frontmatter, and section headings in hydration scripts. Extracting pageData directly recovers clean documentation prose and headings without rendering the Vue SPA in Chrome.\",\"themeConfig\":{\"nav\":[{\"text\":\"Home\",\"link\":\"/\"}]}}");</script>
        </body></html>"#;

    let vp = extract_ssr_hydration(vp_html, "https://docs.example.test/guide")
        .expect("should extract VitePress __VP_PAGE_DATA__");
    assert_eq!(vp.kind, SsrPayloadKind::VitePressData);
    assert_eq!(vp.title.as_deref(), Some("VitePress Zero-DOM Guide"));
    assert!(vp.html.contains("<h2>Architecture Overview</h2>"));
    assert!(vp
        .html
        .contains("Extracting pageData directly recovers clean documentation prose"));

    // 2. VitePress base64 `JSON.parse(atob("..."))`
    let payload = r#"{"title":"VitePress Base64 Hydration","content":"Some VitePress and VuePress deployments encode site or page hydration payloads via base64 atob wrappers to avoid HTML script-tag escaping pitfalls during server-side rendering."}"#;
    let b64 = base64::engine::general_purpose::STANDARD.encode(payload);
    let vp_b64_html = format!(
        r#"<!doctype html><html><body><script>window.__VP_SITE_DATA__ = JSON.parse(atob("{b64}"));</script></body></html>"#
    );
    let vp_b64 = extract_ssr_hydration(&vp_b64_html, "https://docs.example.test/b64")
        .expect("should extract base64 VitePress payload");
    assert_eq!(vp_b64.kind, SsrPayloadKind::VitePressData);
    assert_eq!(vp_b64.title.as_deref(), Some("VitePress Base64 Hydration"));

    // 3. VuePress `window.__VUEPRESS_SSR_CONTEXT__` with CJK content.
    let vuepress_html = r#"<!doctype html><html><body>
            <script>window.__VUEPRESS_SSR_CONTEXT__ = {"page":{"title":"VuePress日本語ドキュメント抽出","frontmatter":{"description":"VuePressのSSRコンテキストから本文とメタデータを高速に抽出する検証テストです。"},"content":"VuePressやVitePressで構築された技術ドキュメントサイトは、ハイドレーション用のページデータをインラインスクリプトに埋め込むため、ゼロDOM抽出で高速に本文を取得できます。"}};</script>
        </body></html>"#;

    let vuepress = extract_ssr_hydration(vuepress_html, "https://vuepress.example.jp/guide")
        .expect("should extract VuePress CJK payload");
    assert_eq!(vuepress.kind, SsrPayloadKind::VitePressData);
    assert_eq!(
        vuepress.title.as_deref(),
        Some("VuePress日本語ドキュメント抽出")
    );
    assert!(vuepress.html.contains("ゼロDOM抽出で高速に本文を取得"));
}

#[test]
fn extracts_json_ld_scholarly_and_editorial_articles_with_metadata() {
    let scholarly_html = r#"<!doctype html><html><head>
            <script type="application/ld+json">
            /*<![CDATA[*/
            {
                "@context": "https://schema.org",
                "@graph": [
                    {"@type": "WebSite", "name": "Academic Press"},
                    {
                        "@type": ["ScholarlyArticle", "Article"],
                        "headline": "Zero-DOM Structured Extraction for Web Agents",
                        "author": [
                            {"@type": "Person", "name": "Dr. Kenji Sato"},
                            {"@type": "Person", "givenName": "Elena", "familyName": "Vance"}
                        ],
                        "datePublished": "2026-11-20",
                        "dateModified": "2026-12-01",
                        "identifier": [
                            {"@type": "PropertyValue", "propertyID": "DOI", "value": "https://doi.org/10.1145/3600000.3600123"}
                        ],
                        "citation": [
                            "https://arxiv.org/abs/2501.01234",
                            {"@type": "CreativeWork", "url": "https://doi.org/10.1038/s41586-026-00001-x"}
                        ],
                        "abstract": "We present a single-pass byte-scanning extractor for embedded JSON-LD scholarly payloads.",
                        "articleBody": "Modern editorial and academic publishers embed rich Schema.org JSON-LD blocks directly in HTML head elements.\n\nBy parsing ScholarlyArticle, NewsArticle, BlogPosting, and TechArticle nodes directly without constructing a DOM tree, retrieval pipelines recover full prose, authors, publication dates, and DOI citation graphs in under two milliseconds."
                    }
                ]
            }
            /*]]>*/
            </script>
        </head><body><div id="app"></div></body></html>"#;

    let article = extract_json_ld_article(scholarly_html, "https://journal.example.org/p/123")
        .expect("should extract ScholarlyArticle from @graph");
    assert_eq!(article.schema_type.as_deref(), Some("ScholarlyArticle"));
    assert_eq!(
        article.title.as_deref(),
        Some("Zero-DOM Structured Extraction for Web Agents")
    );
    assert_eq!(article.authors, vec!["Dr. Kenji Sato", "Elena Vance"]);
    assert_eq!(article.date_published.as_deref(), Some("2026-11-20"));
    assert_eq!(article.date_modified.as_deref(), Some("2026-12-01"));
    assert_eq!(article.doi.as_deref(), Some("10.1145/3600000.3600123"));
    assert!(article
        .citation_links
        .contains(&"https://doi.org/10.1145/3600000.3600123".to_owned()));
    assert!(article
        .citation_links
        .contains(&"https://arxiv.org/abs/2501.01234".to_owned()));
    assert!(article
        .citation_links
        .contains(&"https://doi.org/10.1038/s41586-026-00001-x".to_owned()));

    let hydrated = extract_ssr_hydration(scholarly_html, "https://journal.example.org/p/123")
        .expect("should hydrate ScholarlyArticle via extract_ssr_hydration");
    assert_eq!(hydrated.kind, SsrPayloadKind::JsonLd);
    assert!(hydrated
        .html
        .contains("data-schema-type=\"ScholarlyArticle\""));
    assert!(hydrated
        .html
        .contains("<meta name=\"author\" content=\"Dr. Kenji Sato\">"));
    assert!(hydrated
        .html
        .contains("<meta property=\"article:published_time\" content=\"2026-11-20\">"));
    assert!(hydrated
        .html
        .contains("<meta name=\"citation_doi\" content=\"10.1145/3600000.3600123\">"));
    assert!(hydrated.html.contains("data-ssr-citations=\"true\""));

    // TechArticle & BlogPosting with unescaped newline in JSON string + CJK text.
    let tech_html = "<!doctype html><html><head><script type=\"application/ld+json\">{\n\
            \"@context\": \"https://schema.org\",\n\
            \"@type\": \"TechArticle\",\n\
            \"headline\": \"Rust高速パーサー設計とベンチマーク\",\n\
            \"author\": \"Masaki Inoue\",\n\
            \"datePublished\": \"2026-12-15\",\n\
            \"articleBody\": \"ゼロDOMバイトスキャンによる構造化データ抽出は、大規模HTML文書でもキャッシュ効率が高く、ヘッドレスブラウザを起動せずに主要な本文と引用情報を取得できます。\n改行文字が直接含まれるCMS出力のJSON-LDでも安全にパースされます。\"\n\
        }</script></head><body></body></html>";

    let tech = extract_json_ld_article(tech_html, "https://tech.example.jp/rust-parser")
        .expect("should extract TechArticle with raw newline & CJK");
    assert_eq!(tech.schema_type.as_deref(), Some("TechArticle"));
    assert_eq!(tech.authors, vec!["Masaki Inoue"]);
    assert_eq!(tech.date_published.as_deref(), Some("2026-12-15"));
    let tech_hydrated = extract_ssr_hydration(tech_html, "https://tech.example.jp/rust-parser")
        .expect("should hydrate TechArticle");
    assert_eq!(tech_hydrated.kind, SsrPayloadKind::JsonLd);
    assert!(tech_hydrated.html.contains("ゼロDOMバイトスキャン"));
}

#[test]
fn handles_malformed_scripts_comments_and_non_spa_fast_miss() {
    let malformed = r#"<!doctype html><html><head>
            <!-- <script type="application/ld+json">{"@type":"Article","headline":"Commented Out","articleBody":"Should never be extracted because it is inside an HTML comment block."}</script> -->
            <script id="__VP_PAGE_DATA__" />
            <script type="application/ld+json">{"@type":"NewsArticle","headline":"Truncated"
            <script>window.__remixContext = { broken: [1, 2, };</script>
            <script type="application/json" data-sveltekit-fetched>not valid json</script>
        </head><body><p>Normal page body.</p></body></html>"#;

    assert!(extract_ssr_hydration(malformed, "https://example.test/bad").is_none());
    assert!(extract_json_ld_article(malformed, "https://example.test/bad").is_none());

    // Non-SPA HTML with lots of hyphens, underscores, and ordinary scripts must fast-miss.
    let mut clean_html = String::with_capacity(64 * 1024);
    clean_html.push_str("<!doctype html><html><head><title>Plain Static Site</title></head><body>");
    for i in 0..400 {
        let _ = write!(
                clean_html,
                "<section class=\"article-section-item\" data-row-index=\"{i}\"><p>Plain editorial paragraph_value with normal prose and 1 + 2 = 3 arithmetic.</p></section>"
            );
    }
    clean_html.push_str("<script>const my_var = 42; console.log(my_var);</script></body></html>");
    assert!(!has_ssr_markers(clean_html.as_bytes()));
    assert!(!has_json_ld_markers(clean_html.as_bytes()));
    assert!(extract_ssr_hydration(&clean_html, "https://example.test/plain").is_none());
    assert!(extract_json_ld_article(&clean_html, "https://example.test/plain").is_none());
}

#[test]
#[ignore = "Run with --release -- --ignored --nocapture for Loop 6-06 micro-benchmarks"]
fn bench_loop6_06_tier15_structured_coverage() {
    use std::hint::black_box;
    use std::time::Instant;

    // 1. 400 KB non-matching static HTML (with realistic hyphens, underscores, scripts).
    let mut clean_400k = String::with_capacity(420_000);
    clean_400k.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Static Docs</title></head><body><main>");
    let mut i = 0usize;
    while clean_400k.len() < 400_000 {
        let _ = write!(
                clean_400k,
                "<article class=\"post-card-item\" data-item-id=\"row_{i}\"><h2>Section Heading {i}</h2><p>Ordinary server-rendered HTML prose with hyphenated-words, snake_case_identifiers, and a + b formulas but no SPA hydration markers.</p></article>"
            );
        i += 1;
    }
    clean_400k
        .push_str("<script>const app_cfg = { debug_mode: false };</script></main></body></html>");

    // 2. SvelteKit (`__sveltekit_*` devalue + `data-sveltekit-fetched`).
    let svelte_html = r#"<!doctype html><html><body>
            <script>{ __sveltekit_a1b2c3 = { base: "" }; const data = [{type:"data",data:{layout:void 0},uses:{}},{type:"data",data:{article:{title:"SvelteKit Benchmark Article",body:"SvelteKit zero-DOM extraction parses inline devalue object literals and fetched API envelopes cleanly in pure Rust without launching a headless browser, preserving structured prose and low latency across modern SPA deployments."}},uses:{}}]; }</script>
            <script type="application/json" data-sveltekit-fetched data-url="/api/article">{"status":200,"headers":{},"body":"{\"summary\":\"Additional fetched structured summary for the SvelteKit benchmark page.\"}"}</script>
        </body></html>"#;

    // 3. Remix (`window.__remixContext`).
    let remix_html = r#"<!doctype html><html><body>
            <script>window.__remixContext = {"url":"/articles/bench","state":{"loaderData":{"root":{"site":"Example"},"routes/articles.$slug":{"title":"Remix Benchmark Article","articleBody":"Remix embeds full loaderData inside window.__remixContext so Tier 1.5 zero-DOM extraction recovers the article body in microseconds without launching Chrome or evaluating untrusted JavaScript bundles on the client."}}}};</script>
        </body></html>"#;

    // 4. VitePress (`window.__VP_PAGE_DATA__`).
    let vitepress_html = r#"<!doctype html><html><body>
            <script>window.__VP_PAGE_DATA__ = JSON.parse("{\"title\":\"VitePress Benchmark Docs\",\"description\":\"Fast static site generator documentation payload with structured frontmatter and headings.\",\"headers\":[{\"level\":2,\"title\":\"Performance\"}],\"content\":\"VitePress embeds structured markdown metadata, headings, and page content inside hydration payloads that Tier 1.5 extracts directly on HTTP without launching a browser.\"}");</script>
        </body></html>"#;

    // 5. JSON-LD (`ScholarlyArticle` in `@graph`).
    let jsonld_html = r#"<!doctype html><html><head><script type="application/ld+json">{
            "@context":"https://schema.org",
            "@graph":[
                {"@type":"ScholarlyArticle","headline":"JSON-LD Zero-DOM Benchmark Paper","author":[{"@type":"Person","name":"Ada Lovelace"},{"@type":"Person","name":"Alan Turing"}],"datePublished":"2026-12-15","identifier":{"@type":"PropertyValue","propertyID":"DOI","value":"10.1145/9999999.1234567"},"citation":["https://arxiv.org/abs/2612.00001"],"articleBody":"Schema.org JSON-LD ScholarlyArticle blocks embed complete article prose alongside structured authorship, publication dates, and DOI citation metadata for fast zero-DOM extraction without building an HTML DOM tree or launching Chrome."}
            ]
        }</script></head><body><div id="root"></div></body></html>"#;

    let bench = |name: &str, iters: u32, bytes: usize, mut f: Box<dyn FnMut()>| -> f64 {
        for _ in 0..10 {
            f();
        }
        let start = Instant::now();
        for _ in 0..iters {
            f();
        }
        let elapsed = start.elapsed();
        let us_per_op = elapsed.as_secs_f64() * 1e6 / f64::from(iters);
        let mb_s = (bytes as f64 / (1024.0 * 1024.0)) / (us_per_op / 1e6);
        println!("{name:<52} | {us_per_op:>8.2} µs/op | {mb_s:>8.1} MiB/s ({bytes} B)");
        us_per_op
    };

    let miss_us = bench(
        "MISS  extract_ssr_hydration (400KB non-SPA HTML)",
        2_000,
        clean_400k.len(),
        Box::new(|| {
            let res = extract_ssr_hydration(&clean_400k, "https://example.test/static");
            assert!(res.is_none());
            black_box(res);
        }),
    );
    let svelte_us = bench(
        "HIT   extract_ssr_hydration (SvelteKit)",
        5_000,
        svelte_html.len(),
        Box::new(|| {
            let res = extract_ssr_hydration(svelte_html, "https://example.test/svelte");
            assert_eq!(
                res.as_ref().map(|r| r.kind),
                Some(SsrPayloadKind::SvelteKitData)
            );
            black_box(res);
        }),
    );
    let remix_us = bench(
        "HIT   extract_ssr_hydration (Remix)",
        5_000,
        remix_html.len(),
        Box::new(|| {
            let res = extract_ssr_hydration(remix_html, "https://example.test/remix");
            assert_eq!(
                res.as_ref().map(|r| r.kind),
                Some(SsrPayloadKind::RemixContext)
            );
            black_box(res);
        }),
    );
    let vp_us = bench(
        "HIT   extract_ssr_hydration (VitePress)",
        5_000,
        vitepress_html.len(),
        Box::new(|| {
            let res = extract_ssr_hydration(vitepress_html, "https://example.test/vp");
            assert_eq!(
                res.as_ref().map(|r| r.kind),
                Some(SsrPayloadKind::VitePressData)
            );
            black_box(res);
        }),
    );
    let jsonld_us = bench(
        "HIT   extract_ssr_hydration (JSON-LD Scholarly)",
        5_000,
        jsonld_html.len(),
        Box::new(|| {
            let res = extract_ssr_hydration(jsonld_html, "https://example.test/paper");
            assert_eq!(res.as_ref().map(|r| r.kind), Some(SsrPayloadKind::JsonLd));
            black_box(res);
        }),
    );
    let jsonld_meta_us = bench(
        "HIT   extract_json_ld_article (ScholarlyArticle)",
        5_000,
        jsonld_html.len(),
        Box::new(|| {
            let res = extract_json_ld_article(jsonld_html, "https://example.test/paper");
            assert!(res.is_some());
            black_box(res);
        }),
    );

    assert!(
        miss_us < 350.0,
        "400KB non-SPA miss path regressed: {miss_us:.2} µs >= 350 µs"
    );
    assert!(svelte_us < 2000.0);
    assert!(remix_us < 2000.0);
    assert!(vp_us < 2000.0);
    assert!(jsonld_us < 2000.0);
    assert!(jsonld_meta_us < 2000.0);
}
