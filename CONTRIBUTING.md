# Contributing to RustScrapling

Thanks for helping improve RustScrapling!

## Development Setup

- **Rust toolchain**: stable Rust (see `Cargo.toml` / `.github/workflows/ci.yml`)
- **Native dependencies**: `libxml2-dev`, `pkg-config`, `cmake`, `clang`
- **Safe Cargo wrapper**: Always use `./scripts/cargo-safe` instead of raw `cargo` so build jobs stay bounded and artifacts use the shared target cache:

```sh
CARGO_SAFE_JOBS=4 ./scripts/cargo-safe test --workspace
```

## Before Opening a Pull Request

1. **Run the checks**: `scripts/pre_pr.sh` runs formatting, Clippy, the tests of the crates you touched, the parity audit and the document checks.
2. **Update the documents in the same PR**: [`docs/README.md`](docs/README.md) says which document covers what.
3. **Dependencies**: Avoid adding new dependencies unless strictly necessary (`Cargo.lock` is tracked and audited via `cargo audit`).
4. **Scope**: Keep PRs focused, include regression tests for bug fixes, and never commit secrets, local databases, or generated artifacts.
