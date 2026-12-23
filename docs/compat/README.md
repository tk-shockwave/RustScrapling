# Compatibility with Python Scrapling v0.5

This directory compares the public API of the pinned upstream with the Rust
code. Behaviour differences that users can notice are described in
[`../COMPAT.md`](../COMPAT.md).

## Source of truth

- Upstream: `https://github.com/D4Vinci/Scrapling`
- Pin: `95cf9019ab5a5d6f3e9654b7ef1c6a26e29dc5c0`
- Upstream code is **not vendored**. The tools only use Python's standard library
  and parse syntax without importing or executing untrusted Scraping modules.

## Regeneration

First create a separate local, clean Git checkout of the exact upstream commit.
Do not replace the RustScrapling repository or check a moving branch without
verifying the full commit hash.

```sh
git clone --depth 1 https://github.com/D4Vinci/Scrapling.git /tmp/scrapling-v05-reference
git -C /tmp/scrapling-v05-reference rev-parse HEAD
python3 oracle/inventory_upstream.py --upstream /tmp/scrapling-v05-reference --out docs/compat
python3 oracle/audit_parity.py
python3 -m unittest discover -s tests -p test_m0_inventory.py -v
python3 oracle/inventory_upstream.py --upstream /tmp/scrapling-v05-reference --out docs/compat --check
python3 oracle/audit_parity.py --check
```

The SHA is checked **by the generator itself**, not trusted from the clone
command. It additionally rejects tracked modifications and untracked `.py`
files in the upstream `scrapling/` tree, so a modified checkout cannot
masquerade as the pinned release. Run from the RustScrapling project root. The unit tests require no
Rust build, Python-Scrapling dependencies, or external network after checkout.

## Artifacts

| File | What it proves / does not prove |
| --- | --- |
| `UPSTREAM_API_V05.json` | Direct method signatures, statically resolvable inheritance within selected classes, public aliases, non-private module-level functions, expanded known Click decorator options, TypedDict definitions and export names; **not** every external-base/dynamic API or runtime behavior |
| `MCP_ACTIONS_V05.json` | Exactly 16 registered upstream tool signatures/descriptions and the 12 action-discriminated TypedDict definitions |
| `PARITY_AUDIT.json` | Structured static comparison against Rust `tools.json` plus browser action match-arm detection in `backend.rs` and its `backend/*.rs` submodules; never reports runtime parity as verified |
| `PARITY_MATRIX.md` | Human-readable audit, worklist and each scoped method's source location and tentative owner crate |
| `EVIDENCE.json`, `evidence/*.json` | Hand-written: which Rust entry point and which tests show that an upstream feature behaves the same, or why it is refused |
| `EVIDENCE.md` | Generated from the two above by `python3 oracle/check_evidence.py` |
| `G02_MATRIX.md` | Every public operation through the four front ends (`crates/rustscrapling-cli/tests/g02_matrix.rs`) |
| `MCP_RUNTIME_SCHEMA_ORACLE.md` | How the runtime MCP schema is compared with upstream |
| `MCP_RUNTIME_SCHEMA_LIVE_V05.json`, `MCP_RUNTIME_SCHEMA_LIVE_V05.md` | The schema recorded from a running upstream server |

The public method listing includes `@overload` declarations as individual
source rows (`@overload:LINE`), distinct from runtime implementations. It also
tracks exposed methods on project-owned bases (`Selector`, `Response`, spider
template inheritance) without treating the same inherited code as new work.
The audit also records **same-name candidate** `pub fn` declarations in Rust
`crates/*/src/**/*.rs`. This is lexical matching only: private modules,
associated methods, macros, traits and different names require human review.
It is deliberately never counted as verified parity.

## Rules

- Do not mark a row `verified` because a name, a JSON field or a match arm
  exists. `EVIDENCE.json` needs a test that shows the behaviour.
- Never edit the generated files. When `tools.json`, `backend.rs` or a public
  function changes, run `python3 oracle/audit_parity.py` and read the
  difference; CI fails on drift.
