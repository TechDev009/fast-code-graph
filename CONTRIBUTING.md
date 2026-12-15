# Contributing to `fast-code-graph` (`fcg`)

Thank you for your interest in contributing!

## Local Development

Requirements:
- Rust `1.90+` (`rustup update stable`)
- Python `3.10+` (used by anti-slop/clone ratchets and benchmarks)
- Git (used by multi-worktree integration tests)

Enable the repository git hooks once per clone:

```bash
git config core.hooksPath .githooks
```

Full local verification (mirrors CI):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --lib --locked -- -A warnings -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic -D clippy::unreachable
python3 scripts/check_rust_anti_slop.py
python3 scripts/check_rust_clones.py
cargo test --workspace --locked
cargo build --release
```

## Workspace Layout

- `crates/fcg-core`: Lock-free CAS storage, git worktree isolation, `.fcg.toml` rules, Tree-sitter + structured + generic extractors, CSR graph builder, Roaring trigram index, and token-budgeted formatters.
- `crates/fcg-mcp`: Pure-Rust JSON-RPC 2.0 MCP `stdio` server exposing `fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, and `fcg_status`.
- `crates/fcg-cli`: CLI binary (`fcg`).
- `docs/`: Architecture Decision Records (ADRs) and execution plan.

## Adding a New Language Extractor

1. Add the `tree-sitter-<lang>` crate to `[workspace.dependencies]` in `Cargo.toml` and `crates/fcg-core/Cargo.toml`.
2. Add a variant to `Lang` and its extensions to `Lang::from_rel_path` in `crates/fcg-core/src/ir.rs`.
3. Implement AST extraction in `crates/fcg-core/src/extract/polyglot.rs` (or a dedicated module) and wire it in `crates/fcg-core/src/extract/mod.rs`.
4. Add end-to-end coverage in `crates/fcg-core/tests/polyglot.rs`.

## Pull Request Checklist

- All workspace tests pass (`cargo test --workspace`)
- Zero Clippy warnings (`cargo clippy --workspace --all-targets -- -D warnings`)
- Formatted with `cargo fmt --all`
- No `unsafe` blocks or network calls added to `fcg-core` / `fcg-mcp`
