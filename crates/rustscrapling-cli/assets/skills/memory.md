---
name: memory
version: {{VERSION}}
description: What RustScrapling keeps between runs — adaptive selector fingerprints, per-domain tier learning, daemon sessions, and WARC archives for offline re-extraction.
---

# RustScrapling v{{VERSION}} — Memory & Recall Playbook

RustScrapling has no built-in knowledge base or page-change ledger. Keep your own notes outside the CLI, and use the state below to avoid redundant fetches.

## Adaptive Relocation
- **Save fingerprints**: `rscr select <HTML> --css <SEL> --id <ID> --auto-save` stores the matched elements under `--id` (default storage `rustscrapling_storage.db`; pass `--url <URL>` to scope it by domain).
- **Relocate after layout changes**: `rscr select relocate <HTML> --id <ID> --report --min-confidence 0.5 --audit-log audit.jsonl`, or add `--adaptive` to a plain `rscr select` call to fall back to the saved element when the selector stops matching.

## Per-Domain Tier Learning
- The fetcher records which tier (HTTP, browser, stealth) worked per domain, never URLs or bodies.
- Inspect or move it with `rscr daemon learning stats`, `rscr daemon learning export --out learning.json`, and `rscr daemon learning import learning.json`.

## Sessions & Archives
- **Reuse a logged-in or warmed-up session**: `rscr daemon start`, then `rscr daemon session open --session-id <ID>`; persist cookies and storage with `rscr daemon session save-state <ID> <file>` and restore them later with `rscr daemon session load-state <ID> <file>`.
- **Re-read pages without fetching again**: record with `rscr research "<query>" --warc <out.warc.gz>` or `rscr crawl <spec.toml> --warc <out.warc.gz>`, then re-extract offline with `rscr crawl replay <out.warc.gz> --query "<terms>" --format md`.
