<div align="center">

# `fcg` — Fast Code Graph

**Zero-copy `mmap` code graph + universal trigram & BM25 indexer + MCP `stdio` server for AI coding agents.**

[![CI](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml)
[![Release](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.90+](https://img.shields.io/badge/Rust-1.90%2B-orange.svg)](https://www.rust-lang.org)

**`0.13 ms`** warm impact · **`0.61 ms`** symbol slice · **`3.52 ms`** MCP startup · **`685 tok`** 5-tool schema · **`100%`** non-binary coverage

</div>

---

`fcg` replaces bloated SQLite code-graph databases and full-file reads with a lock-free, multi-worktree Rust engine that indexes **100% of non-binary tracked files** (code, configs, docs, CI workflows) and cuts agent token consumption by **88–97%**.

## Why `fcg`?

- **Zero-copy `mmap` indexes (`FCGCSR03` / `FCGTRIG2` / `FCGBM251`):** Graph adjacency, trigram bitmaps, and identifier-split BM25 postings are memory-mapped directly from disk with zero deserialization overhead on warm queries (`0.13 ms` impact, `0.61 ms` symbol slice). Corrupt or truncated files fail safely and auto-recover.
- **Lock-free multi-worktree `blake3` CAS:** Every `git worktree` gets its own isolated `manifest.bin`, `graph.csr`, `trigram.idx`, and `bm25.idx` while sharing one sharded `blake3` Content-Addressed Storage (`cas/`) directory under `<git-common-dir>/fcg/`. Concurrent agents on different branches never lock each other out or leak cross-branch symbols.
- **100% file coverage + identifier-split BM25:** Combines 14 Tree-sitter AST extractors, 4 structured extractors (Markdown, JSON, TOML, YAML), a universal fallback, Roaring-bitmap trigram search, and camelCase/snake_case/path-split BM25 ranking across every non-binary file (`4/4` on `.toml`/`.json`/`.md`/`.yml`).
- **Minimal 5-tool / 685-tok MCP surface + direct symbol slicing:** Exposes only 5 compact tools (`fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, `fcg_status`) instead of 30–65-tool bloat (~6,200–7,300 schema tokens). `fcg_slice` resolves bare `SymbolName`, `path#SymbolName`, or `path:start-end` spans directly.
- **Hardened security model:** FD-level TOCTOU path confinement prevents symlink/escape reads outside the repository, git-ref flag injection is blocked, and `.gitignore` / `.env` secret files are excluded by default.

## Architecture

```mermaid
flowchart TB
    subgraph Worktrees["Concurrent Git Worktrees (Zero Lock Contention)"]
        W1["Agent 1 Worktree (main)<br/>manifest.bin · graph.csr<br/>trigram.idx · bm25.idx"]
        W2["Agent 2 Worktree (feat/x)<br/>manifest.bin · graph.csr<br/>trigram.idx · bm25.idx"]
    end

    CAS["Shared Sharded blake3 CAS<br/>&lt;git-common-dir&gt;/fcg/cas/"]
    W1 -- "blake3 hash lookup / store" --> CAS
    W2 -- "blake3 hash lookup / store" --> CAS

    W1 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP1["fcg mcp (stdio)"]
    W2 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP2["fcg mcp (stdio)"]
```

## Head-to-Head Benchmarks

Measured on `/Users/a2/Desktop/apps/nifra` (a real **4,690-file** polyglot TypeScript/Rust/TOML/JSON/Markdown/YAML monorepo), targeting symbol `withToolMeta` (`packages/cli/src/mcp-tool-meta.ts`, `2,569` tokens full file). Query latencies are medians of 5 warm MCP `tools/call` round-trips; token counts use `ceil(utf8_bytes / 4)`.

Reproduce anytime with [`bench/head_to_head.py`](bench/head_to_head.py) (full raw output in [`bench/head_to_head.json`](bench/head_to_head.json) and [`bench/HEAD_TO_HEAD.md`](bench/HEAD_TO_HEAD.md)):

| Tool | Cold Index | Warm Re-index | Disk Size | MCP Init | Tools / Schema Tok | Find (`withToolMeta`) | Callers / Impact | Slice (`withToolMeta`) | Non-Code (`.toml/.json/.md/.yml`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **`fcg`** | 2,165.82 ms | **127.88 ms** | 59.93 MB | **3.52 ms** | 5 / 685 tok | 4.52 ms / 96 tok | 0.13 ms / 401 tok | **0.61 ms / 315 tok** | **4/4** |
| **`leangraph`** | 1,239.25 ms | 346.25 ms | 49.60 MB | 6.54 ms | 2 / 285 tok | 0.24 ms / 920 tok | 0.06 ms / 275 tok | 0.06 ms / 275 tok | 0/4 |
| **`narsil-mcp`** | 3,250.86 ms | 10.66 ms | 21.27 MB | 10.66 ms | 65 / 7,282 tok | — | 0.21 ms / 105 tok | — | 1/4 |
| **`code-review-graph`** | — *(pre-existing DB)* | 3,921.96 ms | 721.90 MB | 1,982.15 ms | 30 / 7,179 tok | 9.21 ms / 207 tok | 7.73 ms / 85 tok | Timeout (>30 s) | 0/4 |
| **`canopy`** | Timeout (>180 s) | — | 353.45 MB | 31.92 ms | 36 / 6,267 tok | Timeout (>30 s) | Timeout (>30 s) | Timeout (>30 s) | 0/4 |
| **`CodeGraphContext` (`cgc`)** | Timeout (>180 s) | — | 0.04 MB | 522.55 ms | 29 / 3,728 tok | 3.71 ms / 65 tok *(empty)* | 1.87 ms / 102 tok *(empty)* | No slice tool | 0/4 |
| **`codegraph`** | Failed *(Node 26 OOM/error)* | — | — | 284.83 ms | 1 / 495 tok | Index failed | Index failed | Index failed | 0/4 |

## Agent Workflow (812 tok total vs. 2,569+ tok per file read)

```bash
# 1. Locate symbol across 4,690 files (96 tok)
$ fcg find withToolMeta --path .
# fcg_find query=withToolMeta total=3
1.00 | fn | packages/cli/src/mcp-tool-meta.ts:261 | function withToolMeta(tool: McpTool): McpTool
0.55 | text | packages/cli/src/mcp-exec.ts:54 | import { withToolMeta } from "./mcp-tool-meta.ts"
0.55 | text | packages/cli/src/mcp-exec.ts:779 | return [...catalogTools, ...legacyTools].map(withToolMeta)

# 2. Check ranked blast radius with test callers hidden by default (401 tok)
$ fcg impact withToolMeta --path .
# fcg_impact target=withToolMeta hops=2 hits=10
1 | 0.86 | IMPORTS | packages/cli/src/mcp-exec.ts:1-1411 | packages/cli/src/mcp-exec.ts
1 | 0.86 | CALLS   | packages/cli/src/mcp-exec.ts:197-780 | projectTools
2 | 0.49 | CALLS   | packages/cli/src/mcp-project-child.ts:68-124 | answerProjectRequest
...
# omitted: 0 (14 test callers hidden; pass includeTests=true)

# 3. Read only the exact symbol body instead of the 2,569-tok file (315 tok — 87.7% smaller)
$ fcg slice withToolMeta --repo .
--- packages/cli/src/mcp-tool-meta.ts:259-279 ---
 259 | /** `tool` with its annotations and field descriptions from {@link PROJECT_TOOL_META}. ... */
 261 | export function withToolMeta(tool: McpTool): McpTool {
 ...
```

## Installation

### Homebrew (macOS & Linux)

```bash
brew install TechDev009/tap/fcg
```

### Cargo (crates.io)

```bash
cargo install fcg-cli
```

### Shell Installer (macOS & Linux, SHA-256 verified)

```bash
curl -fsSL https://raw.githubusercontent.com/TechDev009/fast-code-graph/main/install.sh | sh
```

Prebuilt binaries with SHA-256 checksums are also published on [GitHub Releases](https://github.com/TechDev009/fast-code-graph/releases).

### From Source (Rust 1.90+)

```bash
git clone https://github.com/TechDev009/fast-code-graph.git
cd fast-code-graph
cargo build --release
# Binary is at ./target/release/fcg
```

## MCP Setup for Coding Agents

`fcg mcp [PATH]` runs a read-only JSON-RPC 2.0 MCP server over `stdio`.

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

## 5-Tool MCP Reference

| Tool | Purpose | Key Parameters | Default Budget |
| --- | --- | --- | ---: |
| `fcg_find` | Hybrid symbol + BM25 + trigram full-text search across all indexed files | `query`, `kind` (`all\|symbol\|file\|text`), `pathPrefix`, `maxTokens`, `json` | 1,200 tok |
| `fcg_outline` | Compact file skeletons (signatures & line ranges, no bodies) for 1–10 files | `paths`, `depth` (`1\|2`), `maxTokens`, `json` | 1,500 tok |
| `fcg_impact` | Ranked blast radius (callers/callees/importers) for symbol, file, or `git:<ref>` | `target`, `direction` (`callers\|callees\|both`), `hops` (1–4), `includeTests`, `maxTokens`, `json` | 1,200 tok |
| `fcg_slice` | Exact line-span reader (`path:start-end`, `path:line`, `path#Symbol`, or `Symbol`) | `spans` (1–8), `contextLines` (0–10), `maxTokens`, `json` | 1,600 tok |
| `fcg_status` | Worktree ID, shared CAS path, indexed file count, and disk usage | `json` | — |

## CLI Reference

```bash
fcg index [PATH]                                 # Build or incrementally sync CAS + mmap CSR/trigram/BM25
fcg status [PATH]                                # Worktree ID, CAS path, indexed file count, disk MB
fcg find <QUERY> --path [PATH]                   # Hybrid symbol + filename + trigram/BM25 search
fcg outline <FILE...> --repo [PATH]              # Compact signatures + line ranges (no bodies)
fcg impact <TARGET> --path [PATH]                # Ranked callers/callees for symbol, file, or git:HEAD
fcg slice <SPAN...> --repo [PATH]                # Exact line/symbol reader (FD-confined to indexed repo)
fcg bench [PATH] --symbol <NAME>                 # Reproducible latency, disk, and token benchmark
fcg mcp [PATH]                                   # Start pure-Rust MCP stdio server
```

## Supported Languages

- **Full Tree-sitter AST (14):** TypeScript, TSX, JavaScript/JSX, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, plus Svelte & Vue SFC `<script>` blocks.
- **Structured Extractors (4):** Markdown (headings), JSON, TOML, YAML (top-level keys).
- **Universal Fallback + Trigram & BM25 Search:** Swift, Kotlin, Dart, Zig, Scala, Elixir, Lua, Perl, R, SQL, Solidity, Haskell, OCaml, Clojure, PowerShell, Julia, Terraform/HCL, Protobuf, GraphQL, Nix, and **all other non-binary text files**.

## Configuration (`.fcg.toml`)

Drop an optional `.fcg.toml` in your repo root to customize exclusions, AST-skip rules, or force-included hidden files (like `.github/**`):

```toml
[exclude]
global_exclude = ["**/vendor/**", "**/generated/**"]
ast_exclude = ["**/*.min.js", "**/*.d.ts"]

[include]
force_include = [".github/**", ".env.example"]
```

## Security & Architecture Docs

- [v0.2 Design: Zero-Copy `mmap` Indexes, Identifier-Split BM25 & Symbol Slicing](docs/v0.2-mmap-bm25-design.md)
- [ADR-0001: Architecture, CAS Worktree Engine & MCP Distribution](docs/adr-0001-architecture-and-cas-worktree-engine.md)
- [ADR-0002: Tree-sitter Extraction & Cross-File Edge Resolution](docs/adr-0002-tree-sitter-extraction-and-edge-resolution.md)
- [Execution Plan](docs/execution-plan.md)
- [Security Policy](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md)

## License

[MIT](LICENSE)
