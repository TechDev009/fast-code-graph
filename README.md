<div align="center">

<img src="docs/assets/hero-banner.svg" alt="fcg — Fast Code Graph" width="100%" />

<h1><img src="docs/assets/fcg-icon.svg" alt="fcg icon" width="44" height="44" align="absmiddle" /> &nbsp;fcg</h1>

<p><strong>Zero-copy <code>mmap</code> code graph, 23 AST languages, 36-language LSP bridge, and atomic symbolic edits for AI coding agents.</strong></p>

<p>
  <a href="https://techdev009.github.io/fast-code-graph"><strong>&#127760; Website</strong></a> &nbsp;&middot;&nbsp;
  <a href="https://github.com/TechDev009/fast-code-graph/releases">Releases</a> &nbsp;&middot;&nbsp;
  <a href="https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml">CI</a> &nbsp;&middot;&nbsp;
  <a href="Cargo.toml">Rust 1.91+</a> &nbsp;&middot;&nbsp;
  <a href="LICENSE">MIT License</a>
</p>

<p>
  <a href="#quick-start">Quick Start</a> &nbsp;&middot;&nbsp;
  <a href="#benchmarks">Benchmarks</a> &nbsp;&middot;&nbsp;
  <a href="#competitor-comparison">vs. Competitors</a> &nbsp;&middot;&nbsp;
  <a href="#workflows">Workflows</a> &nbsp;&middot;&nbsp;
  <a href="#cli--mcp-reference">CLI &amp; MCP</a>
</p>

</div>

AI coding agents burn tens of thousands of tokens grepping raw text, reading full files, and looping on verbose build stderr. **`fcg`** is a single-binary Rust engine that memory-maps your repository directly from disk—delivering sub-millisecond blast-radius graphs, exact symbol slices, architecture analysis, notebook &amp; SFC extraction, opt-in native LSP intelligence across **36 languages**, and syntax-gated atomic edits with zero external databases.

| Context Token Reduction | Warm Impact Latency | vs. Serena MCP (4-Step Loop) | Default MCP Schema | Cold Index / Disk |
| :---: | :---: | :---: | :---: | :---: |
| **-96.1%** (147k &rarr; 5.7k tok) | **0.05 ms** (`fcg_impact`) | **212&times; init &middot; 52,115&times; refs** | **6 tools / 1,198 tok** | **127.2 ms / 4.43 MB** |

<p align="center">
  <img src="docs/assets/workflow-compare.svg" alt="Workflow comparison: without fcg vs with fcg" width="100%" />
</p>

## Quick Start

```bash
# 1. Install
brew install TechDev009/tap/fcg

# 2. Configure installed AI coding agents (MCP + steering rules)
fcg install --all
```

Once configured, `fcg mcp` initializes in **3.76 ms**, keeps indexes fresh on every file save and `git checkout`, and exposes only 6 compact default tools. Steering rules automatically teach your agent to navigate via the graph and use the **LSP-first error fix loop** instead of verbose full builds.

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

## What Makes `fcg` Different

- **Sub-millisecond zero-copy `mmap` indexes**: CSR call graph (`FCGCSR03`), Roaring-bitmap trigrams (`FCGTRIG2`), and identifier-split BM25 (`FCGBM251`) map directly from disk with zero deserialization overhead.
- **23 full Tree-sitter AST languages + 36 built-in LSP languages**: First-class AST parsing for TypeScript, TSX, JavaScript/JSX, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, Kotlin, Swift, Zig, HTML, CSS, **Scala**, **Elixir**, **Lua**, and **Haskell**—plus Svelte/Vue/**Astro** SFCs, **Jupyter (`.ipynb`)** code-cell extraction, SQL/Prisma/Protobuf/GraphQL/Terraform/Dockerfile/GitHub Actions, and 36 built-in LSP languages across 32 server groups.
- **Architecture & change-risk analysis built in**: `fcg hotspots` (git churn &times; graph fan-in + `--blame` ownership), `fcg communities` (deterministic label propagation), `fcg plan`, `fcg api-diff`, `fcg boundaries --check-edge`, `fcg ui --mermaid`, `fcg dead`, and `fcg cycles`.
- **Full compiler-backed LSP operations**: `diagnostics`, `hover`, `definition`, `references`, **`implementations`**, **`type_hierarchy`**, `call_hierarchy`, `symbols`, **`code_actions`**, **`formatting`**, and `rename`—with strict path confinement and bidi/control-char sanitization.
- **Lock-free multi-worktree CAS**: Separate `git worktree` checkouts share a single sharded `blake3` Content-Addressed Store under `<git-common-dir>/fcg/cas/` so parallel agents never contend on locks.
- **Hardened local-only security**: Zero telemetry, zero network calls, read-only default MCP annotations, FD-level TOCTOU path confinement, 4 MiB bounded JSON-RPC frames, forbidden env-var allowlisting for LSP servers, and strict `git:<ref>` validation.

## Workflows

### 1. Find &rarr; Impact &rarr; Slice (Sub-Millisecond Navigation)

```bash
# Locate symbol (0.07 ms median · 43 tok)
$ fcg find edit_batch --path .

# Ranked blast radius — test callers hidden by default (0.06 ms median · 124 tok)
$ fcg impact edit_batch --path .

# Exact symbol body (1.38 ms median · 24 tok)
$ fcg slice crates/fcg-core/src/edit/mod.rs#edit_batch --repo .

# File skeleton (0.09 ms median · 107 tok)
$ fcg outline crates/fcg-core/src/edit/mod.rs --repo .
```

### 2. Architecture, Risk & Design Planning

```bash
# High-risk files ranked by git churn × fan-in (48.01 ms · 165 tok)
$ fcg hotspots . --limit 10
$ fcg hotspots . --blame crates/fcg-core/src/edit/mod.rs

# Deterministic architectural communities (11.21 ms · 221 tok)
$ fcg communities .

# Design planning, API surface diff, boundary check, and Mermaid export
$ fcg plan "add rate limiter to billing webhook" --path .
$ fcg api-diff main..HEAD --path .
$ fcg boundaries --check-edge src/ui/app.ts src/db/pool.ts --path .
$ fcg ui . --mermaid --target edit_batch --hops 2
```

### 3. LSP-First Error Fix Loop (36 Languages)

```bash
# Pull structured errors on the edited file (no verbose full builds)
$ fcg lsp diagnostics src/billing.ts --severity error

# Navigate types, implementations, and code actions
$ fcg lsp implementations src/traits.rs --line 18 --col 12
$ fcg lsp types src/traits.rs --line 18 --col 12 --direction subtypes
$ fcg lsp code-actions src/billing.ts --line 42 --col 14

# Patch atomically with Tree-sitter syntax gate and re-check
$ fcg edit replace src/billing.ts#chargeCard --body-file fix.ts --check --apply
$ fcg lsp diagnostics src/billing.ts --severity error
```

### 4. Interactive Offline Graph Explorer

```bash
fcg ui . --open                                 # Repository hubs
fcg ui . --target edit_batch --hops 2 --open    # 2-hop blast radius
```

[Launch demo video (39 s, 1080p MP4)](docs/assets/fcg-launch-demo.mp4)

## Benchmarks

<p align="center">
  <img src="docs/assets/benchmark-charts.svg" alt="Benchmark charts: token savings, disk usage, and MCP schema overhead" width="100%" />
</p>

### Fresh Engine Benchmark (`v0.7.0`, commit `3ed5700`)

Measured with `python3 scripts/bench_comprehensive.py --runs 5` on `fast-code-graph` (target `crates/fcg-core/src/edit/mod.rs#edit_batch`). Raw output: [`bench/COMPREHENSIVE.md`](bench/COMPREHENSIVE.md).

| Metric | Median | Min | Output Tokens |
| :--- | ---: | ---: | ---: |
| Cold index | **127.19 ms** | — | — |
| Warm sync (median of 3) | **14.01 ms** | — | — |
| Disk size (`.git/fcg`) | **6.42 MB** | — | — |
| MCP init (`6 tools / 1,198 schema tok`) | **3.76 ms** | — | — |
| `fcg_find` | **0.11 ms** | 0.07 ms | 43 tok |
| `fcg_impact` | **0.05 ms** | 0.04 ms | 124 tok |
| `fcg_outline` | **0.06 ms** | 0.05 ms | 107 tok |
| `fcg_slice` | **1.06 ms** | 0.87 ms | 24 tok\* |
| `fcg_explore` | **1.22 ms** | 1.00 ms | 509 tok |
| `fcg hotspots` | **120.63 ms** | — | 165 tok |
| `fcg communities` | **44.11 ms** | — | 221 tok |
| `fcg dead` | **26.43 ms** | — | 157 tok |
| `fcg cycles` | **10.87 ms** | — | 281 tok |

### Fair Isolated MCP-to-MCP AI Eval (`gpt-6-luna`, `effort=medium`)

Each contender ran in a throwaway `CODEX_HOME` containing only `auth.json` and that single MCP server (`./scripts/bench_ai_mcp_fair.sh`; raw: [`bench/AI_MCP_FAIR.md`](bench/AI_MCP_FAIR.md)). On this small 202-file repo, shell `baseline` finishes with fewer total tokens because it avoids MCP schema and multi-round tool-call overhead; among MCP servers, **`fcg`** uses the fewest input, uncached, and reasoning tokens:

| Contender | Exit | Elapsed | Input Tok | Cached Tok | Uncached Tok | Output Tok | Reasoning Tok | MCP / Shell |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `baseline` *(no MCP)* | 0 | 40.7 s | 117,048 | 82,817 | 34,231 | 1,817 | 29 | 0 / 3 |
| **`fcg` MCP** | 0 | 45.0 s | **202,996** | 158,575 | **44,421** | 1,961 | **150** | 14 / 1 |
| `serena` MCP | 0 | 44.9 s | 218,985 | 168,907 | 50,078 | 1,906 | 350 | 22 / 0 |
| `code-review-graph` MCP | 0 | 46.0 s | 353,781 | 299,654 | 54,127 | 1,727 | 354 | 13 / 1 |

### Reproduce & Run AI Benchmarks

```bash
# Full local engine + MCP + auto-detected competitor benchmark
cargo build --release --offline
python3 scripts/bench_comprehensive.py --runs 5

# Fair isolated MCP-to-MCP Codex AI eval (gpt-6-luna, effort=medium)
./scripts/bench_ai_mcp_fair.sh

# Existing pinned multi-repo / Serena scripts
python3 scripts/bench_vs_serena.py
python3 bench/head_to_head.py
```

## Competitor Comparison

Feature & architecture comparison against latest public releases of **Serena** (`oraios/serena`, v1.6–v1.7), **narsil-mcp** (`postrv/narsil-mcp`, v1.7.2), and **code-review-graph** (`tirth8205/code-review-graph`, v2.3.9):

| Dimension | `fcg` (`v0.7.0`) | Serena (v1.6–v1.7) | `narsil-mcp` (v1.7.2) | `code-review-graph` (v2.3.9) |
| :--- | :--- | :--- | :--- | :--- |
| **Runtime & Storage** | Single Rust binary &middot; zero-copy `mmap` + `blake3` CAS | Python &middot; LSP backends (+ optional JetBrains plugin) | Single Rust binary &middot; in-memory/disk index | Python &middot; SQLite (`graph.db`) |
| **Default MCP Tools / Schema** | **6 tools / 1,198 tok** | 29 tools / 9,973 tok | 59–65 tools / 6,951–7,282 tok | 30 tools / 10,833–11,314 tok |
| **MCP Init Latency** | **3.76 ms** | 797.14 ms | 13.84–78.06 ms | 510.50–535.91 ms |
| **Full AST Languages** | **23** (+ Astro, Svelte, Vue, `.ipynb`, schemas/infra) | LSP-backed (30+) | 32 | 39 (56 extensions + `.ipynb`) |
| **Built-in LSP Bridge** | **36 languages** (32 server groups, opt-in) | Yes (primary backend, incl. `typescript_tsgo`) | No | No |
| **LSP Ops** | diagnostics, hover, def, refs, **impls**, **type/call hierarchy**, **code actions**, **format**, rename | def, refs, overview, rename, impls*, type hierarchy (JetBrains) | — | — |
| **Hotspots & Communities** | **`fcg hotspots` + `--blame`**, **`fcg communities`** | No | Complexity / security taint | Leiden communities, risk scoring |
| **Multi-Worktree Shared CAS** | **Yes (lock-free `blake3`)** | No | No | No |
| **Atomic Symbolic Edits** | **Yes (Tree-sitter gated, rollback-safe)** | Yes (LSP / JetBrains) | No | No |
| **Local-Only / Zero Telemetry** | **Yes (strict FD confinement)** | Yes | Yes (optional cloud embeddings) | Yes (optional cloud embeddings) |

<details>
<summary>Pinned head-to-head results (<code>bench/HEAD_TO_HEAD.md</code>, <code>scripts/bench_vs_serena.py</code>, <code>bench/vite_medium/AGENT_EVAL.md</code>)</summary>

**Fresh offline head-to-head on `fast-code-graph`** (`crates/fcg-core/src/edit/mod.rs#edit_batch`, `4,375 tok` full file; raw: [`bench/HEAD_TO_HEAD_FRESH.md`](bench/HEAD_TO_HEAD_FRESH.md)):

| Tool | Cold Index | Warm Re-index | Disk | MCP Init | Tools / Schema Tok | Find | Callers / Impact | Slice | Non-Code |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **`fcg`** | **159.36 ms** | 14.22 ms | 4.43 MB | 6.20 ms | **6 / 1,118 tok** | **0.11 ms / 43 tok** | **0.09 ms / 124 tok** | 1.25 ms / 24 tok\* | **4/4** |
| `leangraph` | 205.89 ms | 30.69 ms | 3.66 MB | **4.66 ms** | 2 / 285 tok | 0.51 ms / 5,986 tok | 0.10 ms / 1,426 tok | 0.10 ms / 1,426 tok | 0/4 |
| `narsil-mcp` | 601.12 ms | **13.84 ms** | **1.58 MB** | 13.84 ms | 65 / 7,282 tok | — | 0.18 ms / 112 tok | — | 3/4 |
| `code-review-graph` | — | 4,586.21 ms | — | 510.50 ms | 30 / 10,833 tok | 21.50 ms / 392 tok | 20.79 ms / 800 tok | 99.69 ms / 139 tok | 1/4 |

**Fresh dedicated Serena MCP head-to-head** (`fast-code-graph`, `edit_batch`; raw: [`bench/SERENA_FRESH.txt`](bench/SERENA_FRESH.txt)):

| Metric | `fcg` MCP | Serena MCP | Advantage |
| :--- | ---: | ---: | :--- |
| MCP Init Latency | **3.76 ms** | 797.14 ms | **212&times; faster** |
| Exposed Tools | **6** | 29 | **4.8&times; fewer** |
| Schema Tokens / Turn | **1,198** | 9,973 | **8.3&times; smaller** |
| File Overview Latency | **40.21 ms** (158 tok) | 1,188.63 ms (118 tok) | **29.6&times; faster** |
| Symbol + Body Latency | **1.76 ms** (1,134 tok) | 108.05 ms (1,061 tok) | **61.4&times; faster** |
| Callers / Refs Latency | **0.11 ms** (174 tok) | 5,732.60 ms (250 tok) | **52,115&times; faster** |

**12-task retrieval eval** (`fast-code-graph`): **147,067 tok &rarr; 5,736 tok (-96.1%)**, 12/12 recall.

**Codex CLI on `vitejs/vite` (3,046 files)**:
- `effort=medium`: **611,518 tok (2/3 pass, 47.0 s) &rarr; 372,208 tok (3/3 pass, 30.9 s)** — **-39.1% tokens, -34.3% time**.
- `effort=low`: **703,424 tok (3/6 pass, 22.0 s) &rarr; 593,640 tok (5/6 pass, 13.9 s)** — **-15.6% tokens, -37.0% time**.

**Fresh head-to-head on `nifra`** (`packages/cli/src/mcp-tool-meta.ts#withToolMeta`; raw: [`bench/NIFRA_FCG.md`](bench/NIFRA_FCG.md), [`bench/HEAD_TO_HEAD.md`](bench/HEAD_TO_HEAD.md)):

| Tool | Cold Index | Warm Sync | Disk Size | MCP Init | Tools / Schema Tok | Find | Impact | Slice | Non-Code |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **`fcg`** (`v0.7.0`) | 4,716.09 ms | 965.71 ms | 100.27 MB | 4.88 ms | **6 / 1,198 tok** | **0.05 ms / 33 tok** | **0.11 ms** / 401 tok | 3.73 ms / 24 tok\* | *(4/4 on fcg)* |
| `leangraph` | **1,306.15 ms** | 316.75 ms | 52.70 MB | **3.87 ms** | 2 / 285 tok | 0.18 ms / 920 tok | 0.04 ms / 275 tok | 0.04 ms / 275 tok | 0/4 |
| `narsil-mcp` | 2,132.25 ms | **13.88 ms** | **23.12 MB** | 13.88 ms | 65 / 7,282 tok | — | 0.10 ms / 105 tok | — | 1/4 |
| `code-review-graph` | *(pre-built)* | 34,012.10 ms | — | 533.40 ms | 30 / 10,833 tok | 29.41 ms / 288 tok | 186.06 ms / 206 tok | 254.87 ms / 197 tok | 0/4 |

Fresh `fcg` CLI analysis on `nifra`: `hotspots` **87.36 ms / 199 tok**, `communities` **49.22 ms / 1,092 tok**, `cycles` **42.51 ms / 921 tok**, `dead` **421.43 ms / 2,015 tok** (`fcg_outline` **0.24 ms / 36 tok**, `fcg_explore` **4.93 ms / 2,827 tok**).

</details>

## Supported Languages & Agents

- **Full Tree-sitter AST (23):** TypeScript, TSX, JavaScript/JSX, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, Kotlin, Swift, Zig, HTML, CSS, **Scala**, **Elixir**, **Lua**, and **Haskell** (plus Svelte, Vue &amp; **Astro** SFCs, **Jupyter `.ipynb`** code cells).
- **Schemas, Infra & Structured Config:** SQL, Prisma, Protobuf, GraphQL, Terraform/HCL, Dockerfile, GitHub Actions YAML, Markdown, JSON, TOML, YAML, plus generic code declarations &amp; build files (`Makefile`, `CMakeLists.txt`, `BUILD`, `WORKSPACE`).
- **Built-in LSP Bridge (36 languages / 32 server groups):** All core AST languages plus F#, Dart, OCaml, Clojure, Elm, Nix, Gleam, Erlang, Perl, Svelte, Vue, Terraform, Solidity, Objective-C, and Objective-C++. Custom servers supported via `~/.config/fcg/lsp.toml`.
- **14 AI Coding Agents:** Claude Code, Claude Desktop, Cursor, Windsurf, Gemini CLI, OpenAI Codex CLI, VS Code / GitHub Copilot, OpenCode, Zed, Cline, Roo Code, Continue.dev, Kiro, and Amp. Standalone VS Code extension lives in [`editors/vscode/`](editors/vscode/).

## CLI & MCP Reference

### Default MCP Tools (6 tools &middot; 1,198 tok)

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
fcg index [PATH]                                   # Build or incrementally sync index (alias: sync)
fcg init [PATH] [--force] [--no-index]             # Scaffold .fcg.toml + .fcgignore and index
fcg watch [PATH]                                   # Foreground OS file watcher with live sync logs
fcg ui [PATH] [--target SYM] [--hops 2] [--open]   # Interactive HTML5 Canvas graph explorer
fcg ui [PATH] --mermaid [--target SYM] [--hops 2]  # Export sanitized Mermaid diagram
fcg status [PATH] [--json]                         # Worktree ID, CAS path, file count, disk MB
fcg stats [PATH]                                   # Language breakdown and graph health metrics
fcg clean [PATH] [--all-cas]                       # Remove worktree index files (and optional CAS)
fcg doctor [PATH]                                  # Diagnose root, index health, config, and agents
fcg explore <QUERY> --path [PATH]                  # Single-call exploration
fcg find <QUERY> --path [PATH] [--limit N]         # Hybrid symbol + filename + trigram/BM25 search
fcg refs <TARGET> --path [PATH]                    # Syntax-aware read, write & declaration sites
fcg outline <FILE...> --repo [PATH]                # Compact signatures + line ranges
fcg impact <TARGET> --path [PATH] [--bundle]       # Ranked callers/callees
fcg trace <FROM> <TO> --path [PATH]                # Shortest cross-file/cross-bridge paths
fcg affected (<git:ref> | <PATHS...>) [--stdin]    # Direct and transitive affected test files
fcg plan <QUERY> --path [PATH]                     # Token-budgeted design/change plan
fcg api-diff <REF_RANGE> --path [PATH]             # Exported API surface diff
fcg hotspots [PATH] [--limit N] [--blame FILE]     # Git churn × fan-in hotspots & blame summary
fcg communities [PATH] [--min-size N]              # Deterministic label-propagation clustering
fcg review [GIT_REF] --path [PATH] [--markdown]    # PR/diff risk briefing
fcg dead --path [PATH] [--exported-only]           # Unused non-test symbols
fcg cycles --path [PATH] [--fail-on-cycle]         # Circular module import detection (Tarjan SCC)
fcg boundaries --path [PATH] [--check-edge A B]    # Layer boundary checks via [[boundaries]]
fcg workspace <sync|status|find|impact|trace|affected>
fcg slice <SPAN...> --repo [PATH]                  # Exact line/symbol reader (FD-confined)
fcg edit <replace|insert|delete|batch> ...         # Syntax-gated atomic symbolic edits
fcg lsp <status|diagnostics|hover|definition|references|implementations|types|calls|symbols|code-actions|format|rename>
fcg lsp serve [PATH]                               # Persistent JSON-RPC 2.0 stdio LSP broker
fcg bench [PATH] --symbol <NAME>                   # Built-in reproducible benchmark
fcg mcp [PATH] [--explore-only] [--allow-edits]    # Start MCP stdio server (+ live watcher)
fcg install [TARGETS...] [--all] [--no-rules]      # Configure MCP & steering rules for 14 agents
fcg uninstall [TARGETS...] [--all]                 # Cleanly remove MCP config & steering rules
```

</details>

[Website](https://techdev009.github.io/fast-code-graph) &middot; [Benchmarks](bench/COMPREHENSIVE.md) &middot; [Changelog](CHANGELOG.md) &middot; [MIT License](LICENSE)
