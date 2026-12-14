<div align="center">

# `fcg` — Fast Code Graph

**Sub-millisecond, zero-copy `mmap` code graph + universal trigram & BM25 indexer + MCP `stdio` server for AI coding agents.**

[![CI](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml)
[![Release](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.90+](https://img.shields.io/badge/Rust-1.90%2B-orange.svg)](https://www.rust-lang.org)

**`0.13 ms`** warm impact · **`0.61 ms`** symbol slice · **`3.52 ms`** MCP startup · **`685 tok`** 5-tool schema · **`14`** AI agents · **`100%`** non-binary coverage

</div>

---

AI coding agents burn tens of thousands of tokens grepping, reading entire files, and missing cross-boundary callers across frontend/backend stacks. **`fcg`** replaces bloated SQLite code-graph databases and full-file reads with a single-binary, lock-free Rust engine that indexes **100% of non-binary tracked files** (code, configs, docs, CI workflows), stays live with an OS file watcher, and cuts agent token consumption by **88–97%**.

## Quick Start (30 Seconds)

### 1. Install `fcg`

**Homebrew (macOS & Linux):**
```bash
brew install TechDev009/tap/fcg
```

**Cargo (macOS, Linux, Windows):**
```bash
cargo install fcg-cli
```

**Prebuilt Release Binaries (macOS Apple Silicon/Intel, Linux x86_64/ARM64, Windows x86_64):**
Download the archive for your platform from [GitHub Releases](https://github.com/TechDev009/fast-code-graph/releases) and verify against `SHA256SUMS.txt`, or inspect and run the bundled installer scripts locally ([`install.sh`](install.sh) for macOS/Linux, [`install.ps1`](install.ps1) for Windows PowerShell).

**From Source (Rust 1.90+):**
```bash
git clone https://github.com/TechDev009/fast-code-graph.git
cd fast-code-graph
cargo build --release
# Binary is at ./target/release/fcg
```

### 2. Wire Up Your AI Coding Agents (One Command)

```bash
# Auto-detect and configure all installed AI coding agents:
fcg install --all

# Or target specific agents:
fcg install claude cursor windsurf gemini
```

`fcg install` automatically:
1. Registers the `fcg` MCP server in each agent's config file (macOS, Linux, and Windows paths).
2. Enables **read-only auto-approval** (`mcp__fcg__*`, `"trust": true`, `"autoApprove"`, `"alwaysAllow"`) so agents never prompt on every lookup.
3. Appends a compact, marker-delimited steering rule (`CLAUDE.md`, `.cursor/rules/fcg.mdc`, `GEMINI.md`, `AGENTS.md`, `.github/copilot-instructions.md`, etc.) teaching the agent to prefer `fcg_find` -> `fcg_impact` -> `fcg_slice` over full-file reads. Pass `--no-rules` to skip steering rules, or `fcg uninstall <agent>` to cleanly revert all changes.

### 3. Pre-Index (Optional — `fcg mcp` Also Indexes Automatically in Background)

```bash
cd /path/to/your/repo
fcg index .
```

---

## Why `fcg`?

- **Zero-copy `mmap` indexes (`FCGCSR03` / `FCGTRIG2` / `FCGBM251`):** Graph adjacency, Roaring-bitmap trigrams, and identifier-split BM25 postings are memory-mapped directly from disk with zero deserialization overhead (`0.13 ms` impact, `0.61 ms` symbol slice). Corrupt or truncated files fail safely and auto-rebuild.
- **3.52 ms MCP startup + non-blocking cold indexing + live OS file watcher:** Opening an unindexed repo in `fcg mcp` spawns a background `fcg-initial-index` thread so editor MCP `initialize` never times out. Once running, a 250 ms debounced native OS file watcher (`FSEvents` / `inotify` / `ReadDirectoryChangesW`) keeps the index fresh on save and across git branch switches (`.git/HEAD`, `.git/refs`).
- **Automatic monorepo & subdirectory root detection:** Running `fcg` from any nested directory walks upward to the nearest `.fcg.toml` (explicit sub-package override) or `.git` (standard repo or linked `git worktree`), falling back to the target folder for non-git directories.
- **Lock-free multi-worktree `blake3` CAS:** Every `git worktree` gets its own isolated `manifest.bin`, `graph.csr`, `trigram.idx`, and `bm25.idx` while sharing one sharded `blake3` Content-Addressed Storage (`cas/`) directory under `<git-common-dir>/fcg/`. Concurrent agents on different branches never lock each other out or leak cross-branch symbols.
- **Cross-boundary polyglot call graph + 100% file coverage:** Links frontend calls directly to backend handlers across Tauri, Next.js App Router, Express/Fastify/Hono, Axum/Actix, FastAPI/Flask, Django, Go Gin/Chi/Echo, and Rails—while indexing `.toml`, `.json`, `.md`, and `.yml` (`4/4` non-code coverage).
- **Minimal 5-tool / 685-tok MCP surface + session span deduplication:** Avoids 30–65-tool schema bloat (~6,200–7,300 tokens). `fcg_slice` resolves bare `SymbolName`, `path#SymbolName`, or `path:start-end` directly, and replaces unchanged repeated spans within the same MCP session with a 1-line stub.
- **Hardened local-only security model:** Zero telemetry, zero network calls, read-only MCP annotations, FD-level TOCTOU path confinement blocking symlink/traversal escapes and `.gitignore`/`.env` secret reads, plus strict `git:<ref>` flag-injection validation.

---

## Agent Workflow (812 tok total vs. 2,569+ tok per file read)

```bash
# 1. Locate symbol across 4,690 files (4.52 ms · 96 tok)
$ fcg find withToolMeta --path .
# fcg_find query=withToolMeta total=3
1.00 | fn | packages/cli/src/mcp-tool-meta.ts:261 | function withToolMeta(tool: McpTool): McpTool
0.55 | text | packages/cli/src/mcp-exec.ts:54 | import { withToolMeta } from "./mcp-tool-meta.ts"
0.55 | text | packages/cli/src/mcp-exec.ts:779 | return [...catalogTools, ...legacyTools].map(withToolMeta)

# 2. Check ranked blast radius with test callers hidden by default (0.13 ms · 401 tok)
$ fcg impact withToolMeta --path .
# fcg_impact target=withToolMeta hops=2 hits=10
1 | 0.86 | IMPORTS | packages/cli/src/mcp-exec.ts:1-1411 | packages/cli/src/mcp-exec.ts
1 | 0.86 | CALLS   | packages/cli/src/mcp-exec.ts:197-780 | projectTools
2 | 0.49 | CALLS   | packages/cli/src/mcp-project-child.ts:68-124 | answerProjectRequest
...
# omitted: 0 (14 test callers hidden; pass includeTests=true)

# 3. Read only the exact symbol body instead of the 2,569-tok file (0.61 ms · 315 tok — 87.7% smaller)
$ fcg slice withToolMeta --repo .
--- packages/cli/src/mcp-tool-meta.ts:259-279 ---
 259 | /** `tool` with its annotations and field descriptions from {@link PROJECT_TOOL_META}. ... */
 261 | export function withToolMeta(tool: McpTool): McpTool {
 ...
```

---

## Head-to-Head Benchmarks

Measured on a real **4,690-file** polyglot TypeScript/Rust/TOML/JSON/Markdown/YAML monorepo (`nifra`), targeting symbol `withToolMeta` (`packages/cli/src/mcp-tool-meta.ts`, `2,569` tokens full file). Query latencies are medians of 5 warm MCP `tools/call` round-trips; token counts use `ceil(utf8_bytes / 4)`.

Reproduce anytime with [`bench/head_to_head.py`](bench/head_to_head.py) (full raw output in [`bench/head_to_head.json`](bench/head_to_head.json) and [`bench/HEAD_TO_HEAD.md`](bench/HEAD_TO_HEAD.md)), or run `fcg bench <PATH> --symbol <NAME>` on your own repository:

| Tool | Cold Index | Warm Re-index | Disk Size | MCP Init | Tools / Schema Tok | Find (`withToolMeta`) | Callers / Impact | Slice (`withToolMeta`) | Non-Code (`.toml/.json/.md/.yml`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **`fcg`** | 2,165.82 ms | **127.88 ms** | 59.93 MB | **3.52 ms** | 5 / 685 tok | 4.52 ms / 96 tok | 0.13 ms / 401 tok | **0.61 ms / 315 tok** | **4/4** |
| **`leangraph`** | 1,239.25 ms | 346.25 ms | 49.60 MB | 6.54 ms | 2 / 285 tok | 0.24 ms / 920 tok | 0.06 ms / 275 tok | 0.06 ms / 275 tok | 0/4 |
| **`narsil-mcp`** | 3,250.86 ms | 10.66 ms | 21.27 MB | 10.66 ms | 65 / 7,282 tok | — | 0.21 ms / 105 tok | — | 1/4 |
| **`code-review-graph`** | — *(pre-existing DB)* | 3,921.96 ms | 721.90 MB | 1,982.15 ms | 30 / 7,179 tok | 9.21 ms / 207 tok | 7.73 ms / 85 tok | Timeout (>30 s) | 0/4 |
| **`canopy`** | Timeout (>180 s) | — | 353.45 MB | 31.92 ms | 36 / 6,267 tok | Timeout (>30 s) | Timeout (>30 s) | Timeout (>30 s) | 0/4 |
| **`CodeGraphContext` (`cgc`)** | Timeout (>180 s) | — | 0.04 MB | 522.55 ms | 29 / 3,728 tok | 3.71 ms / 65 tok *(empty)* | 1.87 ms / 102 tok *(empty)* | No slice tool | 0/4 |
| **`codegraph`** | Failed *(Node 26 error)* | — | — | 284.83 ms | 1 / 495 tok | Index failed | Index failed | Index failed | 0/4 |

---

## Supported AI Coding Agents (14)

`fcg install` auto-detects and configures **14 AI coding agents** across macOS, Linux, and Windows:

| Target (`fcg install <target>`) | Agent / Editor | Read-Only Auto-Allow | Steering Rules File |
| :--- | :--- | :---: | :--- |
| `claude` | Claude Code | `mcp__fcg__*` | `~/.claude/CLAUDE.md` |
| `claude-desktop` | Claude Desktop | — | — |
| `cursor` | Cursor | — | `.cursor/rules/fcg.mdc` |
| `windsurf` | Windsurf | — | `~/.codeium/windsurf/memories/global_rules.md` |
| `gemini` | Gemini CLI | `"trust": true` | `~/.gemini/GEMINI.md` |
| `codex` | OpenAI Codex CLI | — | `~/.codex/AGENTS.md` |
| `copilot` / `vscode` | VS Code / GitHub Copilot | — | `.github/copilot-instructions.md` |
| `opencode` | OpenCode | — | `~/.config/opencode/AGENTS.md` |
| `zed` | Zed Editor | — | — |
| `cline` | Cline | `"autoApprove"` | — |
| `roo` | Roo Code | `"alwaysAllow"` | — |
| `continue` | Continue.dev | — | — |
| `kiro` | Kiro | `"autoApprove"` | — |
| `amp` | Amp | — | `~/.config/amp/AGENTS.md` |

Manual MCP config (if you prefer configuring by hand):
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

---

## Architecture

```mermaid
flowchart TB
    Root["Auto Root Detect (.fcg.toml / .git / worktree)"] --> W1
    Root --> W2

    subgraph Worktrees["Concurrent Git Worktrees (Zero Lock Contention)"]
        W1["Agent 1 Worktree (main)<br/>manifest.bin · graph.csr<br/>trigram.idx · bm25.idx"]
        W2["Agent 2 Worktree (feat/x)<br/>manifest.bin · graph.csr<br/>trigram.idx · bm25.idx"]
    end

    CAS["Shared Sharded blake3 CAS<br/>&lt;git-common-dir&gt;/fcg/cas/"]
    W1 -- "blake3 hash lookup / store" --> CAS
    W2 -- "blake3 hash lookup / store" --> CAS

    Watch["Debounced OS File Watcher (notify)<br/>+ Non-Blocking Cold Background Sync"] -. "live sync" .-> W1
    W1 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP1["fcg mcp (5 tools · 685 tok)"]
    W2 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP2["fcg mcp (5 tools · 685 tok)"]
```

---

## Languages & Cross-Boundary Bridges

- **Full Tree-sitter AST (14):** TypeScript, TSX, JavaScript/JSX, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, plus Svelte & Vue SFC `<script>` blocks.
- **Structured Extractors (4):** Markdown (headings), JSON, TOML, YAML (top-level keys).
- **Universal Fallback + Trigram & BM25 Search:** Swift, Kotlin, Dart, Zig, Scala, Elixir, Lua, Perl, R, SQL, Solidity, Haskell, OCaml, Clojure, PowerShell, Julia, Terraform/HCL, Protobuf, GraphQL, Nix, and **all other non-binary text files**.
- **Cross-Boundary Bridges (Automatic Call Edges):**
  - **Tauri:** `invoke("cmd")`, `tauri-specta` (`commands.cmd(...)`), and `emit("event")` <-> `listen("event")` linked directly to `#[tauri::command]` Rust handlers
  - **Next.js App Router:** `fetch("/api/...")` linked to `app/api/**/route.{ts,js}` (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`)
  - **Nifra:** Typed server routes (`server().get("/users/:id", ...)`) <-> zero-codegen typed client (`api.users({ id }).get()`), `defineAgentCapability({ name, execute })`, and `live("key")` <-> `publish("key")`
  - **Node / TS HTTP:** Express, Fastify, Hono, and **NestJS** (`@Controller` + `@Get`/`@Post`/`@Put`/`@Patch`/`@Delete`/`@All`)
  - **RPC & Schemas:** **GraphQL** (`.graphql`/`.gql` `Query`/`Mutation`/`Subscription` + TS/JS resolvers), **tRPC** (`*Procedure` + `trpc.*.useQuery`/`useMutation`/`.mutate`/`.query`), and **gRPC / Protobuf** (`.proto` `service` / `rpc`)
  - **Rust HTTP:** Axum & Actix route macros and `.route("/...", get(handler))`
  - **Python HTTP:** FastAPI, Flask (`@app.get`, `@router.post`), and Django (`path(...)`, `re_path(...)`, `url(...)`)
  - **Go HTTP:** Gin, Chi, and Echo (`r.GET("/...", handler)`)
  - **Java / PHP / Ruby HTTP:** **Spring Boot** (`@RequestMapping` + `@GetMapping`/`@PostMapping`/etc.), **Laravel** (`Route::get(..., [Ctrl::class, 'action'])` / `'Ctrl@action'`), and **Rails** (`config/routes.rb`)

---

## Standalone Editor Extension (VS Code / Cursor / Windsurf)

Alongside MCP integration across 14 agents, [`editors/vscode/`](editors/vscode/) provides a zero-runtime-dependency VS Code extension (compatible with Cursor and Windsurf) with:
- Automatic `vscode.lm.registerMcpServerDefinitionProvider` wiring for `fcg mcp`
- Live Status Bar index health indicator (`fcg status --json`)
- Command Palette commands: **FCG: Find Symbol or Text**, **FCG: Impact Analysis**, **FCG: Re-index Workspace**, and **FCG: Run Doctor**

---

## 5-Tool MCP Reference

All 5 tools advertise MCP `readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, and enforce hard token budgets (`maxTokens`).

| Tool | Purpose | Key Parameters | Default Budget |
| --- | --- | --- | ---: |
| `fcg_find` | Hybrid O(log N) symbol + BM25 + trigram full-text search across all indexed files | `query`, `kind` (`all\|symbol\|file\|text`), `pathPrefix`, `maxTokens`, `json` | 1,200 tok |
| `fcg_outline` | Compact file skeletons (signatures & line ranges, no bodies) for 1–10 files | `paths`, `depth` (`1\|2`), `maxTokens`, `json` | 1,500 tok |
| `fcg_impact` | Ranked blast radius (callers/callees/importers) for symbol, file, or `git:<ref>` | `target`, `direction` (`callers\|callees\|both`), `hops` (1–4), `includeTests`, `maxTokens`, `json` | 1,200 tok |
| `fcg_slice` | Exact line-span reader (`path:start-end`, `path:line`, `path#Symbol`, or `Symbol`) with session dedup | `spans` (1–8), `contextLines` (0–10), `maxTokens`, `json` | 1,600 tok |
| `fcg_status` | Worktree ID, shared CAS path, indexed file count, and per-index disk usage | `json` | — |

---

## CLI Reference

```bash
fcg index [PATH]                                 # Build or incrementally sync CAS + mmap CSR/trigram/BM25 (alias: `fcg sync`)
fcg init [PATH] [--force] [--no-index]           # Scaffold `.fcg.toml` + `.fcgignore` and build initial index
fcg watch [PATH]                                 # Foreground OS file watcher with live incremental sync logs
fcg ui [PATH] [--target SYM] [--hops 2] [--open] # Export self-contained interactive HTML5 Canvas graph explorer
fcg update [--check] [--method auto|brew|cargo]  # Check for or install `fcg` updates (alias: `fcg upgrade`)
fcg status [PATH]                                # Worktree ID, CAS path, indexed file count, disk MB
fcg clean [PATH] [--all-cas]                     # Remove worktree index files (and optionally shared CAS)
fcg doctor [PATH]                                # Diagnose repo root, index health, config, and 14 AI agents
fcg find <QUERY> --path [PATH]                   # Hybrid symbol + filename + trigram/BM25 search
fcg outline <FILE...> --repo [PATH]              # Compact signatures + line ranges (no bodies)
fcg impact <TARGET> --path [PATH]                # Ranked callers/callees for symbol, file, or git:HEAD
fcg slice <SPAN...> --repo [PATH]                # Exact line/symbol reader (FD-confined to indexed repo)
fcg bench [PATH] --symbol <NAME>                 # Reproducible latency, disk, and token benchmark
fcg mcp [PATH]                                   # Start pure-Rust MCP stdio server (+ live watcher)
fcg install [TARGETS...] [--all] [--list] [--no-rules]  # Configure MCP, auto-allow & steering rules for 14 agents
fcg uninstall [TARGETS...] [--all]               # Cleanly remove MCP config, auto-allow & steering rules
```

---

## Configuration (`.fcg.toml` & `.fcgignore`)

`fcg` respects `.gitignore` automatically. For project-specific overrides:

### `.fcgignore` (Gitignore Syntax + `!negation`)
Drop a `.fcgignore` at the repo root to exclude noisy directories or **re-include** gitignored paths with `!`:
```gitignore
# Skip large generated fixtures
tests/fixtures/huge-dump.json

# Force-index a gitignored local directory
!customer/
```

### `.fcg.toml` (Project Config & Monorepo Package Scoping)
Drop an optional `.fcg.toml` in your repo root (or inside a monorepo sub-package to scope `fcg` to that package):
```toml
[exclude]
# Additive rules — append without wiping built-in defaults (node_modules, target, dist, etc.)
extra_global_exclude = ["**/vendor/**", "**/generated/**"]
extra_ast_exclude = ["**/*.min.js", "**/*.d.ts"]

[include]
force_include = [".github/**", ".env.example"]
```

---

## Security & Architecture Docs

- [v0.2 Design: Zero-Copy `mmap` Indexes, Identifier-Split BM25 & Symbol Slicing](docs/v0.2-mmap-bm25-design.md)
- [ADR-0001: Architecture, CAS Worktree Engine & MCP Distribution](docs/adr-0001-architecture-and-cas-worktree-engine.md)
- [ADR-0002: Tree-sitter Extraction & Cross-File Edge Resolution](docs/adr-0002-tree-sitter-extraction-and-edge-resolution.md)
- [Execution Plan](docs/execution-plan.md)
- [Security Policy](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md)

## License

[MIT](LICENSE)
