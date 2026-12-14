# Changelog

All notable changes to `fast-code-graph` (`fcg`) will be documented in this file.

## [0.2.0] - 2026-12-14

### Added
- Zero-copy `mmap` indexes (`graph.csr`, `trigram.idx`, `bm25.idx`) for sub-millisecond cold queries and minimal RSS footprint.
- Identifier-splitting BM25 full-text/conceptual search (`bm25.rs`) and symbol-level `slice()` with MCP session deduplication.
- Cross-boundary call graph bridges: HTTP routes (Express, Axum, FastAPI, Next.js, Go, Django, Rails, Spring, Laravel), Tauri `invoke` / Specta / events, GraphQL, gRPC, tRPC, and NestJS decorators.
- Static receiver type tracking & polymorphic dispatch resolution to eliminate false-positive edge collisions.
- New CLI commands: `fcg doctor`, `fcg ui` (interactive HTML graph export), `fcg update` (Homebrew/GitHub self-update check), `fcg install` (14 AI coding agents including Claude, Cursor, Windsurf, Gemini, Codex, Copilot, OpenCode, Zed, Cline, Roo, Continue, Kiro, Amp), and `fcg bench`.
- VS Code extension (`editors/vscode`) with MCP server definition provider and workspace commands.
- `.fcgignore` negation support, enclosing Git root / `.fcg.toml` override detection, and `install.ps1` for Windows.
- Live file-watcher refresh in `fcg mcp` (`notify`).

### Fixed
- TOCTOU hardening in `slice()` and `cas.rs`, plus bounded deserialization and corrupt/truncated `mmap` auto-recovery.

## [0.1.0] - 2026-12-14

### Added
- Lock-free Content-Addressed Storage (CAS) sharded under `<git-common-dir>/fcg/cas/` using `blake3` + `postcard` varint encoding, shared across unlimited concurrent `git worktree`s with per-worktree isolated `manifest.bin`, `graph.csr`, and `trigram.idx`.
- Polyglot Tree-sitter AST extractors for 14 languages (TypeScript, TSX, JavaScript, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, plus Svelte/Vue SFC `<script>` blocks), structured extractors (Markdown, JSON, TOML, YAML), and a universal generic fallback (Swift, Kotlin, Dart, Zig, Scala, SQL, Protobuf, Terraform, GraphQL, etc.).
- Universal Roaring-bitmap trigram full-text index (`roaring 0.12`) covering 100% of non-binary tracked files.
- Pure-Rust MCP `stdio` server (`fcg mcp`) exposing 5 read-only, token-budgeted tools (`fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, `fcg_status`) with 2-second freshness TTL and instant `.git/HEAD` branch-switch invalidation.
- `.fcg.toml` rule engine supporting `global_exclude`, `ast_exclude`, and `force_include`.
- Security hardening: zero `unsafe`, path/symlink/gitignore confinement in `slice()`, git flag-injection rejection, and 256 MiB bounded deserialization caps.
- CI (`fmt`, `clippy`, `test`, `cargo audit`), multi-platform GitHub Release workflow (macOS, Linux, Windows + `SHA256SUMS.txt` + Homebrew tap auto-update), and `install.sh`.
