# fast-code-graph (`fcg`)

[![CI](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml)
[![Release](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

A standalone, pure-Rust **code graph + universal trigram indexer** and **MCP `stdio` server** built for AI coding agents.

`fcg` replaces bloated SQLite code-graph databases and full-file reads with a lock-free, multi-worktree engine that indexes **100% of non-binary tracked files** (code, configs, docs, workflows) while cutting agent token consumption by **93–97%**.

## Why `fcg`?

- **Lock-free multi-worktree & multi-agent safe:** Every `git worktree` gets its own isolated `manifest.bin`, `graph.csr`, and `trigram.idx` while sharing one sharded `blake3` Content-Addressed Storage (`cas/`) directory under `<git-common-dir>/fcg/`. Unlimited concurrent agents on different branches never lock each other out or leak cross-branch symbols.
- **Zero blind spots:** Combines 14 Tree-sitter AST extractors, structured extractors (Markdown, JSON, TOML, YAML), a universal generic fallback, and a Roaring-bitmap trigram index across every non-binary file.
- **Minimal token footprint:** Compact pipe-delimited output, body-stripped `outline`, exact line-span `slice`, test callers hidden by default in `impact`, and strict `maxTokens` budgets.
- **Compact & fast:** Pure Rust (`postcard` varint CSR + `roaring` bitmaps, zero SQLite/Python runtime). ~2 ms MCP handshake, instant `.git/HEAD` branch-switch detection, and a 2-second freshness TTL for single-digit millisecond back-to-back MCP queries.

## Benchmarks (Real 4,686-File Polyglot Monorepo)

| Metric | SQLite Graph Tool (`code-review-graph`) | `fcg` (`v0.1.0`) |
| --- | --- | --- |
| **Disk footprint** | 757.0 MB | **57.1 MB** (13.3× smaller) |
| **File coverage** | Code-only (misses `.md`, `.toml`, `.json`, `.yml`, `.css`) | **100% of non-binary files** (4,686 files) |
| **MCP startup** | ~1,400 ms (Python process) | **2.2 ms** (native Rust binary) |
| **Warm incremental sync** | ~2,500 ms | **82 ms** |
| **Warm query latency (`find` / `impact`)** | N/A | **0.87 ms** / **0.10 ms** |
| **Token usage (`outline` vs. full file)** | 2,598 tok | **746 tok** (93.2% less than full 10,998-tok file) |
| **Token usage (`slice` vs. full file)** | N/A | **238 tok** (96.3% less than full 6,517-tok file) |
| **Token usage (`impact` vs. full file)** | N/A | **401 tok** (97.1% less than full 13,806-tok file) |

## Installation

### Homebrew (macOS & Linux)

```bash
brew install TechDev009/tap/fcg
```

### Shell Installer (macOS & Linux, SHA-256 verified)

```bash
curl -fsSL https://raw.githubusercontent.com/TechDev009/fast-code-graph/main/install.sh | sh
```

### Cargo (crates.io)

```bash
cargo install fcg-cli
```

### From Source (Rust 1.90+)

```bash
git clone https://github.com/TechDev009/fast-code-graph.git
cd fast-code-graph
cargo build --release
# Binary is at ./target/release/fcg
```

## MCP Setup for Coding Agents

`fcg mcp [PATH]` runs a read-only JSON-RPC 2.0 MCP server over `stdio` exposing 5 tools: `fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, and `fcg_status`.

### Claude Code / Cursor / Windsurf / Gemini CLI (`.mcp.json` or MCP settings)

```json
{
  "mcpServers": {
    "fcg": {
      "command": "fcg",
      "args": ["mcp", "."]
    }
  }
}
```

### Codex CLI (`~/.codex/config.toml`)

```toml
[mcp_servers.fcg]
command = "fcg"
args = ["mcp", "."]
```

## CLI Usage

```bash
fcg index [PATH]                                 # Build or incrementally sync CAS + CSR + trigram index
fcg status [PATH]                                # Worktree ID, CAS path, indexed file count, disk MB
fcg find <QUERY> --path [PATH]                   # Hybrid symbol + filename + trigram full-text search
fcg outline <FILE...> --repo [PATH]              # Compact signatures + line ranges (no bodies)
fcg impact <TARGET> --path [PATH]                # Ranked callers/callees for symbol, file, or git:HEAD
fcg slice <PATH:START-END...> --repo [PATH]      # Exact line-span reader (confines to indexed repo files)
fcg bench [PATH] --symbol <NAME>                 # Reproducible latency, disk, and token benchmark
fcg mcp [PATH]                                   # Start pure-Rust MCP stdio server
```

## Supported Languages

- **Full Tree-sitter AST (14):** TypeScript, TSX, JavaScript/JSX, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, plus Svelte & Vue SFC `<script>` blocks.
- **Structured Extractors (4):** Markdown (headings), JSON, TOML, YAML (top-level keys).
- **Universal Fallback + Trigram Search:** Swift, Kotlin, Dart, Zig, Scala, Elixir, Lua, Perl, R, SQL, Solidity, Haskell, OCaml, Clojure, PowerShell, Julia, Terraform/HCL, Protobuf, GraphQL, Nix, and **all other non-binary text files**.

## Configuration (`.fcg.toml`)

Drop an optional `.fcg.toml` in your repo root to customize exclusions, AST-skip rules, or force-included hidden files (like `.github/**`):

```toml
[exclude]
global_exclude = ["**/vendor/**", "**/generated/**"]
ast_exclude = ["**/*.min.js", "**/*.d.ts"]

[include]
force_include = [".github/**", ".env.example"]
```

## Architecture & Docs

- [ADR-0001: Architecture, CAS Worktree Engine & MCP Distribution](docs/adr-0001-architecture-and-cas-worktree-engine.md)
- [ADR-0002: Tree-sitter Extraction & Cross-File Edge Resolution](docs/adr-0002-tree-sitter-extraction-and-edge-resolution.md)
- [Execution Plan](docs/execution-plan.md)
- [Security Policy](SECURITY.md) | [Contributing](CONTRIBUTING.md) | [Changelog](CHANGELOG.md)

## License

[MIT](LICENSE)
