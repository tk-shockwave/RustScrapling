---
name: research
version: {{VERSION}}
description: Autonomous multi-step research loop, query refinement, stages_ms & doctor --bench diagnostics, and citation/provenance preservation.
---

# RustScrapling v{{VERSION}} — Research Playbook

## Multi-Step Research Loop
1. **Frame 2-3 focused queries**: start with `rscr research "<query>" --max-urls 6 --max-chars-per-url 1200 --md` (auto-uses `$RUSTXNG_ENDPOINT` or `--provider-url <URL>`).
2. **Refine & expand**:
   - Add `--expand` (`--max-urls 8`) when initial hits need secondary link discovery.
   - Use `--preset jp-news` for Japanese news (`ja-JP`, `general,news`, primary-source preference, 25s timeout).
   - Use `--follow-primary` to follow one hop from secondary articles to cited primary sources (PDFs, official docs, papers, releases); `--expand` already searches definition, timeline, comparison, primary-source and counter-evidence angles in parallel.
3. **Batch drill-down**: feed un-fetched candidate URLs from `research` into one batch command:
   - `printf '%s\n' U1 U2 U3 | rscr auto --stdin --query "<2-4 terms>" --md --max-chars 1500`
   - Or synthesize known pages into one deduplicated, cited brief: `rscr research "<query>" --url U1 --url U2 --max-chars 4000 --md`
4. **Site mapping**: discover documentation or site structure without writing a TOML spec via `rscr crawl map <URL> --query "<terms>"` (`llms.txt`, sitemaps, feeds, top links; `--json` for metadata).

## Latency & Bottleneck Diagnostics (`stages_ms` & `doctor --bench`)
- Every `research` summary reports per-stage timings (`stages_ms`: search, fetch, extract, rank) so you can tell whether slowness comes from the search provider, slow target hosts, or browser escalation.
- Run `rscr doctor --bench` (or `rscr doctor --bench --format json`) before or after slow runs to benchmark local search endpoints, HTTP/browser readiness, and stage latency telemetry.
- When a single host stalls, cap concurrency/budget (`--max-urls`, `--max-chars-per-url`, `--timeout`) instead of retrying the same failing URL in a loop.

## Citation & Provenance Preservation
- Preserve exact source URLs and footnote citations emitted by `rscr research` — never strip or rewrite URLs.
- Archive primary evidence with `--warc <out.warc.gz>` on `rscr research` or `rscr crawl <spec.toml> -o pages.jsonl --warc <out.warc.gz>`.
- Re-extract or audit archived pages offline with `rscr crawl replay <file.warc.gz> --format md|jsonl` (preserves original charset decoding such as Shift_JIS).
- Prefer primary/official sources over aggregators when claims conflict, and note publication dates explicitly.
