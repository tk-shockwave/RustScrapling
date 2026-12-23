"""Deterministic unit tests for Loop 4 (L4-01) research arena and extraction benchmark harnesses."""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

BENCH_DIR = Path(__file__).resolve().parent
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))

import bench_axtree_tokens as axt  # noqa: E402
import eval_wcxb_fidelity as wcxb  # noqa: E402
import research_arena as ra  # noqa: E402


class Loop4TargetsConfigTests(unittest.TestCase):
    def test_targets_toml_contains_all_required_categories_and_queries(self) -> None:
        targets, meta = ra.load_targets(ra.DEFAULT_TARGETS_PATH)
        self.assertEqual(meta["min_meaningful_chars"], 500)
        self.assertEqual(len(targets), 20)

        categories = {t.category for t in targets}
        expected_categories = {
            "academic_primary",
            "spa_hydration",
            "waf_protected",
            "jp_tech_news",
            "social_live",
        }
        self.assertEqual(categories, expected_categories)
        for t in targets:
            self.assertTrue(t.url.startswith("https://"), f"expected https URL: {t.url}")

        queries = ra.load_research_queries(ra.DEFAULT_TARGETS_PATH)
        self.assertEqual(len(queries), 3)
        langs = {q.language for q in queries}
        self.assertIn("ja", langs)
        self.assertIn("en", langs)
        for q in queries:
            self.assertTrue(q.query.strip())
            self.assertGreaterEqual(len(q.seed_urls), 3)


class EffectiveYieldTests(unittest.TestCase):
    def test_failure_taxonomy_classification(self) -> None:
        # Soft 404 on short HTTP 200 page
        soft_404_body = "404 Not Found - Page Not Found. Sorry, we couldn't find that page. " * 10
        res_soft = ra.evaluate_effective_yield(http_status=200, text=soft_404_body)
        self.assertFalse(res_soft["effective_yield"])
        self.assertTrue(res_soft["is_soft_404"])
        self.assertEqual(res_soft["failure_category"], "soft_404")

        # Long real article mentioning 404 is NOT flagged as soft_404
        long_article = (
            "Detailed HTTP status guide covering 404 Not Found semantics and caching behavior. " * 30
        )
        res_long = ra.evaluate_effective_yield(http_status=200, text=long_article)
        self.assertTrue(res_long["effective_yield"])
        self.assertFalse(res_long["is_soft_404"])
        self.assertIsNone(res_long["failure_category"])

    def test_effective_yield_gates(self) -> None:
        good_body = "Rust async runtime primary specification. " * 20  # > 500 chars
        res_ok = ra.evaluate_effective_yield(http_status=200, text=good_body)
        self.assertTrue(res_ok["effective_yield"])
        self.assertFalse(res_ok["is_bot_wall"])
        self.assertIsNone(res_ok["failure_reason"])

        # Non-200 rejected even with long body
        res_403 = ra.evaluate_effective_yield(http_status=403, text=good_body)
        self.assertFalse(res_403["effective_yield"])
        self.assertEqual(res_403["failure_reason"], "http_403")

        # 200 OK with bot-wall interstitial rejected
        wall_body = "Just a moment... Verify you are human. " * 30
        res_wall = ra.evaluate_effective_yield(http_status=200, text=wall_body)
        self.assertFalse(res_wall["effective_yield"])
        self.assertTrue(res_wall["is_bot_wall"])
        self.assertTrue((res_wall["failure_reason"] or "").startswith("bot_wall:"))

        # 200 OK with < 500 chars rejected
        res_short = ra.evaluate_effective_yield(http_status=200, text="Short text only.")
        self.assertFalse(res_short["effective_yield"])
        self.assertTrue((res_short["failure_reason"] or "").startswith("short_content:"))

        # Pass marker overrides blocked marker when target passed challenge
        target = ra.ArenaTarget(
            id="waf-test",
            category="waf_protected",
            label="CF",
            url="https://example.test",
            blocked_markers=("Just a moment",),
            pass_markers=("You bypassed the Cloudflare challenge",),
        )
        passed_body = "You bypassed the Cloudflare challenge. " * 20
        res_pass = ra.evaluate_effective_yield(http_status=200, text=passed_body, target=target)
        self.assertTrue(res_pass["effective_yield"])
        self.assertFalse(res_pass["is_bot_wall"])

        # Short challenge-bypass confirmation page respects target.min_text_chars
        short_cf_target = ra.ArenaTarget(
            id="waf-01",
            category="waf_protected",
            label="CF",
            url="https://www.scrapingcourse.com/cloudflare-challenge",
            min_text_chars=50,
            blocked_markers=("Just a moment",),
            pass_markers=("You bypassed the Cloudflare challenge",),
        )
        res_short_cf = ra.evaluate_effective_yield(
            http_status=200,
            text="Cloudflare Challenge\nYou bypassed the Cloudflare challenge! :D",
            target=short_cf_target,
        )
        self.assertTrue(res_short_cf["effective_yield"])
        self.assertIsNone(res_short_cf["failure_category"])

        # RustScrapling WAF error message is detected as bot_wall
        is_wall_err, marker_err = ra.detect_bot_wall("Source refused the request (WAF: cloudflare)")
        self.assertTrue(is_wall_err)
        self.assertEqual(marker_err, "(waf:")


class ResearchArenaTests(unittest.TestCase):
    def test_cli14_research_command_builders(self) -> None:
        spec = ra.ResearchQuerySpec(
            id="rq-test",
            language="en",
            style="grove-insight",
            label="Test",
            query="RFC 9114 HTTP/3",
            categories="general,it",
            max_urls=6,
            timeout_s=20,
        )
        cmd_res = ra.build_research_command(
            spec,
            binary="/bin/rscr",
            timeout_s=20,
            rustxng_url="http://127.0.0.1:19104",
            rustxng_available=True,
        )
        self.assertEqual(cmd_res[:3], ["/bin/rscr", "research", "RFC 9114 HTTP/3"])
        self.assertIn("--provider-url", cmd_res)
        self.assertIn("--categories", cmd_res)

        cmd_seed_auto = ra.build_seed_auto_command(
            binary="/bin/rscr",
            url="https://example.com",
            timeout_s=20,
        )
        self.assertEqual(
            cmd_seed_auto,
            ["/bin/rscr", "auto", "https://example.com", "--direct", "--no-input", "--timeout", "20"],
        )
        cmd_seed_http = ra.build_seed_auto_command(
            binary="/bin/rscr",
            url="https://example.com",
            timeout_s=20,
            tier="http",
        )
        self.assertEqual(
            cmd_seed_http,
            [
                "/bin/rscr",
                "auto",
                "https://example.com",
                "--tier",
                "http",
                "--direct",
                "--no-input",
                "--timeout",
                "20",
            ],
        )
    def test_primary_domain_and_density_scoring(self) -> None:
        self.assertEqual(ra.normalize_domain("https://www.arxiv.org/abs/1706.03762"), "arxiv.org")
        self.assertTrue(ra.is_primary_source_domain("arxiv.org"))
        self.assertTrue(ra.is_primary_source_domain("datatracker.ietf.org"))
        self.assertTrue(ra.is_primary_source_domain("docs.custom.dev"))
        self.assertFalse(ra.is_primary_source_domain("random-aggregator-blog.com"))

        dense_md = (
            "# HTTP/3 Specification\n\n"
            "RFC 9114 defines HTTP/3 over QUIC (RFC 9000) with 35% lower overhead at 12ms RTT.\n"
            "See [IETF](https://datatracker.ietf.org/doc/html/rfc9114) and arXiv:2303.08774.\n"
        )
        dup_md = "Repeated boilerplate line for testing.\n" * 20
        self.assertGreater(ra.count_citations(dense_md), 2)
        self.assertGreater(
            ra.compute_info_density_per_1k_tokens(dense_md, dense_md),
            ra.compute_info_density_per_1k_tokens(dup_md, dup_md),
        )

    def test_parse_jsonl_and_score_task(self) -> None:
        spec = ra.ResearchQuerySpec(
            id="rq-test",
            language="en",
            style="grove-insight",
            label="Test Query",
            query="RFC 9114 HTTP/3",
            min_primary_sources=2,
            expected_primary_domains=("datatracker.ietf.org", "github.com"),
        )
        body_a = "# RFC 9114\n\nHTTP/3 QUIC transport spec with [RFC 9000](https://datatracker.ietf.org/doc/html/rfc9000) achieving 15ms RTT. " * 8
        body_b = "# quiche\n\nCloudflare QUIC implementation referencing RFC 9114 and [IETF](https://datatracker.ietf.org/doc/html/rfc9114) at 98.5% pass. " * 8
        jsonl = "\n".join(
            [
                json.dumps({"source_url": "https://datatracker.ietf.org/doc/html/rfc9114", "status": 200, "text": body_a[:300]}),
                json.dumps({"source_url": "https://datatracker.ietf.org/doc/html/rfc9114", "status": 200, "text": body_a[300:]}),
                json.dumps({"url": "https://github.com/cloudflare/quiche", "status": 200, "markdown": body_b}),
                json.dumps({"url": "https://blocked.example/post", "status": 200, "text": "Just a moment... Verify you are human"}),
            ]
        )
        records = ra.parse_research_jsonl(
            jsonl,
            expected_primary_domains=spec.expected_primary_domains,
            min_meaningful_chars=500,
        )
        self.assertEqual(len(records), 3)
        res = ra.score_research_task(spec, records, execution_route="test", e2e_latency_s=3.5)
        self.assertEqual(res.effective_primary_sources, 2)
        self.assertEqual(res.unique_primary_domains, 2)
        self.assertAlmostEqual(res.effective_primary_yield_rate, 2 / 3, places=3)
        self.assertTrue(res.meets_primary_target)
        self.assertGreater(res.citation_density_per_1k_chars, 0.0)
        self.assertGreater(res.info_density_per_1k_tokens, 0.0)

    def test_cli_offline_mock_produces_json_and_markdown(self) -> None:
        script = BENCH_DIR / "research_arena.py"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out_json = tmp_path / "research.json"
            out_md = tmp_path / "research.md"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--offline-mock",
                    "--json-out",
                    str(out_json),
                    "--md-out",
                    str(out_md),
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            data = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertEqual(data["aggregate"]["queries_count"], 3)
            self.assertEqual(data["aggregate"]["queries_meeting_primary_target"], 3)
            self.assertGreater(data["aggregate"]["mean_effective_primary_yield_rate"], 0.7)
            self.assertEqual(set(data["failure_taxonomy"].keys()), set(ra.FAILURE_TAXONOMY))
            self.assertEqual(data["failure_taxonomy"]["bot_wall"], 1)
            self.assertIn("Exa / Firecrawl Parity Scorecard", proc.stdout)
            md_text = out_md.read_text(encoding="utf-8")
            self.assertIn("## Failure Taxonomy", md_text)
            self.assertIn("rq-01", md_text)
            self.assertIn("rq-03", md_text)

            # Test --category and --concurrency on research_arena.py
            cat_json = tmp_path / "research_ja.json"
            subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--offline-mock",
                    "--category",
                    "ja",
                    "--concurrency",
                    "2",
                    "--json-out",
                    str(cat_json),
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            cat_data = json.loads(cat_json.read_text(encoding="utf-8"))
            self.assertEqual(cat_data["aggregate"]["queries_count"], 1)
            self.assertEqual(cat_data["tasks"][0]["query_id"], "rq-01")
            self.assertEqual(cat_data["concurrency"], 2)


class WcxbFidelityHarnessTests(unittest.TestCase):
    def test_all_seven_wcxb_types_and_structural_fidelity(self) -> None:
        fixtures = wcxb.build_wcxb_fixtures()
        self.assertEqual(len(fixtures), 7)
        self.assertEqual({f.page_type for f in fixtures}, set(wcxb.WCXB_PAGE_TYPES))

        scores = [wcxb.evaluate_fixture(fx, binary=None) for fx in fixtures]
        report = wcxb.summarize_scores(scores, mode="offline-mock")
        self.assertEqual(report["schema"], wcxb.SCHEMA_VERSION)
        self.assertEqual(len(report["page_types_covered"]), 7)
        self.assertEqual(report["summary"]["total_noise_leaks"], 0)
        self.assertGreaterEqual(report["summary"]["mean_recall"], 0.85)
        self.assertGreater(report["summary"]["mean_query_token_reduction_ratio"], 0.10)
        self.assertGreaterEqual(report["summary"]["mean_query_recall"], 0.95)

        struct = report["structural_fidelity"]
        self.assertGreaterEqual(struct["table_colspan_rowspan"], 0.90)
        self.assertGreaterEqual(struct["code_pre_indentation"], 0.90)
        self.assertGreaterEqual(struct["math_latex_mathml"], 0.90)

    def test_cli_offline_mock_json_and_markdown(self) -> None:
        script = BENCH_DIR / "eval_wcxb_fidelity.py"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out_json = tmp_path / "wcxb.json"
            out_md = tmp_path / "wcxb.md"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--offline-mock",
                    "--json-out",
                    str(out_json),
                    "--md-out",
                    str(out_md),
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            data = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertEqual(data["cases_count"], 7)
            self.assertEqual(set(data["page_types_covered"]), set(wcxb.WCXB_PAGE_TYPES))
            md = out_md.read_text(encoding="utf-8")
            self.assertIn("WCXB 7-Type", proc.stdout)
            self.assertIn("## Structural Fidelity (Table / Code / Math)", md)


class AxTreeTokensBenchTests(unittest.TestCase):
    def test_token_efficiency_hierarchy_and_diff_savings(self) -> None:
        cases = axt.build_axtree_cases()
        self.assertGreaterEqual(len(cases), 5)
        results = [axt.evaluate_case(c) for c in cases]
        for r in results:
            self.assertGreater(r.raw_html_tokens, r.markdown_tokens)
            self.assertGreater(r.full_axtree_tokens, r.scoped_axtree_tokens)
            self.assertGreater(r.scoped_axtree_tokens, r.scoped_diff_axtree_tokens)
            self.assertGreater(r.scoped_diff_vs_full_axtree_savings_pct, 80.0)

        report = axt.summarize_results(results)
        self.assertEqual(report["schema"], axt.SCHEMA_VERSION)
        self.assertGreater(report["aggregate_savings_pct"]["scoped_diff_axtree_vs_full_axtree"], 85.0)

    def test_cli_outputs_json_and_markdown(self) -> None:
        script = BENCH_DIR / "bench_axtree_tokens.py"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            out_json = tmp_path / "axtree.json"
            out_md = tmp_path / "axtree.md"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--json-out",
                    str(out_json),
                    "--md-out",
                    str(out_md),
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            data = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertEqual(data["cases_count"], 5)
            self.assertIn("AXTree Token-Efficiency Benchmark", proc.stdout)
            md = out_md.read_text(encoding="utf-8")
            self.assertIn("## Per-Scenario Token Breakdown", md)


if __name__ == "__main__":
    unittest.main()
