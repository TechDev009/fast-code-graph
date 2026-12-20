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

## Releasing

1. Bump the workspace version in `Cargo.toml`, the sibling `fcg-core`/`fcg-mcp` dependency versions in `crates/fcg-cli/Cargo.toml` and `crates/fcg-mcp/Cargo.toml`, and `editors/vscode/package.json` + `package-lock.json`. Update `CHANGELOG.md`.
2. Run the full local verification above, push `main`, and wait for CI.
3. Tag the release commit and push the tag (`git tag -a vX.Y.Z -m vX.Y.Z && git push origin vX.Y.Z`) so `release.yml` builds all platform archives and `SHA256SUMS.txt`.
4. Publish crates in dependency order:
   ```bash
   cargo publish -p fcg-core --locked
   cargo publish -p fcg-mcp --locked
   cargo publish -p fcg-cli --locked
   ```
5. Update `TechDev009/homebrew-tap/Formula/fcg.rb` with the new version, archive URLs, and SHA-256 checksums from `SHA256SUMS.txt`.

## Workspace Layout

- `crates/fcg-core`: Lock-free CAS storage, git worktree isolation, `.fcg.toml` rules, Tree-sitter + structured + generic extractors, CSR graph builder, Roaring trigram index, and token-budgeted formatters.
- `crates/fcg-mcp`: Pure-Rust JSON-RPC 2.0 MCP `stdio` server exposing 4 default read-only tools (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice`).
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
