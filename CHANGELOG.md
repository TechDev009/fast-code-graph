# Changelog

All notable changes to `fast-code-graph` (`fcg`) will be documented in this file.

## [0.1.0] - 2026-12-14

### Added
- Lock-free Content-Addressed Storage (CAS) sharded under `<git-common-dir>/fcg/cas/` using `blake3` + `postcard` varint encoding, shared across unlimited concurrent `git worktree`s with per-worktree isolated `manifest.bin`, `graph.csr`, and `trigram.idx`.
- Polyglot Tree-sitter AST extractors for 14 languages (TypeScript, TSX, JavaScript, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, plus Svelte/Vue SFC `<script>` blocks), structured extractors (Markdown, JSON, TOML, YAML), and a universal generic fallback (Swift, Kotlin, Dart, Zig, Scala, SQL, Protobuf, Terraform, GraphQL, etc.).
- Universal Roaring-bitmap trigram full-text index (`roaring 0.12`) covering 100% of non-binary tracked files.
- Pure-Rust MCP `stdio` server (`fcg mcp`) exposing 5 read-only, token-budgeted tools (`fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, `fcg_status`) with 2-second freshness TTL and instant `.git/HEAD` branch-switch invalidation.
- `.fcg.toml` rule engine supporting `global_exclude`, `ast_exclude`, and `force_include`.
- Security hardening: zero `unsafe`, path/symlink/gitignore confinement in `slice()`, git flag-injection rejection, and 256 MiB bounded deserialization caps.
- CI (`fmt`, `clippy`, `test`, `cargo audit`), multi-platform GitHub Release workflow (macOS, Linux, Windows + `SHA256SUMS.txt` + Homebrew tap auto-update), and `install.sh`.
