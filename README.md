<div align="center">

<img src="docs/assets/hero-banner.svg" alt="fcg — Fast Code Graph" width="100%" />

<h1>fcg</h1>

<p><strong>Zero-copy <code>mmap</code> code graph, 17-language LSP bridge, and syntax-gated symbolic edits for AI coding agents.</strong></p>

<p>
  <a href="https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml">CI</a> &nbsp;&middot;&nbsp;
  <a href="https://github.com/TechDev009/fast-code-graph/releases">Releases</a> &nbsp;&middot;&nbsp;
  <a href="Cargo.toml">Rust 1.91+</a> &nbsp;&middot;&nbsp;
  <a href="LICENSE">MIT License</a>
</p>

<p>
  <a href="#quick-start">Quick Start</a> &nbsp;&middot;&nbsp;
  <a href="#benchmarks">Benchmarks</a> &nbsp;&middot;&nbsp;
  <a href="#workflows">Workflows</a> &nbsp;&middot;&nbsp;
  <a href="#architecture">Architecture</a> &nbsp;&middot;&nbsp;
  <a href="#capabilities">Capabilities</a> &nbsp;&middot;&nbsp;
  <a href="#cli--mcp-reference">CLI &amp; MCP</a>
</p>

</div>

---

AI coding agents waste tens of thousands of tokens grepping noisy strings, reading full files, and looping on verbose build stderr. **`fcg`** is a single-binary Rust engine that memory-maps your repository directly from disk—providing sub-millisecond blast-radius graphs, exact symbol slices, opt-in native LSP diagnostics across 17 languages, and atomic symbolic edits with zero external databases.

| Context Token Reduction | Warm Impact Latency | vs. Serena MCP (4-Step Loop) | Default MCP Schema |
| :---: | :---: | :---: | :---: |
| **-96.1%** (147k &rarr; 5.7k tok) | **0.13 ms** (4,690 files) | **430&times; faster** (42.5 ms vs 18.3 s) | **6 tools / 959 tok** |

<p align="center">
  <img src="docs/assets/workflow-compare.svg" alt="Workflow comparison: without fcg vs with fcg" width="100%" />
</p>

---

## Quick Start

```bash
# 1. Install
brew install TechDev009/tap/fcg

# 2. Configure installed AI coding agents (MCP + steering rules)
fcg install --all
```

Once configured, `fcg mcp` starts in **~5 ms**, indexes in the background without blocking startup, and stays fresh on every file save and `git checkout`. Steering rules automatically teach your agent to index repos without an index and to use the **LSP-first error fix loop** instead of verbose full builds.

<details>
<summary>Alternative installation methods (Cargo, Prebuilt Binaries, Source, Uninstall)</summary>

**Cargo (macOS, Linux, Windows):**
```bash
cargo install fcg-cli --locked
```

**Prebuilt Release Binaries:**
Download the archive for macOS (Apple Silicon / Intel), Linux (`x86_64` / `aarch64`), or Windows (`x86_64`) from [GitHub Releases](https://github.com/TechDev009/fast-code-graph/releases) and verify against `SHA256SUMS.txt`, or inspect and run [`install.sh`](install.sh) / [`install.ps1`](install.ps1).

**From Source (Rust 1.91+):**
```bash
git clone https://github.com/TechDev009/fast-code-graph.git
cd fast-code-graph
cargo build --release
```

**Scoped setup & cleanup:**
```bash
fcg install claude cursor windsurf gemini   # Configure selected agents
fcg install --all --no-rules                # MCP config only (skip steering rules)
fcg uninstall --all                         # Cleanly revert all config & rule edits
fcg update --check                          # Check for newer releases
```

</details>

---

## Workflows

### 1. Find &rarr; Impact &rarr; Slice

Locate a symbol, inspect its ranked blast radius, and slice only the exact body (`812 tok` total vs. `2,569+ tok` for a full file read):

```bash
# Locate symbol across 4,690 files (0.08 ms p50 · 96 tok)
$ fcg find withToolMeta --path .
1.00 | fn   | packages/cli/src/mcp-tool-meta.ts:261 | function withToolMeta(tool: McpTool): McpTool
0.55 | text | packages/cli/src/mcp-exec.ts:54       | import { withToolMeta } from "./mcp-tool-meta.ts"

# Ranked blast radius — test callers hidden by default (0.13 ms · 401 tok)
$ fcg impact withToolMeta --path .
1 | 0.86 | IMPORTS | packages/cli/src/mcp-exec.ts:1-1411             | packages/cli/src/mcp-exec.ts
1 | 0.86 | CALLS   | packages/cli/src/mcp-exec.ts:197-780            | projectTools
2 | 0.49 | CALLS   | packages/cli/src/mcp-project-child.ts:68-124    | answerProjectRequest
# omitted: 0 (14 test callers hidden; pass includeTests=true)

# Exact symbol body (0.61 ms · 315 tok — 87.7% smaller than full file)
$ fcg slice withToolMeta --repo .
```

### 2. LSP-First Error Fix Loop

Fix compiler and type errors directly against native language servers without flooding context with `cargo check`, `tsc`, `go build`, or `pytest` logs:

```bash
# 1. Pull structured errors on the edited file
$ fcg lsp diagnostics src/billing.ts --severity error

# 2. Inspect exact type/definition at line:col
$ fcg lsp hover src/billing.ts --line 42 --col 14
$ fcg lsp definition src/billing.ts --line 42 --col 14

# 3. Apply syntax-gated patch and confirm zero remaining errors
$ fcg edit replace src/billing.ts#chargeCard --body-file fix.ts --check --apply
$ fcg lsp diagnostics src/billing.ts --severity error
```

### 3. Atomic Symbolic Edits & Cross-File Rename

Edits are preview-only by default. Pass `--apply` to commit atomically with Tree-sitter syntax validation and automatic rollback on failure:

```bash
# Single symbol replacement
fcg edit replace crates/core/src/auth.rs#verify_token --body-file new.rs --check --apply

# All-or-nothing multi-file transaction
fcg edit --batch refactor.json --check --apply

# Compiler-verified cross-file rename
fcg lsp rename src/auth.ts --line 18 --col 10 --new-name validateSession --apply
```

### 4. Interactive Offline Graph Explorer

```bash
fcg ui . --open                                 # Repository hubs
fcg ui . --target withToolMeta --hops 2 --open  # 2-hop blast radius
```

[Launch demo video (39 s, 1080p MP4)](docs/assets/fcg-launch-demo.mp4)

---

## Benchmarks

<p align="center">
  <img src="docs/assets/benchmark-charts.svg" alt="Benchmark charts: token savings, disk usage, and MCP schema overhead" width="100%" />
</p>

### Summary

| Benchmark | Repository | Baseline / Competitor | `fcg` | Delta |
| :--- | :--- | ---: | ---: | :--- |
| **12-Task Retrieval Eval** | `fast-code-graph` | 147,067 tok (12/12) | **5,736 tok (12/12)** | **-96.1% tokens** |
| **Codex CLI (`effort=medium`)** | `vitejs/vite` (3,046 files) | 611,518 tok &middot; 2/3 pass &middot; 47.0 s | **372,208 tok &middot; 3/3 pass &middot; 30.9 s** | **-39.1% tok &middot; -34.3% time** |
| **Codex CLI (`effort=low`)** | `vitejs/vite` (3,046 files) | 703,424 tok &middot; 3/6 pass &middot; 22.0 s | **593,640 tok &middot; 5/6 pass &middot; 13.9 s** | **-15.6% tok &middot; -37.0% time** |
| **vs. Serena MCP (4-step loop)** | `fast-code-graph` (Rust) | 18,275 ms &middot; 11,359 tok | **42.5 ms &middot; 2,573 tok** | **430&times; faster &middot; -77.3% tok** |
| **vs. 6 MCP Competitors** | `nifra` (4,690 files) | 30–65 tools &middot; 3.7k–7.3k schema tok | **6 tools &middot; 959 schema tok &middot; 59.9 MB** | **0.13 ms impact &middot; 4/4 non-code** |

<details>
<summary>Head-to-head vs. 6 MCP servers (<code>bench/head_to_head.py</code>)</summary>

Warm medians of 5 MCP `tools/call` round-trips on `nifra` (4,690 files; symbol `withToolMeta`, full file `2,569` tok). Raw data: [`bench/HEAD_TO_HEAD.md`](bench/HEAD_TO_HEAD.md).

| Tool | Cold Index | Warm Sync | Disk Size | MCP Init | Tools / Schema Tok | Find | Callers / Impact | Slice | Non-Code |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **`fcg`** | 2,165.8 ms | **127.9 ms** | **59.9 MB** | **3.52 ms** | **6 / 959 tok** | 4.52 ms / 96 tok | **0.13 ms** / 401 tok | **0.61 ms / 315 tok** | **4/4** |
| `leangraph` | 1,239.3 ms | 346.3 ms | 49.6 MB | 6.54 ms | 2 / 285 tok | 0.24 ms / 920 tok | 0.06 ms / 275 tok | 0.06 ms / 275 tok | 0/4 |
| `narsil-mcp` | 3,250.9 ms | 10.7 ms | 21.3 MB | 10.66 ms | 65 / 7,282 tok | — | 0.21 ms / 105 tok | — | 1/4 |
| `code-review-graph` | *(pre-built)* | 3,922.0 ms | 721.9 MB | 1,982.2 ms | 30 / 7,179 tok | 9.21 ms / 207 tok | 7.73 ms / 85 tok | Timeout (>30 s) | 0/4 |
| `canopy` | Timeout (>180 s) | — | 353.5 MB | 31.92 ms | 36 / 6,267 tok | Timeout | Timeout | Timeout | 0/4 |
| `CodeGraphContext` | Timeout (>180 s) | — | 0.04 MB | 522.55 ms | 29 / 3,728 tok | 3.71 ms *(empty)* | 1.87 ms *(empty)* | No slice tool | 0/4 |
| `codegraph` | Failed | — | — | 284.83 ms | 1 / 495 tok | Failed | Failed | Failed | 0/4 |

</details>

<details>
<summary>Head-to-head vs. Serena MCP (<code>scripts/bench_vs_serena.py</code>)</summary>

| Metric | `fcg` MCP | Serena MCP | Advantage |
| :--- | ---: | ---: | :--- |
| MCP Init Latency | **4.74 ms** | 797.68 ms | **168&times; faster** |
| Exposed Tools | **6** | 29 | **4.8&times; fewer** |
| Schema Tokens / Turn | **1,198** | 9,870 | **8.2&times; smaller** |
| File Overview Latency | **35.91 ms** | 11,822.06 ms | **329&times; faster** |
| Symbol + Body Latency | **1.78 ms** | 5.42 ms | **3.0&times; faster** |
| Callers / Refs Latency | **0.10 ms** | 5,650.22 ms | **56,502&times; faster** |
| Callers / Refs Tokens | **124** | 258 | **2.1&times; smaller** |

</details>

<details>
<summary>12-task retrieval breakdown (<code>bench/agent_eval.py</code>)</summary>

| Task | Category | Baseline Tok | `fcg` Tok | Savings | Baseline ms | `fcg` ms | Recall |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `T01_root_detection` | exact_symbol | 20,182 | **961** | 95.2% | 22.7 | 19.8 | 100% / 100% |
| `T02_confined_read` | security_impact | 13,238 | **420** | 96.8% | 23.6 | 18.9 | 100% / 100% |
| `T03_git_ref_validation` | security_audit | 13,238 | **192** | 98.5% | 25.0 | 23.4 | 100% / 100% |
| `T04_rpc_line_cap` | security_audit | 7,186 | **474** | 93.4% | 26.0 | 24.5 | 100% / 100% |
| `T05_reexport_resolution` | blast_radius | 14,107 | **394** | 97.2% | 25.4 | 23.7 | 100% / 100% |
| `T06_budget_writer` | blast_radius | 15,855 | **464** | 97.1% | 24.3 | 22.4 | 100% / 100% |
| `T07_nextjs_bridge` | framework_bridge | 16,269 | **123** | 99.2% | 24.1 | 21.1 | 100% / 100% |
| `T08_nifra_bridge` | framework_bridge | 15,937 | **1,296** | 91.9% | 22.3 | 10.6 | 100% / 100% |
| `T09_laravel_bridge` | framework_bridge | 14,657 | **651** | 95.6% | 22.5 | 10.2 | 100% / 100% |
| `T10_type_dispatch` | type_dispatch | 7,756 | **425** | 94.5% | 21.3 | 10.7 | 100% / 100% |
| `T11_noncode_cargo` | non_code | 4,147 | **198** | 95.2% | 26.1 | 11.8 | 100% / 100% |
| `T12_noncode_vscode` | non_code | 4,495 | **138** | 96.9% | 23.2 | 10.2 | 100% / 100% |

</details>

<details>
<summary>Codex CLI end-to-end eval on <code>vitejs/vite</code> (<code>bench/vite_medium/AGENT_EVAL.md</code>)</summary>

| Task | Baseline Tok | `fcg` Tok | CodeGraph Tok | Savings vs Base | Recall (`Base / fcg / CG`) |
| :--- | ---: | ---: | ---: | ---: | :---: |
| `V01_ssr_transform_blast_radius` | 184,193 | **156,822** | 218,548 | **14.9%** | 60% / **100%** / 40% |
| `V02_static_affected_tests` | 206,062 | **52,017** | 105,211 | **74.8%** | 100% / **100%** / 0% |
| `V04_merge_config_impact` | 221,263 | **163,369** | 167,823 | **26.2%** | 100% / **100%** / 100% |

</details>

---

## Capabilities

| Capability | Description |
| :--- | :--- |
| **Zero-Copy `mmap` Indexes** | CSR call graph (`FCGCSR03`), Roaring-bitmap trigrams (`FCGTRIG2`), and identifier-split BM25 (`FCGBM251`) map directly from disk with zero deserialization. Corrupt or outdated files fail safely and auto-rebuild. |
| **Lock-Free Multi-Worktree CAS** | Each `git worktree` writes isolated index files while sharing one sharded `blake3` Content-Addressed Store under `<git-common-dir>/fcg/cas/`. Run parallel agents on separate branches with zero lock contention. |
| **Static Dispatch + Opt-In LSP** | Resolves `svc.process()` statically across `implements`/`extends`/`impl Trait` hierarchies with zero startup cost. When exact compiler diagnostics, hover types, references, or renames are needed, `fcg lsp` bridges native servers across 17 languages. |
| **Syntax-Gated Symbolic Edits** | Replace, insert, delete, and rename symbols atomically by `path#Symbol` with Tree-sitter syntax validation (`--check`), multi-file `--batch` plans, and automatic rollback on failure. |
| **Cross-Boundary Polyglot Bridges** | Links frontend `fetch`/RPC/event calls directly to backend handlers across Tauri, Next.js, Nifra, Express/Fastify/Hono, NestJS, GraphQL, tRPC, gRPC/Protobuf, Axum/Actix, FastAPI/Flask/Django, Gin/Chi/Echo, Spring Boot, Laravel, and Rails. |
| **Hardened Local-Only Security** | Zero telemetry, zero network calls, read-only default MCP annotations, FD-level TOCTOU path confinement blocking symlink/traversal escapes and secrets, bounded 4 MiB JSON-RPC frames, and strict `git:<ref>` validation. |

---

## Architecture

```mermaid
flowchart TB
    Root["Auto Root Detect (.fcg.toml / .git / worktree)"] --> W1
    Root --> W2

    subgraph Worktrees["Concurrent Git Worktrees (Zero Lock Contention)"]
        W1["Worktree 1 (main)<br/>manifest.bin · graph.csr<br/>trigram.idx · bm25.idx"]
        W2["Worktree 2 (feat/x)<br/>manifest.bin · graph.csr<br/>trigram.idx · bm25.idx"]
    end

    CAS["Shared Sharded blake3 CAS<br/>&lt;git-common-dir&gt;/fcg/cas/"]
    W1 -- "blake3 lookup / store" --> CAS
    W2 -- "blake3 lookup / store" --> CAS

    Watch["OS File Watcher (notify)<br/>+ Non-Blocking Cold Sync"] -. "live sync" .-> W1
    W1 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP1["fcg mcp (6 tools · 959 tok)"]
    W2 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP2["fcg mcp (6 tools · 959 tok)"]
```

---

## Supported Agents & Languages

### 14 AI Coding Agents

`fcg install --all` configures MCP and marker-delimited steering rules across macOS, Linux, and Windows. `fcg install` never pre-approves tools; reinstalling removes legacy auto-approvals written by earlier versions.

| Target | Agent / Editor | Steering Rules |
| :--- | :--- | :--- |
| `claude` | Claude Code | `~/.claude/CLAUDE.md` |
| `claude-desktop` | Claude Desktop | — |
| `cursor` | Cursor | `.cursor/rules/fcg.mdc` |
| `windsurf` | Windsurf | `~/.codeium/windsurf/memories/global_rules.md` |
| `gemini` | Gemini CLI | `~/.gemini/GEMINI.md` |
| `codex` | OpenAI Codex CLI | `~/.codex/AGENTS.md` |
| `copilot` / `vscode` | VS Code / GitHub Copilot | `.github/copilot-instructions.md` |
| `opencode` | OpenCode | `~/.config/opencode/AGENTS.md` |
| `zed` | Zed Editor | — |
| `cline` | Cline | — |
| `roo` | Roo Code | — |
| `continue` | Continue.dev | — |
| `kiro` | Kiro | — |
| `amp` | Amp | `~/.config/amp/AGENTS.md` |

The standalone VS Code / Cursor / Windsurf extension in [`editors/vscode/`](editors/vscode/) provides native `vscode.lm.registerMcpServerDefinitionProvider` registration, a live Status Bar health indicator, and Command Palette commands.

### 17 AST & Opt-In `fcg lsp` Languages

- **Full Tree-sitter AST & `fcg lsp` (17):** TypeScript, TSX, JavaScript/JSX, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, Kotlin, Swift, Zig, HTML, and CSS (plus Svelte & Vue SFC `<script>` blocks; custom LSP servers configurable via `~/.config/fcg/lsp.toml`).
- **Structured Config & Docs (4):** Markdown (headings), JSON, TOML, YAML (nested dotted keys).
- **Universal Trigram + BM25:** Swift, Kotlin, Dart, Zig, Scala, Elixir, SQL, Solidity, Terraform/HCL, Protobuf, GraphQL, Nix, and 100% of non-binary files.

---

## CLI & MCP Reference

### Default MCP Tools (6 tools &middot; 959 tok)

| Tool | Purpose | Key Parameters | Default Budget |
| :--- | :--- | :--- | ---: |
| `fcg_explore` | Single-call exploration: ranked entry points, session-deduped slices, and graph context | `query`, `pathPrefix`, `maxEntries`, `hops`, `includeTests`, `maxTokens`, `json` | 3,000 tok |
| `fcg_find` | Hybrid O(log N) symbol + BM25 + trigram full-text search | `query`, `kind`, `pathPrefix`, `maxTokens`, `json` | 1,200 tok |
| `fcg_outline` | Compact file skeletons (signatures & line ranges) for 1–10 files | `paths`, `depth`, `maxTokens`, `json` | 1,500 tok |
| `fcg_impact` | Ranked blast radius for symbol, file, or `git:<ref>` | `target`, `direction`, `hops`, `includeTests`, `bundle`, `maxTokens`, `json` | 1,200 tok |
| `fcg_slice` | Exact line/symbol reader (`path:start-end`, `path#Symbol`, `Symbol`) with session dedup | `spans`, `contextLines`, `maxTokens`, `json` | 1,600 tok |
| `fcg_status` | Worktree ID, CAS path, indexed file count, freshness, and disk usage | `json` | — |

Pass `--explore-only` to expose only `fcg_explore`. Pass `--allow-edits` to opt into write/LSP tools (`fcg_edit_symbol`, `fcg_lsp_rename`, `fcg_lsp_definition`, `fcg_lsp_diagnostics`).

<details>
<summary>Full CLI command reference</summary>

```bash
fcg index [PATH]                                 # Build or incrementally sync index (alias: `fcg sync`)
fcg init [PATH] [--force] [--no-index]           # Scaffold `.fcg.toml` + `.fcgignore` and index
fcg watch [PATH]                                 # Foreground OS file watcher with live sync logs
fcg ui [PATH] [--target SYM] [--hops 2] [--open] # Export interactive HTML5 Canvas graph explorer
fcg update [--check] [--method auto|brew|cargo]  # Check for or install updates (alias: `fcg upgrade`)
fcg status [PATH]                                # Worktree ID, CAS path, file count, disk MB
fcg stats [PATH]                                 # Language breakdown and graph health metrics
fcg clean [PATH] [--all-cas]                     # Remove worktree index files (and optional CAS)
fcg doctor [PATH]                                # Diagnose root, index health, config, and agents
fcg explore <QUERY> --path [PATH]                # Single-call exploration: entry points + slices + graph
fcg find <QUERY> --path [PATH] [--limit N]       # Hybrid symbol + filename + trigram/BM25 search
fcg refs <TARGET> --path [PATH]                  # Syntax-aware field/property read, write & decl sites
fcg conflicts [PATHS...] --path [PATH]           # Extract merge conflict hunks with line spans
fcg diff [PATHS...] [--ref GIT_REF]              # Git diff hunks annotated with enclosing symbols
fcg outline <FILE...> --repo [PATH]              # Compact signatures + line ranges
fcg impact <TARGET> --path [PATH] [--bundle]     # Ranked callers/callees for symbol, file, or git:HEAD
fcg trace <FROM> <TO> --path [PATH]              # Shortest cross-file/cross-bridge execution paths
fcg affected (<git:ref> | <PATHS...>) [--stdin]  # Direct and transitive affected test files
fcg review [GIT_REF] --path [PATH] [--markdown]  # PR/diff risk briefing
fcg dead --path [PATH] [--exported-only]         # Unused non-test symbols
fcg cycles --path [PATH] [--fail-on-cycle]       # Circular module import detection (Tarjan SCC)
fcg boundaries --path [PATH]                     # Layer boundary checks via `[[boundaries]]`
fcg workspace <sync|status|find|impact|trace|affected> # Multi-repo workspace graph
fcg slice <SPAN...> --repo [PATH]                # Exact line/symbol reader (FD-confined)
fcg edit <replace|insert|delete|batch> ...       # Syntax-gated atomic symbolic edits
fcg lsp <status|diagnostics|hover|definition|references|calls|symbols|rename>
fcg lsp serve [PATH]                              # Persistent JSON-RPC 2.0 stdio LSP broker
fcg bench [PATH] --symbol <NAME>                 # Reproducible latency, disk, and token benchmark
fcg mcp [PATH] [--explore-only] [--allow-edits]  # Start MCP stdio server (+ live watcher)
fcg install [TARGETS...] [--all] [--no-rules]    # Configure MCP & steering rules for 14 agents
fcg uninstall [TARGETS...] [--all]               # Cleanly remove MCP config & steering rules
```

</details>

<details>
<summary>Configuration (<code>.fcg.toml</code>, <code>.fcgignore</code>, <code>fcg.workspace.toml</code>)</summary>

`.fcgignore` supports gitignore syntax including `!negation`:
```gitignore
tests/fixtures/huge-dump.json
!customer/
```

`.fcg.toml` scopes monorepos, excludes/includes, synonyms, and architectural boundaries:
```toml
[exclude]
extra_global_exclude = ["**/vendor/**", "**/generated/**"]
extra_ast_exclude = ["**/*.min.js", "**/*.d.ts"]

[include]
force_include = [".github/**", ".env.example"]

[search]
enable_synonyms = true

[[boundaries]]
name = "ui-no-db"
from = ["src/ui/**"]
deny = ["src/db/**"]
```

Manual MCP config:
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

</details>

---

<details>
<summary><code>fcg lsp serve</code> JSON-RPC 2.0 stdio protocol</summary>

Newline-delimited JSON-RPC 2.0 over stdin/stdout (keeps language servers warm across calls; read-only for mutations):

| Method | Parameters |
| :--- | :--- |
| `initialize` | `{}` — returns `protocolVersion`, `serverInfo`, `capabilities.methods` |
| `lsp/status` | `{}` — detected servers, availability, and runtime state |
| `lsp/definition` | `{ "path", "line", "col", "limit"? }` |
| `lsp/references` | `{ "path", "line", "col", "includeDeclaration"?, "limit"? }` |
| `lsp/hover` | `{ "path", "line", "col" }` |
| `lsp/diagnostics` | `{ "path", "severity"?, "limit"? }` |
| `lsp/symbols` | `{ "path", "limit"? }` |
| `lsp/call_hierarchy` | `{ "path", "line", "col", "direction"?, "limit"? }` |
| `lsp/renamePreview` | `{ "path", "line", "col", "newName" }` *(always preview-only)* |
| `shutdown` / `exit` | `{}` |

</details>

## Documentation & Governance

- [v0.2 Design: Zero-Copy `mmap` Indexes, BM25 & Symbol Slicing](docs/v0.2-mmap-bm25-design.md)
- [ADR-0001: Architecture, CAS Worktree Engine & MCP Distribution](docs/adr-0001-architecture-and-cas-worktree-engine.md)
- [ADR-0002: Tree-sitter Extraction & Cross-File Edge Resolution](docs/adr-0002-tree-sitter-extraction-and-edge-resolution.md)
- [Security Policy](SECURITY.md) &middot; [Contributing](CONTRIBUTING.md) &middot; [Changelog](CHANGELOG.md) &middot; [MIT License](LICENSE)
