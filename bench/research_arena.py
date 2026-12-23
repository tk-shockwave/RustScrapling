#!/usr/bin/env python3
"""Loop 4 (L4-01): End-to-End Research Arena & Exa/Firecrawl Comparison Scorecard.

Runs realistic end-to-end research tasks (Japanese + English, modeled after
`imozuru` / `grove-insight` deep research workflows) defined in
`bench/loop4_targets.toml`:
  - Uses local RustXNG (`http://127.0.0.1:19104`) when reachable via
    `rscr research --provider-url ... --format jsonl --follow-primary`
  - Falls back to built-in `rscr research` or `rscr auto` over seed URLs

Metrics measured:
  - Effective Primary Source Yield (200 OK AND non-bot-wall AND >= 500 chars AND primary domain)
  - Unique Primary Domains
  - Citation / Link Density (citations per 1,000 chars)
  - Information Density per 1K Tokens
  - End-to-End Wall-Clock Latency (seconds)

Supports `--offline-mock` for deterministic CI testing and `--live` for real runs,
emitting both JSON and a crisp Markdown scorecard.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import math
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
DEFAULT_TARGETS_PATH = HERE / "loop4_targets.toml"
SCHEMA_VERSION = "rustscrapling-research-arena/2"
DEFAULT_RUSTXNG_URL = "http://127.0.0.1:19104"
DEFAULT_MIN_MEANINGFUL_CHARS = 500

FAILURE_TAXONOMY: tuple[str, ...] = (
    "bot_wall",
    "soft_404",
    "thin_content",
    "timeout",
    "http_error",
    "unavailable",
)

DEFAULT_BOT_WALL_MARKERS: tuple[str, ...] = (
    "just a moment",
    "verify you are human",
    "checking your browser",
    "enable javascript and cookies to continue",
    "attention required",
    "access denied",
    "vercel security checkpoint",
    "request blocked",
    "whoa there, pardner",
    "you've been blocked by network security",
    "please turn javascript on and reload the page",
    "cf-browser-verification",
    "hcaptcha",
    "recaptcha",
    "waf challenge",
    "(waf:",
)

DEFAULT_SOFT_404_MARKERS: tuple[str, ...] = (
    "page not found",
    "404 not found",
    "404 error",
    "we couldn't find that page",
    "this page could not be found",
    "the requested url was not found",
    "sorry, we couldn't find",
    "お探しのページは見つかりませんでした",
    "ページが見つかりません",
)

_WS_RE = re.compile(r"\s+")
_HTML_TAG_RE = re.compile(r"<[^>]+>")


@dataclass(frozen=True)
class ArenaTarget:
    id: str
    category: str
    label: str
    url: str
    expected_text: str = ""
    min_text_chars: int = DEFAULT_MIN_MEANINGFUL_CHARS
    primary_source: bool = True
    needs_js: bool = False
    timeout_s: int = 30
    blocked_markers: tuple[str, ...] = ()
    pass_markers: tuple[str, ...] = ()


def load_targets(
    path: Path = DEFAULT_TARGETS_PATH,
    *,
    categories: list[str] | None = None,
    ids: list[str] | None = None,
    limit: int | None = None,
) -> tuple[list[ArenaTarget], dict[str, Any]]:
    with path.open("rb") as fh:
        raw = tomllib.load(fh)
    meta = {
        "schema_version": raw.get("schema_version", 1),
        "suite": raw.get("suite", "loop4-research-arena"),
        "min_meaningful_chars": int(raw.get("min_meaningful_chars", DEFAULT_MIN_MEANINGFUL_CHARS)),
    }
    targets: list[ArenaTarget] = []
    for item in raw.get("targets", []):
        targets.append(
            ArenaTarget(
                id=str(item["id"]),
                category=str(item["category"]),
                label=str(item["label"]),
                url=str(item["url"]),
                expected_text=str(item.get("expected_text", "")),
                min_text_chars=int(item.get("min_text_chars", meta["min_meaningful_chars"])),
                primary_source=bool(item.get("primary_source", True)),
                needs_js=bool(item.get("needs_js", False)),
                timeout_s=int(item.get("timeout_s", 30)),
                blocked_markers=tuple(item.get("blocked_markers", ())),
                pass_markers=tuple(item.get("pass_markers", ())),
            )
        )
    if categories:
        cat_set = {c.strip() for c in categories if c.strip()}
        targets = [t for t in targets if t.category in cat_set]
    if ids:
        id_set = {i.strip() for i in ids if i.strip()}
        targets = [t for t in targets if t.id in id_set]
    if limit is not None and limit > 0:
        targets = targets[:limit]
    return targets, meta


def meaningful_char_count(text: str, markdown: str = "") -> int:
    basis = markdown.strip() if markdown and markdown.strip() else text.strip()
    if not basis:
        return 0
    cleaned = _HTML_TAG_RE.sub(" ", basis)
    normalized = _WS_RE.sub(" ", cleaned).strip()
    return len(normalized)


def detect_bot_wall(
    text: str,
    *,
    blocked_markers: tuple[str, ...] = (),
    pass_markers: tuple[str, ...] = (),
) -> tuple[bool, str | None]:
    lowered = text.lower()
    if pass_markers and any(m.lower() in lowered for m in pass_markers):
        return False, None
    combined = list(blocked_markers) + list(DEFAULT_BOT_WALL_MARKERS)
    for marker in combined:
        if marker and marker.lower() in lowered:
            return True, marker
    return False, None


def detect_soft_404(
    text: str,
    *,
    pass_markers: tuple[str, ...] = (),
    meaningful_chars: int = 0,
    threshold: int = DEFAULT_MIN_MEANINGFUL_CHARS,
) -> tuple[bool, str | None]:
    lowered = text.lower()
    if pass_markers and any(m.lower() in lowered for m in pass_markers):
        return False, None
    # Long real articles may mention "404" or "page not found" in passing.
    if meaningful_chars >= max(threshold * 3, 1500):
        return False, None
    for marker in DEFAULT_SOFT_404_MARKERS:
        if marker in lowered:
            return True, marker
    return False, None


def classify_failure_category(
    *,
    effective_yield: bool,
    available: bool = True,
    is_bot_wall: bool = False,
    is_soft_404: bool = False,
    failure_reason: str | None = None,
) -> str | None:
    """Classify a failed trial into the 6-bucket failure taxonomy."""
    if effective_yield:
        return None
    reason = (failure_reason or "").lower()
    if not available or reason == "backend_unavailable":
        return "unavailable"
    if reason == "timeout" or "timeout" in reason:
        return "timeout"
    if is_bot_wall or reason.startswith("bot_wall:"):
        return "bot_wall"
    if is_soft_404 or reason.startswith("soft_404:"):
        return "soft_404"
    if reason.startswith(("short_content:", "thin_content:")):
        return "thin_content"
    return "http_error"


def evaluate_effective_yield(
    *,
    http_status: int | None,
    text: str,
    markdown: str = "",
    target: ArenaTarget | None = None,
    min_meaningful_chars: int = DEFAULT_MIN_MEANINGFUL_CHARS,
) -> dict[str, Any]:
    """Evaluate Effective Primary Source Yield: 200 OK AND non-bot-wall AND non-soft-404 AND >= min chars."""
    combined_text = "\n".join(part for part in (text, markdown) if part)
    blocked_markers = target.blocked_markers if target else ()
    pass_markers = target.pass_markers if target else ()
    is_wall, wall_marker = detect_bot_wall(
        combined_text,
        blocked_markers=blocked_markers,
        pass_markers=pass_markers,
    )
    chars = meaningful_char_count(text, markdown)
    if target is not None and min_meaningful_chars == DEFAULT_MIN_MEANINGFUL_CHARS:
        threshold = max(1, int(target.min_text_chars))
    else:
        threshold = max(1, int(min_meaningful_chars))
    is_soft_404, soft_404_marker = detect_soft_404(
        combined_text,
        pass_markers=pass_markers,
        meaningful_chars=chars,
        threshold=threshold,
    )

    if http_status != 200:
        reason = f"http_{http_status}" if http_status is not None else "no_http_status"
        ok = False
    elif is_wall:
        reason = f"bot_wall:{wall_marker}"
        ok = False
    elif is_soft_404:
        reason = f"soft_404:{soft_404_marker}"
        ok = False
    elif chars < threshold:
        reason = f"short_content:{chars}<{threshold}"
        ok = False
    else:
        reason = None
        ok = True

    failure_category = classify_failure_category(
        effective_yield=ok,
        available=True,
        is_bot_wall=is_wall,
        is_soft_404=is_soft_404,
        failure_reason=reason,
    )

    return {
        "effective_yield": ok,
        "is_bot_wall": is_wall,
        "bot_wall_marker": wall_marker,
        "is_soft_404": is_soft_404,
        "soft_404_marker": soft_404_marker,
        "meaningful_chars": chars,
        "failure_reason": reason,
        "failure_category": failure_category,
    }


def discover_binary(explicit_bin: str | None = None) -> str:
    if explicit_bin:
        return explicit_bin
    env_bin = os.environ.get("RUSTSCRAPLING_BIN")
    if env_bin and Path(env_bin).is_file():
        return env_bin
    release_candidates: list[Path] = []
    cargo_target_dir = os.environ.get("CARGO_TARGET_DIR")
    if cargo_target_dir:
        release_candidates.extend(
            (
                Path(cargo_target_dir) / "release" / "rustscrapling",
                Path(cargo_target_dir) / "release" / "rscr",
            )
        )
    release_candidates.extend(
        (
            Path.home() / ".cache" / "rs-target" / "rustscrapling" / "release" / "rustscrapling",
            REPO / "target" / "release" / "rustscrapling",
            REPO / "target" / "release" / "rscr",
        )
    )
    for cand in release_candidates:
        if cand.is_file():
            return str(cand)
    for name in ("rscr", "rustscrapling"):
        found = shutil.which(name)
        if found:
            return found
    return "rscr"


PRIMARY_DOMAIN_SUFFIXES: tuple[str, ...] = (
    ".edu",
    ".gov",
    ".ac.jp",
    ".go.jp",
    "arxiv.org",
    "doi.org",
    "crossref.org",
    "pubmed.ncbi.nlm.nih.gov",
    "europepmc.org",
    "ietf.org",
    "rfc-editor.org",
    "w3.org",
    "github.com",
    "docs.rs",
    "doc.rust-lang.org",
    "doc.rust-jp.rs",
    "tokio.rs",
    "nextjs.org",
    "nuxt.com",
    "react.dev",
    "developer.mozilla.org",
    "vercel.com",
    "akamai.com",
    "docs.firecrawl.dev",
    "docs.exa.ai",
)

# Loop 4 north-star reference targets for Exa / Firecrawl parity comparison
REFERENCE_BENCHMARKS: dict[str, dict[str, Any]] = {
    "exa_reference_target": {
        "label": "Exa Deep Research (Target Band)",
        "effective_primary_yield_rate": 0.75,
        "unique_primary_domains": 4.0,
        "citation_density_per_1k_chars": 3.0,
        "info_density_per_1k_tokens": 180.0,
        "e2e_latency_s": 8.0,
    },
    "firecrawl_reference_target": {
        "label": "Firecrawl Research (Target Band)",
        "effective_primary_yield_rate": 0.70,
        "unique_primary_domains": 3.5,
        "citation_density_per_1k_chars": 2.5,
        "info_density_per_1k_tokens": 165.0,
        "e2e_latency_s": 10.0,
    },
}

_URL_RE = re.compile(r"https?://[^\s\)\]>\"']+")
_MD_LINK_RE = re.compile(r"\[[^\]]+\]\((https?://[^\)]+)\)")
_CITATION_REF_RE = re.compile(
    r"\b(?:RFC\s?\d{3,5}|arXiv:\d{4}\.\d{4,5}|10\.\d{4,9}/[-._;()/:A-Za-z0-9]+|PMID:\s?\d+)\b",
    re.I,
)
_WORD_RE = re.compile(r"[A-Za-z0-9_]{3,}|[\u3040-\u30ff\u4e00-\u9fff]{2,}")
_HEADING_RE = re.compile(r"(?m)^#{1,6}\s+\S")
_NUMERIC_FACT_RE = re.compile(r"\b\d+(?:\.\d+)?(?:%|ms|s|MiB|GB|KB|x|Hz|ns)\b")


@dataclass(frozen=True)
class ResearchQuerySpec:
    id: str
    language: str
    style: str
    label: str
    query: str
    categories: str = "general,it"
    max_urls: int = 6
    timeout_s: int = 30
    min_primary_sources: int = 3
    expected_primary_domains: tuple[str, ...] = ()
    seed_urls: tuple[str, ...] = ()


@dataclass
class ResearchSourceRecord:
    url: str
    domain: str
    http_status: int | None
    is_primary_domain: bool
    is_bot_wall: bool
    meaningful_chars: int
    effective_yield: bool
    effective_primary_yield: bool
    est_tokens: int
    citation_count: int
    info_density_per_1k_tokens: float
    failure_reason: str | None = None
    failure_category: str | None = None


@dataclass
class ResearchTaskResult:
    query_id: str
    language: str
    style: str
    label: str
    query: str
    execution_route: str
    e2e_latency_s: float
    sources_fetched: int
    effective_sources: int
    effective_primary_sources: int
    effective_primary_yield_rate: float
    unique_primary_domains: int
    primary_domains: list[str]
    total_citations: int
    citation_density_per_1k_chars: float
    info_density_per_1k_tokens: float
    total_est_tokens: int
    meets_primary_target: bool
    sources: list[dict[str, Any]]
    failure_taxonomy: dict[str, int] = field(default_factory=lambda: {k: 0 for k in FAILURE_TAXONOMY})
    error: str | None = None
    trial: int = 1


_JA_CHAR_RE = re.compile(r"[\u3040-\u30ff\u4e00-\u9fff]")


def percentile(values: list[float], p: float) -> float:
    """Compute linear-interpolated percentile (0..=100) for a sequence of floats."""
    if not values:
        return 0.0
    ordered = sorted(float(v) for v in values)
    if len(ordered) == 1:
        return ordered[0]
    p_clamped = max(0.0, min(100.0, float(p)))
    pos = (p_clamped / 100.0) * (len(ordered) - 1)
    lo = math.floor(pos)
    hi = math.ceil(pos)
    if lo == hi:
        return ordered[lo]
    frac = pos - lo
    return ordered[lo] + (ordered[hi] - ordered[lo]) * frac


def resolve_custom_queries(
    raw_queries: list[str],
    catalog: list[ResearchQuerySpec],
) -> list[ResearchQuerySpec]:
    """Build ResearchQuerySpec entries from `--queries` arguments.

    If a comma-separated argument consists exclusively of known catalog IDs
    (e.g. `rq-01,rq-02`), those catalog specs are returned directly. Otherwise
    each non-empty entry is treated as an ad-hoc research topic query.
    """
    by_id = {q.id: q for q in catalog}
    resolved: list[ResearchQuerySpec] = []
    custom_idx = 0
    for raw in raw_queries:
        text = raw.strip()
        if not text:
            continue
        if "," in text:
            parts = [part.strip() for part in text.split(",") if part.strip()]
            if parts and all(part in by_id for part in parts):
                for part in parts:
                    resolved.append(by_id[part])
                continue
        if text in by_id:
            resolved.append(by_id[text])
            continue
        custom_idx += 1
        lang = "ja" if _JA_CHAR_RE.search(text) else "en"
        label = text if len(text) <= 48 else f"{text[:45]}..."
        resolved.append(
            ResearchQuerySpec(
                id=f"custom-{custom_idx:02d}",
                language=lang,
                style="imozuru",
                label=label,
                query=text,
            )
        )
    return resolved


def load_research_queries(
    path: Path = DEFAULT_TARGETS_PATH,
    *,
    categories: list[str] | None = None,
    ids: list[str] | None = None,
    limit: int | None = None,
) -> list[ResearchQuerySpec]:
    with path.open("rb") as fh:
        raw = tomllib.load(fh)
    queries: list[ResearchQuerySpec] = []
    for item in raw.get("research_queries", []):
        queries.append(
            ResearchQuerySpec(
                id=str(item["id"]),
                language=str(item.get("language", "en")),
                style=str(item.get("style", "imozuru")),
                label=str(item.get("label", item["id"])),
                query=str(item["query"]),
                categories=str(item.get("categories", "general,it")),
                max_urls=int(item.get("max_urls", 6)),
                timeout_s=int(item.get("timeout_s", 30)),
                min_primary_sources=int(item.get("min_primary_sources", 3)),
                expected_primary_domains=tuple(item.get("expected_primary_domains", ())),
                seed_urls=tuple(item.get("seed_urls", ())),
            )
        )
    if categories:
        cat_set = {c.strip().lower() for c in categories if c.strip()}
        filtered: list[ResearchQuerySpec] = []
        for q in queries:
            q_cats = {c.strip().lower() for c in q.categories.split(",") if c.strip()}
            q_tags = q_cats | {q.language.lower(), q.style.lower()}
            if q_tags & cat_set:
                filtered.append(q)
        queries = filtered
    if ids:
        id_set = {i.strip() for i in ids if i.strip()}
        queries = [q for q in queries if q.id in id_set]
    if limit is not None and limit > 0:
        queries = queries[:limit]
    return queries


def normalize_domain(url: str) -> str:
    try:
        host = (urllib.parse.urlparse(url).hostname or "").lower()
    except ValueError:
        return ""
    if host.startswith("www."):
        host = host[4:]
    return host


def is_primary_source_domain(
    domain: str,
    expected_domains: tuple[str, ...] = (),
) -> bool:
    if not domain:
        return False
    for exp in expected_domains:
        exp_norm = exp.lower().removeprefix("www.")
        if domain == exp_norm or domain.endswith(f".{exp_norm}"):
            return True
    if domain.startswith("docs.") or domain.startswith("doc."):
        return True
    for suffix in PRIMARY_DOMAIN_SUFFIXES:
        if suffix.startswith("."):
            if domain.endswith(suffix):
                return True
        elif domain == suffix or domain.endswith(f".{suffix}"):
            return True
    return False


def estimate_tokens(text: str) -> int:
    n = len(text)
    if n <= 0:
        return 0
    return math.ceil(n / 4)


def count_citations(text: str) -> int:
    md_links = set(_MD_LINK_RE.findall(text))
    raw_urls = set(_URL_RE.findall(text))
    refs = set(_CITATION_REF_RE.findall(text))
    return len(raw_urls | md_links) + len(refs)


def compute_info_density_per_1k_tokens(text: str, markdown: str = "") -> float:
    """Compute substantive information density per 1,000 estimated tokens.

    Rewards unique content lexemes, structural headings, and quantitative signals
    while penalizing duplicate boilerplate lines.
    """
    basis = markdown.strip() if markdown and markdown.strip() else text.strip()
    if not basis:
        return 0.0
    est_tokens = max(1, estimate_tokens(basis))
    lines = [ln.strip() for ln in basis.splitlines() if ln.strip()]
    unique_line_ratio = (len(set(lines)) / len(lines)) if lines else 1.0

    unique_terms = len({m.group(0).lower() for m in _WORD_RE.finditer(basis)})
    headings = len(_HEADING_RE.findall(basis))
    numeric_facts = len(_NUMERIC_FACT_RE.findall(basis))

    # Weighted unique information units normalized per 1K tokens
    info_units = (unique_terms + headings * 2.0 + numeric_facts * 1.5) * unique_line_ratio
    density = (info_units / est_tokens) * 1000.0
    return round(density, 2)


def evaluate_source_record(
    *,
    url: str,
    http_status: int | None,
    text: str,
    markdown: str,
    expected_primary_domains: tuple[str, ...] = (),
    min_meaningful_chars: int = DEFAULT_MIN_MEANINGFUL_CHARS,
) -> ResearchSourceRecord:
    domain = normalize_domain(url)
    is_primary = is_primary_source_domain(domain, expected_primary_domains)
    ev = evaluate_effective_yield(
        http_status=http_status,
        text=text,
        markdown=markdown,
        target=None,
        min_meaningful_chars=min_meaningful_chars,
    )
    basis = markdown.strip() if markdown and markdown.strip() else text.strip()
    est_tokens = estimate_tokens(basis)
    citations = count_citations(basis)
    density = compute_info_density_per_1k_tokens(text, markdown)
    eff_primary = bool(ev["effective_yield"] and is_primary)
    return ResearchSourceRecord(
        url=url,
        domain=domain,
        http_status=http_status,
        is_primary_domain=is_primary,
        is_bot_wall=ev["is_bot_wall"],
        meaningful_chars=ev["meaningful_chars"],
        effective_yield=ev["effective_yield"],
        effective_primary_yield=eff_primary,
        est_tokens=est_tokens,
        citation_count=citations,
        info_density_per_1k_tokens=density,
        failure_reason=ev["failure_reason"],
        failure_category=ev["failure_category"],
    )


def count_source_failure_taxonomy(records: list[ResearchSourceRecord]) -> dict[str, int]:
    counts: dict[str, int] = {k: 0 for k in FAILURE_TAXONOMY}
    for r in records:
        if r.effective_yield:
            continue
        cat = r.failure_category or classify_failure_category(
            effective_yield=r.effective_yield,
            available=True,
            is_bot_wall=r.is_bot_wall,
            failure_reason=r.failure_reason,
        )
        if cat in counts:
            counts[cat] += 1
        elif cat is not None:
            counts["http_error"] += 1
    return counts


def score_research_task(
    spec: ResearchQuerySpec,
    records: list[ResearchSourceRecord],
    *,
    execution_route: str,
    e2e_latency_s: float,
    error: str | None = None,
    trial: int = 1,
) -> ResearchTaskResult:
    fetched = len(records)
    eff = [r for r in records if r.effective_yield]
    eff_primary = [r for r in records if r.effective_primary_yield]
    primary_domains = sorted({r.domain for r in eff_primary if r.domain})

    total_chars = sum(r.meaningful_chars for r in eff)
    total_citations = sum(r.citation_count for r in eff)
    total_tokens = sum(r.est_tokens for r in eff)

    citation_density = (
        round((total_citations / total_chars) * 1000.0, 2) if total_chars > 0 else 0.0
    )
    if eff:
        # Token-weighted average information density across effective sources
        weighted_density = (
            sum(r.info_density_per_1k_tokens * max(1, r.est_tokens) for r in eff)
            / sum(max(1, r.est_tokens) for r in eff)
        )
        info_density = round(weighted_density, 2)
    else:
        info_density = 0.0

    yield_rate = round(len(eff_primary) / fetched, 4) if fetched > 0 else 0.0
    taxonomy = count_source_failure_taxonomy(records)

    return ResearchTaskResult(
        query_id=spec.id,
        language=spec.language,
        style=spec.style,
        label=spec.label,
        query=spec.query,
        execution_route=execution_route,
        e2e_latency_s=round(e2e_latency_s, 3),
        sources_fetched=fetched,
        effective_sources=len(eff),
        effective_primary_sources=len(eff_primary),
        effective_primary_yield_rate=yield_rate,
        unique_primary_domains=len(primary_domains),
        primary_domains=primary_domains,
        total_citations=total_citations,
        citation_density_per_1k_chars=citation_density,
        info_density_per_1k_tokens=info_density,
        total_est_tokens=total_tokens,
        meets_primary_target=len(eff_primary) >= spec.min_primary_sources,
        sources=[asdict(r) for r in records],
        failure_taxonomy=taxonomy,
        error=error,
        trial=trial,
    )


def probe_rustxng(url: str, timeout_s: float = 2.0) -> bool:
    try:
        req = urllib.request.Request(url, method="GET")
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            return 200 <= int(resp.status) < 500
    except (urllib.error.URLError, TimeoutError, OSError, ValueError):
        return False


def parse_research_jsonl(
    stdout: str,
    *,
    expected_primary_domains: tuple[str, ...],
    min_meaningful_chars: int,
) -> list[ResearchSourceRecord]:
    """Parse `rscr research --format jsonl` output, grouping provenance blocks by source URL."""
    grouped: dict[str, dict[str, Any]] = {}
    order: list[str] = []
    for line in stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(obj, dict):
            continue
        url = obj.get("source_url") or obj.get("url") or obj.get("final_url")
        if not url or not isinstance(url, str):
            continue
        content = obj.get("content") if isinstance(obj.get("content"), dict) else {}
        text = str(obj.get("text") or content.get("text") or obj.get("excerpt") or "")
        markdown = str(obj.get("markdown") or content.get("markdown") or "")
        if not text and not markdown and isinstance(obj.get("body"), str):
            text = obj["body"]
        raw_status = obj.get("status", obj.get("http_status", 200))
        status = int(raw_status) if isinstance(raw_status, int) else 200

        if url not in grouped:
            grouped[url] = {"status": status, "texts": [], "markdowns": []}
            order.append(url)
        else:
            grouped[url]["status"] = status
        if text:
            grouped[url]["texts"].append(text)
        if markdown:
            grouped[url]["markdowns"].append(markdown)

    records: list[ResearchSourceRecord] = []
    for url in order:
        entry = grouped[url]
        records.append(
            evaluate_source_record(
                url=url,
                http_status=entry["status"],
                text="\n".join(entry["texts"]),
                markdown="\n".join(entry["markdowns"]),
                expected_primary_domains=expected_primary_domains,
                min_meaningful_chars=min_meaningful_chars,
            )
        )
    return records


def build_seed_auto_command(
    *,
    binary: str,
    url: str,
    timeout_s: int,
    tier: str = "auto",
) -> list[str]:
    cmd = [binary, "auto", url]
    if tier != "auto":
        cmd.extend(["--tier", tier])
    cmd.extend(["--direct", "--no-input", "--timeout", str(timeout_s)])
    return cmd


def build_research_command(
    spec: ResearchQuerySpec,
    *,
    binary: str,
    timeout_s: int,
    rustxng_url: str | None = None,
    rustxng_available: bool = False,
) -> list[str]:
    cmd = [
        binary,
        "research",
        spec.query,
        "--format",
        "jsonl",
        "--max-urls",
        str(spec.max_urls),
        "--timeout",
        str(timeout_s),
        "--follow-primary",
        "--direct",
        "--no-input",
    ]
    if rustxng_available and rustxng_url:
        cmd.extend(["--provider-url", rustxng_url])
        if spec.categories:
            cmd.extend(["--categories", spec.categories])
    return cmd


def _run_seed_auto_fallback(
    spec: ResearchQuerySpec,
    *,
    binary: str,
    timeout_s: int,
    min_meaningful_chars: int,
) -> tuple[list[ResearchSourceRecord], float, str | None]:
    records: list[ResearchSourceRecord] = []
    t0 = time.perf_counter()
    env = {
        "HOME": os.environ.get("HOME", ""),
        "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
        "LANG": "C.UTF-8",
    }
    for url in spec.seed_urls[: spec.max_urls]:
        with tempfile.TemporaryDirectory(prefix="rs-research-auto-") as tmp:
            env["TMPDIR"] = tmp
            cmd = build_seed_auto_command(binary=binary, url=url, timeout_s=timeout_s)
            try:
                proc = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=timeout_s + 5)
                payload = json.loads((proc.stdout or "").strip() or "{}")
            except subprocess.TimeoutExpired:
                domain = normalize_domain(url)
                records.append(
                    ResearchSourceRecord(
                        url=url,
                        domain=domain,
                        http_status=None,
                        is_primary_domain=is_primary_source_domain(domain, spec.expected_primary_domains),
                        is_bot_wall=False,
                        meaningful_chars=0,
                        effective_yield=False,
                        effective_primary_yield=False,
                        est_tokens=0,
                        citation_count=0,
                        info_density_per_1k_tokens=0.0,
                        failure_reason="timeout",
                        failure_category="timeout",
                    )
                )
                continue
            except (subprocess.SubprocessError, json.JSONDecodeError):
                records.append(
                    evaluate_source_record(
                        url=url,
                        http_status=None,
                        text="",
                        markdown="",
                        expected_primary_domains=spec.expected_primary_domains,
                        min_meaningful_chars=min_meaningful_chars,
                    )
                )
                continue
            content = payload.get("content") or {}
            status = payload.get("status")
            records.append(
                evaluate_source_record(
                    url=str(payload.get("url") or url),
                    http_status=int(status) if isinstance(status, int) else None,
                    text=str(content.get("text") or ""),
                    markdown=str(content.get("markdown") or ""),
                    expected_primary_domains=spec.expected_primary_domains,
                    min_meaningful_chars=min_meaningful_chars,
                )
            )
    return records, time.perf_counter() - t0, None


def run_live_research_task(
    spec: ResearchQuerySpec,
    *,
    binary: str,
    rustxng_url: str | None,
    rustxng_available: bool,
    timeout_override: int | None,
    min_meaningful_chars: int,
    trial: int = 1,
) -> ResearchTaskResult:
    timeout_s = timeout_override if timeout_override is not None else spec.timeout_s
    env = {
        "HOME": os.environ.get("HOME", ""),
        "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
        "LANG": "C.UTF-8",
    }
    route = "rscr_research_rustxng" if (rustxng_available and rustxng_url) else "rscr_research_builtin"
    cmd = build_research_command(
        spec,
        binary=binary,
        timeout_s=timeout_s,
        rustxng_url=rustxng_url,
        rustxng_available=rustxng_available,
    )

    t0 = time.perf_counter()
    error: str | None = None
    records: list[ResearchSourceRecord] = []
    with tempfile.TemporaryDirectory(prefix="rs-research-") as tmp:
        env["TMPDIR"] = tmp
        try:
            proc = subprocess.run(
                cmd,
                env=env,
                capture_output=True,
                text=True,
                timeout=max(timeout_s * 3, 60),
            )
            records = parse_research_jsonl(
                proc.stdout or "",
                expected_primary_domains=spec.expected_primary_domains,
                min_meaningful_chars=min_meaningful_chars,
            )
            if proc.returncode != 0 and not records:
                error = (proc.stderr or proc.stdout or "").strip()[-240:]
        except subprocess.TimeoutExpired:
            error = f"research timeout after {max(timeout_s * 3, 60)}s"
        except OSError as exc:
            error = str(exc)

    elapsed = time.perf_counter() - t0
    if not records and spec.seed_urls:
        fb_records, fb_elapsed, fb_err = _run_seed_auto_fallback(
            spec,
            binary=binary,
            timeout_s=timeout_s,
            min_meaningful_chars=min_meaningful_chars,
        )
        route = "rscr_auto_seed_fallback"
        records = fb_records
        elapsed += fb_elapsed
        error = fb_err or error

    return score_research_task(
        spec,
        records,
        execution_route=route,
        e2e_latency_s=elapsed,
        error=error,
        trial=trial,
    )


def run_mock_research_task(
    spec: ResearchQuerySpec,
    *,
    min_meaningful_chars: int = DEFAULT_MIN_MEANINGFUL_CHARS,
    trial: int = 1,
) -> ResearchTaskResult:
    """Deterministic offline mock research execution for CI tests."""
    mock_bodies: dict[str, list[tuple[str, int, str]]] = {
        "rq-01": [
            (
                "https://tokio.rs/tokio/tutorial/hello-tokio",
                200,
                "# Tokio Work-Stealing Async Runtime\n\n"
                "Tokio provides multi-threaded scheduling achieving 120000 req/s with 0.4ms p99 latency. "
                "See [RFC 9110](https://datatracker.ietf.org/doc/html/rfc9110) and "
                "[Tokio Repo](https://github.com/tokio-rs/tokio). "
                "Architecture details cover epoll reactor, mio polling, task budgets, and cooperative yielding. "
                * 6,
            ),
            (
                "https://github.com/bytedance/monoio",
                200,
                "# Monoio Thread-Per-Core io_uring Runtime\n\n"
                "Monoio leverages Linux io_uring for zero-copy I/O with 18% lower CPU overhead and 1.2ms p95. "
                "References: [Tokio comparison](https://tokio.rs/tokio/tutorial) and arXiv:2305.01234. "
                "Benchmarks compare completion queues, submission ring buffers, and pinned memory pools. "
                * 6,
            ),
            (
                "https://doc.rust-jp.rs/book-ja/ch04-01-what-is-ownership.html",
                200,
                "# 所有権と非同期ライフタイム\n\n"
                "Rust の所有権モデルはデータ競合をコンパイル時に防ぎ、Send/Sync 境界を通じて安全な並列実行を実現します。"
                "参照: [Rust公式](https://doc.rust-lang.org/book/) および [docs.rs](https://docs.rs/tokio). "
                "ゼロコスト抽象化とヒープ割り当ての最適化により高いスループットを維持します。"
                * 6,
            ),
            (
                "https://example-blog.invalid/rust-async-summary",
                200,
                "Just a moment... Verify you are human before accessing this aggregator.",
            ),
        ],
        "rq-02": [
            (
                "https://datatracker.ietf.org/doc/html/rfc9114",
                200,
                "# RFC 9114: HTTP/3 Specification\n\n"
                "HTTP/3 maps HTTP semantics over QUIC transport (RFC 9000) eliminating head-of-line blocking. "
                "Citations: [RFC 9000](https://datatracker.ietf.org/doc/html/rfc9000), "
                "[RFC 9110](https://datatracker.ietf.org/doc/html/rfc9110), and TLS 1.3 handshake framing. "
                "QPACK header compression reduces 35% wire overhead at 12ms RTT across mobile links. "
                * 6,
            ),
            (
                "https://github.com/cloudflare/quiche",
                200,
                "# Cloudflare quiche QUIC and HTTP/3 Implementation\n\n"
                "Implements RFC 9000, RFC 9001, and RFC 9114 in Rust with BoringSSL TLS 1.3 integration. "
                "Links: [IETF QUIC](https://datatracker.ietf.org/wg/quic/about/) and [MDN HTTP/3](https://developer.mozilla.org/en-US/docs/Glossary/QUIC). "
                "Supports 0-RTT resumption, connection migration, and congestion control tuning (CUBIC/BBR2). "
                * 6,
            ),
            (
                "https://arxiv.org/abs/2303.08774",
                200,
                "# TLS Fingerprinting and Protocol Coherence Analysis\n\n"
                "Evaluates JA3/JA4 TLS ClientHello extensions, ALPN negotiation, and HTTP/2 SETTINGS alignment. "
                "DOI 10.1145/3292500.3330701 and [W3C](https://www.w3.org/TR/webgpu/) conformance notes. "
                "Measured 94.5% classification accuracy across 28ms handshake traces. "
                * 6,
            ),
            (
                "https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Status/403",
                200,
                "# 403 Forbidden HTTP Semantics\n\n"
                "Defined in RFC 9110 section 15.5.4; indicates the server understood the request but refuses authorization. "
                "See [RFC 9110](https://datatracker.ietf.org/doc/html/rfc9110) for caching and authentication distinctions. "
                * 6,
            ),
        ],
        "rq-03": [
            (
                "https://github.com/iiinno/RustScrapling",
                200,
                "# RustScrapling AI-Native Web Extraction\n\n"
                "Single-binary Rust fetcher with adaptive TLS, CDP stealth, and token-compact Markdown extraction. "
                "Delivers 420ms median HTTP latency and 62% token reduction vs raw HTML. "
                "References: [Scrapling](https://github.com/D4Vinci/Scrapling) and [Firecrawl](https://docs.firecrawl.dev/). "
                * 6,
            ),
            (
                "https://github.com/D4Vinci/Scrapling",
                200,
                "# Scrapling Adaptive Python Scraping Framework\n\n"
                "Provides adaptive element relocation, StealthyFetcher, and structured CSS/XPath parsing. "
                "See [Exa Docs](https://docs.exa.ai/) and arXiv:1706.03762 for retrieval grounding context. "
                * 6,
            ),
            (
                "https://arxiv.org/abs/1706.03762",
                200,
                "# Attention Is All You Need (Primary Paper)\n\n"
                "Introduces the Transformer architecture with multi-head self-attention achieving 28.4 BLEU. "
                "Cited via arXiv:1706.03762 and [CrossRef](https://api.crossref.org/works/10.1145/3292500.3330701). "
                "Context window efficiency directly depends on extraction information density per 1K tokens. "
                * 6,
            ),
            (
                "https://nextjs.org/docs/app/building-your-application/rendering/server-components",
                200,
                "# Next.js React Server Components Architecture\n\n"
                "Streams RSC flight payloads over HTTP enabling zero-bundle server data fetching. "
                "Documentation: [React Docs](https://react.dev/learn/describing-the-ui) and [Next.js](https://nextjs.org/docs). "
                * 6,
            ),
        ],
    }

    entries = mock_bodies.get(spec.id)
    if entries is None:
        entries = [
            (
                url,
                200,
                f"# {spec.label}\n\nPrimary technical specification and measured findings for {spec.query}. "
                f"Reference: [Spec]({url}) RFC 9110 with 99.1% accuracy and 120ms latency. " * 7,
            )
            for url in (spec.seed_urls or ("https://github.com/iiinno/RustScrapling",))
        ]

    records = [
        evaluate_source_record(
            url=u,
            http_status=st,
            text=body,
            markdown=body,
            expected_primary_domains=spec.expected_primary_domains,
            min_meaningful_chars=min_meaningful_chars,
        )
        for u, st, body in entries
    ]
    base_latency = {"rq-01": 4.2, "rq-02": 5.1, "rq-03": 4.7}.get(spec.id, 4.5)
    trial_latency = round(base_latency + max(0, trial - 1) * 0.15, 3)
    return score_research_task(
        spec,
        records,
        execution_route="offline_mock_rustxng",
        e2e_latency_s=trial_latency,
        trial=trial,
    )


def summarize_research_arena(
    results: list[ResearchTaskResult],
    *,
    mode: str,
    binary: str | None = None,
    rustxng_url: str | None = None,
    rustxng_reachable: bool = False,
    concurrency: int = 1,
    trials: int = 1,
) -> dict[str, Any]:
    yields = [r.effective_primary_yield_rate for r in results]
    domains = [float(r.unique_primary_domains) for r in results]
    cites = [r.citation_density_per_1k_chars for r in results]
    densities = [r.info_density_per_1k_tokens for r in results]
    latencies = [r.e2e_latency_s for r in results]
    taxonomy: dict[str, int] = {k: 0 for k in FAILURE_TAXONOMY}
    for r in results:
        for k in FAILURE_TAXONOMY:
            taxonomy[k] += int((r.failure_taxonomy or {}).get(k, 0))

    # Group by query_id in encounter order for per-topic multi-trial aggregation.
    grouped: dict[str, list[ResearchTaskResult]] = {}
    for r in results:
        grouped.setdefault(r.query_id, []).append(r)

    per_topic: list[dict[str, Any]] = []
    for qid, q_results in grouped.items():
        q_yields = [r.effective_primary_yield_rate for r in q_results]
        q_domains = [float(r.unique_primary_domains) for r in q_results]
        q_cites = [r.citation_density_per_1k_chars for r in q_results]
        q_densities = [r.info_density_per_1k_tokens for r in q_results]
        q_latencies = [r.e2e_latency_s for r in q_results]
        q_passes = sum(1 for r in q_results if r.meets_primary_target)
        sample = q_results[0]
        per_topic.append(
            {
                "query_id": qid,
                "language": sample.language,
                "style": sample.style,
                "label": sample.label,
                "query": sample.query,
                "trials": len(q_results),
                "trials_meeting_primary_target": q_passes,
                "pass_rate": round(q_passes / len(q_results), 4) if q_results else 0.0,
                "median_effective_primary_yield_rate": round(percentile(q_yields, 50.0), 4),
                "p95_effective_primary_yield_rate": round(percentile(q_yields, 95.0), 4),
                "median_unique_primary_domains": round(percentile(q_domains, 50.0), 2),
                "p95_unique_primary_domains": round(percentile(q_domains, 95.0), 2),
                "median_citation_density_per_1k_chars": round(percentile(q_cites, 50.0), 2),
                "p95_citation_density_per_1k_chars": round(percentile(q_cites, 95.0), 2),
                "median_info_density_per_1k_tokens": round(percentile(q_densities, 50.0), 2),
                "p95_info_density_per_1k_tokens": round(percentile(q_densities, 95.0), 2),
                "median_e2e_latency_s": round(percentile(q_latencies, 50.0), 3),
                "p95_e2e_latency_s": round(percentile(q_latencies, 95.0), 3),
            }
        )

    agg = {
        "queries_count": len(per_topic) if trials > 1 else len(results),
        "topics_count": len(per_topic),
        "trials_per_query": trials,
        "trials_count": len(results),
        "queries_meeting_primary_target": sum(1 for r in results if r.meets_primary_target),
        "mean_effective_primary_yield_rate": round(statistics.mean(yields), 4) if yields else 0.0,
        "median_effective_primary_yield_rate": round(percentile(yields, 50.0), 4),
        "p95_effective_primary_yield_rate": round(percentile(yields, 95.0), 4),
        "mean_unique_primary_domains": round(statistics.mean(domains), 2) if domains else 0.0,
        "median_unique_primary_domains": round(percentile(domains, 50.0), 2),
        "p95_unique_primary_domains": round(percentile(domains, 95.0), 2),
        "mean_citation_density_per_1k_chars": round(statistics.mean(cites), 2) if cites else 0.0,
        "median_citation_density_per_1k_chars": round(percentile(cites, 50.0), 2),
        "p95_citation_density_per_1k_chars": round(percentile(cites, 95.0), 2),
        "mean_info_density_per_1k_tokens": round(statistics.mean(densities), 2) if densities else 0.0,
        "median_info_density_per_1k_tokens": round(percentile(densities, 50.0), 2),
        "p95_info_density_per_1k_tokens": round(percentile(densities, 95.0), 2),
        "mean_e2e_latency_s": round(statistics.mean(latencies), 3) if latencies else 0.0,
        "p50_e2e_latency_s": round(percentile(latencies, 50.0), 3),
        "median_e2e_latency_s": round(percentile(latencies, 50.0), 3),
        "p95_e2e_latency_s": round(percentile(latencies, 95.0), 3),
    }

    return {
        "schema": SCHEMA_VERSION,
        "measured_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "mode": mode,
        "binary": binary,
        "rustxng_url": rustxng_url,
        "rustxng_reachable": rustxng_reachable,
        "concurrency": concurrency,
        "trials": trials,
        "platform": platform.platform(),
        "aggregate": agg,
        "per_topic": per_topic,
        "failure_taxonomy": taxonomy,
        "reference_benchmarks": REFERENCE_BENCHMARKS,
        "tasks": [asdict(r) for r in results],
    }


def render_markdown_scorecard(report: dict[str, Any]) -> str:
    agg = report["aggregate"]
    refs = report["reference_benchmarks"]
    concurrency = report.get("concurrency", 1)
    trials = report.get("trials", 1)
    lines: list[str] = [
        "# End-to-End Research Arena Scorecard (L6-09)",
        "",
        (
            f"- **Mode**: `{report['mode']}` | **Measured**: `{report['measured_at']}` | "
            f"**Queries**: {agg['queries_count']} | **Trials**: {trials} | **Concurrency**: {concurrency}"
        ),
        (
            f"- **RustXNG**: `{report.get('rustxng_url') or 'none'}` (reachable: `{report.get('rustxng_reachable')}`) | "
            f"**Latency**: median {agg.get('median_e2e_latency_s', agg['p50_e2e_latency_s']):.2f}s / "
            f"P95 {agg.get('p95_e2e_latency_s', agg['p50_e2e_latency_s']):.2f}s"
        ),
        "",
        "## Exa / Firecrawl Parity Scorecard",
        "",
        "| System | Effective Primary Yield | Unique Primary Domains | Citation Density (/1K chars) | Info Density (/1K tok) | E2E Latency (s) |",
        "|---|---:|---:|---:|---:|---:|",
        (
            f"| **RustScrapling (Measured)** | {agg['mean_effective_primary_yield_rate'] * 100.0:.1f}% | "
            f"{agg['mean_unique_primary_domains']:.2f} | {agg['mean_citation_density_per_1k_chars']:.2f} | "
            f"{agg['mean_info_density_per_1k_tokens']:.1f} | {agg['mean_e2e_latency_s']:.2f} |"
        ),
        (
            f"| **RustScrapling (Median / P95)** | "
            f"{agg.get('median_effective_primary_yield_rate', agg['mean_effective_primary_yield_rate']) * 100.0:.1f}% / "
            f"{agg.get('p95_effective_primary_yield_rate', agg['mean_effective_primary_yield_rate']) * 100.0:.1f}% | "
            f"{agg.get('median_unique_primary_domains', agg['mean_unique_primary_domains']):.2f} / "
            f"{agg.get('p95_unique_primary_domains', agg['mean_unique_primary_domains']):.2f} | "
            f"{agg.get('median_citation_density_per_1k_chars', agg['mean_citation_density_per_1k_chars']):.2f} / "
            f"{agg.get('p95_citation_density_per_1k_chars', agg['mean_citation_density_per_1k_chars']):.2f} | "
            f"{agg.get('median_info_density_per_1k_tokens', agg['mean_info_density_per_1k_tokens']):.1f} / "
            f"{agg.get('p95_info_density_per_1k_tokens', agg['mean_info_density_per_1k_tokens']):.1f} | "
            f"{agg.get('median_e2e_latency_s', agg['p50_e2e_latency_s']):.2f} / "
            f"{agg.get('p95_e2e_latency_s', agg['p50_e2e_latency_s']):.2f} |"
        ),
    ]
    for key in ("exa_reference_target", "firecrawl_reference_target"):
        ref = refs[key]
        lines.append(
            f"| {ref['label']} | {ref['effective_primary_yield_rate'] * 100.0:.1f}% | "
            f"{ref['unique_primary_domains']:.2f} | {ref['citation_density_per_1k_chars']:.2f} | "
            f"{ref['info_density_per_1k_tokens']:.1f} | {ref['e2e_latency_s']:.2f} |"
        )

    per_topic = report.get("per_topic") or []
    if trials > 1 and per_topic:
        lines.extend(
            [
                "",
                "## Multi-Topic / Multi-Trial Summary (Median / P95)",
                "",
                "| ID | Lang | Trials | Pass Rate | Primary Yield (Med/P95) | Primary Domains (Med) | Citations (/1K ch, Med) | Latency (Med/P95 s) |",
                "|---|---|---:|---:|---:|---:|---:|---:|",
            ]
        )
        for pt in per_topic:
            lines.append(
                f"| `{pt['query_id']}` | `{pt['language']}` | {pt['trials']} | "
                f"{pt['pass_rate'] * 100.0:.0f}% | "
                f"{pt['median_effective_primary_yield_rate'] * 100.0:.1f}% / {pt['p95_effective_primary_yield_rate'] * 100.0:.1f}% | "
                f"{pt['median_unique_primary_domains']:.2f} | "
                f"{pt['median_citation_density_per_1k_chars']:.2f} | "
                f"{pt['median_e2e_latency_s']:.2f} / {pt['p95_e2e_latency_s']:.2f} |"
            )

    lines.extend(
        [
            "",
            "## Per-Query Breakdown",
            "",
            "| ID | Lang | Style | Route | Primary Yield | Primary Domains | Citations (/1K ch) | Info Density (/1K tok) | Latency (s) | Target |",
            "|---|---|---|---|---:|---:|---:|---:|---:|---|",
        ]
    )
    for t in report["tasks"]:
        status = "PASS" if t["meets_primary_target"] else "MISS"
        qid_label = f"{t['query_id']}#t{t['trial']}" if trials > 1 else t["query_id"]
        lines.append(
            f"| `{qid_label}` | `{t['language']}` | `{t['style']}` | `{t['execution_route']}` | "
            f"{t['effective_primary_sources']}/{t['sources_fetched']} ({t['effective_primary_yield_rate'] * 100.0:.0f}%) | "
            f"{t['unique_primary_domains']} | {t['citation_density_per_1k_chars']:.2f} | "
            f"{t['info_density_per_1k_tokens']:.1f} | {t['e2e_latency_s']:.2f} | {status} |"
        )

    tax = report.get("failure_taxonomy") or {k: 0 for k in FAILURE_TAXONOMY}
    total_fail = sum(int(tax.get(k, 0)) for k in FAILURE_TAXONOMY)
    lines.extend(
        [
            "",
            "## Failure Taxonomy",
            "",
            "| Scope | " + " | ".join(f"`{k}`" for k in FAILURE_TAXONOMY) + " | Total Failures |",
            "|---|" + "|".join(["---:"] * (len(FAILURE_TAXONOMY) + 1)) + "|",
            "| `all_queries` | "
            + " | ".join(str(int(tax.get(k, 0))) for k in FAILURE_TAXONOMY)
            + f" | {total_fail} |",
        ]
    )

    lines.append("")
    return "\n".join(lines)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="Loop 6 End-to-End Research Arena")
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--offline-mock", action="store_true", help="Run deterministic offline mock simulation")
    mode.add_argument("--live", action="store_true", help="Run live end-to-end research queries")
    p.add_argument("--targets", type=Path, default=DEFAULT_TARGETS_PATH, help="Path to loop4_targets.toml")
    p.add_argument("--bin", dest="binary", default=None, help="Path to rscr / rustscrapling binary")
    p.add_argument("--rustxng-url", default=DEFAULT_RUSTXNG_URL, help="Local RustXNG endpoint URL")
    p.add_argument(
        "--category",
        action="append",
        default=[],
        help="Filter research queries by category/language/style (repeatable or comma-separated)",
    )
    p.add_argument("--ids", default="", help="Optional comma-separated research query IDs")
    p.add_argument(
        "--queries",
        nargs="+",
        action="extend",
        default=[],
        help="Optional custom research topic queries or catalog IDs (repeatable)",
    )
    p.add_argument(
        "--trials",
        type=int,
        default=1,
        help="Number of repeated trials per query for median/P95 aggregation (default: 1)",
    )
    p.add_argument("--limit", type=int, default=None, help="Limit number of research queries")
    p.add_argument("--timeout", type=int, default=None, help="Override per-query timeout (seconds)")
    p.add_argument(
        "--concurrency",
        type=int,
        default=1,
        help="Concurrent research query workers (default: 1)",
    )
    p.add_argument(
        "--min-chars",
        type=int,
        default=DEFAULT_MIN_MEANINGFUL_CHARS,
        help="Minimum meaningful characters per source (default: 500)",
    )
    p.add_argument("--json-out", type=Path, default=None, help="Optional JSON output path")
    p.add_argument("--md-out", type=Path, default=None, help="Optional Markdown scorecard output path")
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.concurrency < 1:
        print(f"--concurrency must be >= 1 (got {args.concurrency})", file=sys.stderr)
        return 2
    if args.trials < 1:
        print(f"--trials must be >= 1 (got {args.trials})", file=sys.stderr)
        return 2
    live_mode = bool(args.live)
    categories: list[str] = []
    for raw in args.category:
        for part in raw.split(","):
            val = part.strip()
            if val and val not in categories:
                categories.append(val)
    ids = [i.strip() for i in args.ids.split(",") if i.strip()] or None
    if args.queries:
        catalog = load_research_queries(args.targets) if args.targets.exists() else []
        queries = resolve_custom_queries(args.queries, catalog)
        if args.limit is not None and args.limit > 0:
            queries = queries[: args.limit]
    else:
        queries = load_research_queries(
            args.targets,
            categories=categories or None,
            ids=ids,
            limit=args.limit,
        )

    trial_work: list[tuple[ResearchQuerySpec, int]] = [
        (spec, trial_idx)
        for trial_idx in range(1, args.trials + 1)
        for spec in queries
    ]

    results: list[ResearchTaskResult] = []
    binary_used: str | None = None
    rustxng_reachable = False

    if live_mode:
        binary_used = discover_binary(args.binary)
        rustxng_reachable = probe_rustxng(args.rustxng_url) if args.rustxng_url else False

        def _exec_live(item: tuple[ResearchQuerySpec, int]) -> ResearchTaskResult:
            spec, trial_idx = item
            return run_live_research_task(
                spec,
                binary=binary_used or "rscr",
                rustxng_url=args.rustxng_url,
                rustxng_available=rustxng_reachable,
                timeout_override=args.timeout,
                min_meaningful_chars=args.min_chars,
                trial=trial_idx,
            )

        if args.concurrency > 1 and len(trial_work) > 1:
            with ThreadPoolExecutor(max_workers=args.concurrency) as pool:
                results = list(pool.map(_exec_live, trial_work))
        else:
            results = [_exec_live(item) for item in trial_work]
    else:
        def _exec_mock(item: tuple[ResearchQuerySpec, int]) -> ResearchTaskResult:
            spec, trial_idx = item
            return run_mock_research_task(
                spec,
                min_meaningful_chars=args.min_chars,
                trial=trial_idx,
            )

        if args.concurrency > 1 and len(trial_work) > 1:
            with ThreadPoolExecutor(max_workers=args.concurrency) as pool:
                results = list(pool.map(_exec_mock, trial_work))
        else:
            results = [_exec_mock(item) for item in trial_work]

    report = summarize_research_arena(
        results,
        mode="live" if live_mode else "offline-mock",
        binary=binary_used,
        rustxng_url=args.rustxng_url,
        rustxng_reachable=rustxng_reachable,
        concurrency=args.concurrency,
        trials=args.trials,
    )
    md = render_markdown_scorecard(report)

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    if args.md_out:
        args.md_out.parent.mkdir(parents=True, exist_ok=True)
        args.md_out.write_text(md, encoding="utf-8")

    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
