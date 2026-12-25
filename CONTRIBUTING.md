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
2. Move the released changes under a heading like `## [0.11.0] - 2026-12-23`, leaving pending changes under `## [Unreleased]`. Run the full local verification above, push `main`, and wait for CI.
3. The Auto Release workflow detects a new workspace version and calls `release.yml` to build the platform archives and publish the GitHub release. Wait for it to finish before publishing crates. A manual `vX.Y.Z` tag push also starts `release.yml`.
4. Publish crates in dependency order:
   ```bash
   cargo publish -p fcg-primitives --locked
   cargo publish -p fcg-tree-sitter-blood --locked
   cargo publish -p fcg-core --locked
   cargo publish -p fcg-mcp --locked
   cargo publish -p fcg-cli --locked
   ```
5. Update `TechDev009/homebrew-tap/Formula/fcg.rb` with the new version, archive URLs, and SHA-256 checksums from `SHA256SUMS.txt`.

### Release blog

Publishing a GitHub release creates a [blog post](docs/blog/index.html) for its version tag. The post uses the matching changelog section or falls back to the GitHub release body. The homepage links to the most recently published stable release. The archive and [Atom feed](docs/blog/feed.xml) include published pre-releases too.

For a custom headline and introduction, add a section to [stories.md](scripts/release_blog/stories.md) with a heading like `## [0.11.0] Who calls this function?`. The first paragraph is a plain-text summary. Additional Markdown appears above the full release notes. Changes to these sources on `main` refresh existing posts automatically.

The Release blog workflow commits the generated pages to `main` and requests a Pages build. To preview locally, run these commands from the repository root with Python 3.11+ and an authenticated GitHub CLI.

```sh
python3 -m venv /tmp/fcg-blog-env
/tmp/fcg-blog-env/bin/pip install --only-binary=:all: --require-hashes -r scripts/release_blog/requirements.txt
gh api --paginate --slurp 'repos/TechDev009/fast-code-graph/releases?per_page=100' | /tmp/fcg-blog-env/bin/python scripts/release_blog/build.py
```

Open `docs/blog/index.html` directly in a browser. Edit the source notes to change a post. A manual run of the Release blog workflow also rebuilds Pages if a previous build was interrupted.

## Workspace Layout

- `crates/fcg-primitives`: mmap, atomic file writes, byte readers and token budgeting, with no parser dependencies.
- `crates/fcg-core`: Lock-free CAS storage, git worktree isolation, `.fcg.toml` rules, Tree-sitter + structured + generic extractors, CSR graph builder, Roaring trigram index, and token-budgeted formatters.
- `crates/fcg-mcp`: Pure-Rust JSON-RPC 2.0 MCP `stdio` server exposing 4 default read-only tools (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice`).
- `crates/fcg-cli`: CLI binary (`fcg`).
- `docs/`: Website, release blog, Architecture Decision Records (ADRs) and execution plan.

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
