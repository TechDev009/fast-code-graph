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
| **-96.1%** (147k &rarr; 5.7k tok) | **0.12 ms** (`fcg_impact`) | **212&times; init &middot; 52,115&times; refs** | **4 tools / 922 tok** | **127.2 ms / 4.43 MB** |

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

Once configured, `fcg mcp` initializes in **3.76 ms**, keeps indexes fresh on every file save and `git checkout`, and exposes only 4 compact default tools. Steering rules automatically teach your agent to navigate via the graph and use the **LSP-first error fix loop** instead of verbose full builds.

<details>
<summary>Alternative installation methods (Cargo, Prebuilt Binaries, Source, Uninstall)</summary>

**Cargo (macOS, Linux, Windows):**
```bash
cargo install fcg-cli --locked
```

**Prebuilt Release Binaries:**
Download the archive for macOS (Apple Silicon / Intel), Linux (`x86_64` / `aarch64`), or Windows (`x86_64`) from [GitHub Releases](https://github.com/TechDev009/fast-code-graph/releases) and verify against `SHA256SUMS.txt`, or inspect and run [`install.sh`](install.sh) / [`install.ps1`](install.ps1). With a signed-in GitHub CLI the scripts also verify the release's build attestation (`FCG_REQUIRE_ATTESTATION=1` makes that mandatory).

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

# Pre-flight speculative LSP typecheck (including 1-hop callers) before writing to disk
$ fcg edit replace src/billing.ts#chargeCard --body-file fix.ts --verify-lsp --apply
$ fcg lsp diagnostics src/billing.ts --severity error
```

### 4. Static Semantic Analysis, Bug Audits & Structural Codemods

```bash
# Cache LSP-verified call edges in cas-sem/ and prune heuristic false positives
$ fcg enrich .

# Static taint, empty-catch, async-lock, and lock-cycle audit (36 ms on fcg)
$ fcg audit .

# Alpha-renamed AST clone / bug-variant detection (52 ms on fcg)
$ fcg clones .

# Structural AST metavariable search & syntax-gated codemods (36 ms on fcg)
$ fcg query "Engine::open($R)" --path .
$ fcg verify-edit src/billing.ts#chargeCard --body-file fix.ts --path .
```

### 5. Interactive Offline Graph Explorer

```bash
fcg ui . --open                                 # Repository hubs
fcg ui . --target edit_batch --hops 2 --open    # 2-hop blast radius
```

### 6. Drop-In GitHub Action PR Risk Gate

```yaml
permissions:
  contents: read
  pull-requests: write

steps:
  - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
    with:
      fetch-depth: 0
  - uses: TechDev009/fast-code-graph/.github/actions/fcg-pr-gate@v0.10.0
    with:
      fail-on-risk: high
      fail-on-audit: high
      check-boundaries: "true"
      check-cycles: "false"
      post-comment: "true"
```

Verifies `SHA256SUMS.txt` and the build attestation of the pinned release archive (`verify-attestation: "false"` skips the latter), runs `fcg review`, `fcg audit`, `fcg boundaries`, and optional `fcg cycles`, and upserts one sticky `<!-- fcg-pr-gate -->` PR comment.

[Launch demo video (39 s, 1080p MP4)](docs/assets/fcg-launch-demo.mp4)

## Benchmarks

<p align="center">
  <img src="docs/assets/benchmark-charts.svg" alt="Benchmark charts: token savings, disk usage, and MCP schema overhead" width="100%" />
</p>

### Fresh Engine Benchmark (`v0.7.0+`, commit `e92dad0`)

Measured with `python3 scripts/bench_comprehensive.py --runs 5` on `fast-code-graph` (target `crates/fcg-core/src/edit/mod.rs#edit_batch`). Raw output: [`bench/COMPREHENSIVE.md`](bench/COMPREHENSIVE.md).

| Metric | Median | Min | Output Tokens |
| :--- | ---: | ---: | ---: |
| Cold index | **153.81 ms** | — | — |
| Warm sync (median of 3) | **24.88 ms** | — | — |
| Disk size (`.git/fcg`) | **7.04 MB** | — | — |
| MCP init (`4 tools / 922 schema tok`, `v0.9.0`) | **5.88 ms** | 5.09 ms | — |
| `fcg_find` | **0.10 ms** | 0.08 ms | 38 tok |
| `fcg_impact` | **0.12 ms** | 0.09 ms | 307 tok |
| `fcg_slice` (`outline:`) | **0.12 ms** | 0.09 ms | 95 tok |
| `fcg_slice` | **1.65 ms** | 1.51 ms | 21 tok\* |
| `fcg_explore` | **1.31 ms** | 1.20 ms | 604 tok |
| `fcg hotspots` | **41.71 ms** | — | 165 tok |
| `fcg communities` | **11.17 ms** | — | 221 tok |
| `fcg dead` | **28.85 ms** | — | 138 tok |
| `fcg cycles` | **12.39 ms** | — | 289 tok |

### Fair Isolated MCP-to-MCP AI Eval (`gpt-6-luna`, `effort=medium`)

Each contender ran in a throwaway `CODEX_HOME` containing only `auth.json` and that single MCP server (`./scripts/bench_ai_mcp_fair.sh`; raw: [`bench/AI_MCP_FAIR.md`](bench/AI_MCP_FAIR.md)). With the 4-tool `v0.9.0` schema, **`fcg`** uses the fewest **uncached input tokens** (even beating shell `baseline`), the fewest MCP calls (**4** vs. 39 on Serena), and the fewest reasoning tokens among MCP servers (note: `code-review-graph` fell back to 4 shell calls and 0 MCP calls on this run):

| Contender | Exit | Elapsed | Input Tok | Cached Tok | Uncached Tok | Output Tok | Reasoning Tok | MCP / Shell |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `baseline` *(no MCP)* | 0 | 59.4 s | 168,963 | 129,021 | 39,942 | 2,817 | 80 | 0 / 4 |
| **`fcg` MCP** | 0 | 61.1 s | **207,720** | 168,310 | **39,410** | 2,742 | **101** | **4 / 1** |
| `serena` MCP | 0 | 73.2 s | 338,167 | 284,091 | 54,076 | 2,906 | 393 | 39 / 0 |
| `code-review-graph` MCP | 0 | 62.4 s | 282,513 | 236,923 | 45,590 | 2,711 | 190 | 0 / 4 |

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

Feature, architecture, and rating comparison against the latest public releases of **Serena** (`oraios/serena`, `v2.1.0`), **narsil-mcp** (`postrv/narsil-mcp`, `v1.9.0`), and **code-review-graph** (`tirth8205/code-review-graph`, `v2.4.0.1`). Benchmark latency/schema figures below come from our pinned local runs (`bench/`).

### Rating Matrix

| Category | `fcg` (`v0.9.0`) | Serena (`v2.1.0`) | `narsil-mcp` (`v1.9.0`) | `code-review-graph` (`v2.4.0.1`) |
| :--- | :---: | :---: | :---: | :---: |
| **Speed &amp; Overhead** *(init, query, schema tok)* | **9.5 / 10** | 5.5 / 10 | 7.5 / 10 | 4.0 / 10 |
| **Architecture &amp; Graph Analysis** *(impact, hotspots, routes/events)* | **9.4 / 10** | 3.0 / 10 | 8.5 / 10 | 7.8 / 10 |
| **Security, Isolation &amp; Worktree CAS** | **9.5 / 10** | 8.0 / 10 | 8.0 / 10 | 7.5 / 10 |
| **Static Semantic Analysis** *(taint, clones, AST query, LSP edges)* | 8.6 / 10 | 5.0 / 10 | **9.2 / 10** | 5.5 / 10 |
| **Neural / Conceptual Vector Search** *(embeddings)* | 4.0 / 10 | 4.0 / 10 | **9.0 / 10** | 7.5 / 10 |
| **Editing &amp; Refactoring** *(atomic ops, codemods, pre-commit checks)* | **9.2 / 10** | 9.0 / 10 | 2.0 / 10 | 2.0 / 10 |
| **Language Breadth** *(AST + LSP / practical coverage)* | 8.5 / 10 | 8.8 / 10 | 9.0 / 10 | **9.5 / 10** |
| **Overall** *(unweighted mean of 7)* | **8.4 / 10** | 6.2 / 10 | 7.6 / 10 | 6.3 / 10 |

*Unweighted arithmetic mean across all 7 categories (each row carries equal 1/7 weight, including optional neural vector search).*

### Feature-by-Feature Matrix

| Capability | `fcg` (`v0.9.0`) | Serena (`v2.1.0`) | `narsil-mcp` (`v1.9.0`) | `code-review-graph` (`v2.4.0.1`) |
| :--- | :--- | :--- | :--- | :--- |
| **Runtime &amp; Storage** | Single Rust binary &middot; zero-copy `mmap` + `blake3` CAS | Python &middot; LSP backends (+ paid JetBrains plugin) | Single Rust binary &middot; shared index (+ optional Oxigraph) | Python &middot; SQLite (`graph.db`, schema v15) |
| **MCP Tool Surface / Schema** | **4 default / 922 tok** (`--allow-edits` / `--allow-analysis` opt-in) | Single REPL tool (v2) or 29–50+ classic (9,973 tok) | 95 catalog tools (65 / 7,282 tok\*) | 30 tools / 11,314 tok |
| **MCP Init Latency** | **3.79 ms** | 1,321.87 ms | 13.84–78.06 ms\* | 1,286.10 ms |
| **AST Languages** | 23 (+ SFCs, `.ipynb`, schemas/infra) | LSP-backed (40+ / 60+ listed) | 32 | **40+ formats** (incl. HTML, XSLT, Liquid, Helm, `.ipynb`) |
| **Built-in LSP Bridge** | **36 languages** (32 server groups, opt-in) | Yes (primary, 40+ incl. `typescript_tsgo`, VB.NET) | Optional (`--lsp`: hover, def) | No |
| **LSP Ops** | diagnostics, hover, def, refs, **impls**, **type/call hierarchy**, **code actions**, **format**, rename | def, refs, overview, rename, impls (some langs), type hierarchy (JetBrains only) | hover, go-to-definition | — |
| **Hybrid Search** *(symbol + BM25 + trigram)* | **Yes** | Symbol/regex only | Yes (BM25 + TF-IDF rank fusion) | Partial |
| **LSP-Verified Call Edges** | **Yes** (`cas-sem/` sidecar) | Live LSP only | No | No |
| **Canonical HTTP Routes &amp; Event Wiring** | **Yes** (Express, FastAPI, Flask, Axum, Actix, Rails, Tauri, polyglot events) | No | No | HTML / Helm links only |
| **Taint &amp; Bug Analysis** | Yes (`fcg audit`, AST + CSR) | No | **Yes** (OWASP/CWE, typed DFG taint) | No |
| **AST Clone / Bug-Variant Detection** | **Yes** (`fcg clones`, cached) | No | **Yes** (Type-3/4 semantic + TF-IDF) | No |
| **Structural AST Query &amp; Codemods** | **Yes** (`fcg query`: `$VAR`, S-expr, `--where-type`) | No | AST chunks only | No |
| **Atomic Symbolic Edits** | **Yes** (`replace`, `insert_before`, `insert_after`, `delete`, batch MCP `ops`) | **Yes** (LSP / JetBrains) | No | No |
| **Fail-Closed Speculative LSP Gate** | **Yes** (`--verify-lsp` / `verifyLsp`, incl. 1-hop callers) | No | No | No |
| **Hotspots, Communities, Cycles, Boundaries** | **Yes** (churn &times; fan-in + `--blame`, LP, Tarjan SCC) | No | Complexity / CFG / DFG | Optional `igraph` communities, diff risk score |
| **Multi-Worktree Lock-Free CAS** | **Yes** (`blake3` + `cas-sem/`) | No | Per-working-tree owner (separate worktrees) | No (`serve --multi-repo` in v2.4) |
| **Neural / Vector Embeddings** | No | No | **Yes** (Voyage, OpenAI, custom API, ONNX) | Opt-in local (`sentence-transformers`) &amp; cloud (Gemini) |
| **SBOM / CBOM / Supply Chain** | No | No | **Yes** (SBOM 14 ecosystems, CBOM CycloneDX 1.6, PQC) | No |
| **JetBrains Plugin / REPL Mode / Memories** | No | **Yes** (paid JetBrains plugin w/ trial; free REPL + memories) | No | No |
| **License** | **MIT** | GPL-3.0-or-later (MIT SolidLSP) | MIT OR Apache-2.0 | MIT |

*\*`fcg`, Serena (`2.1.1.dev0`), and `code-review-graph` (`2.4.0.1`) MCP tool/schema and init figures were freshly measured on commit `e92dad0` (`bench/COMPREHENSIVE.md`). `narsil-mcp` is not installed locally and retains its pinned `v1.7.2` run (`bench/HEAD_TO_HEAD_FRESH.md`); feature rows are verified against upstream `v2.1.0`, `v1.9.0`, and `v2.4.0.1` README/manifests.*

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
| Exposed Tools | **4** (`v0.9.0`) | 29 | **7.3&times; fewer** |
| Schema Tokens / Turn | **922** (`v0.9.0`) | 9,973 | **10.8&times; smaller** |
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

### Default MCP Tools (4 tools &middot; 922 tok)

| Tool | Purpose | Key Parameters | Default Budget |
| :--- | :--- | :--- | ---: |
| `fcg_explore` | Single-call exploration: ranked entry points, session-deduped slices, and graph context | `query`, `pathPrefix`, `maxEntries`, `hops`, `includeTests`, `maxTokens`, `json` | 3,000 tok |
| `fcg_find` | Hybrid O(log N) symbol + BM25 + trigram full-text search (`kind="refs"` for field refs) | `query`, `kind`, `pathPrefix`, `maxTokens`, `json` | 1,200 tok |
| `fcg_impact` | Ranked blast radius, execution path trace (`trace:<from>-><to>`), design plan (`plan:<target>` / `mode="plan"`), `git:<ref>`, or `overlap:all` | `target`, `mode`, `direction`, `hops`, `includeTests`, `bundle`, `maxTokens`, `json` | 1,200 tok |
| `fcg_slice` | Exact line/symbol reader (`path:start-end`, `path#Symbol`, `Symbol`, `outline[:2]:<path>`, `conflicts:<path>`, `diff[:<ref>]:<path>`) with session dedup | `spans`, `contextLines`, `maxTokens`, `json` | 1,600 tok |

Pass `--explore-only` to expose only `fcg_explore`. Opt-in flags keep the default 4-tool schema (`922 tok`) minimal (every JSON response includes `freshness` metadata):
- `--allow-edits`: expose `fcg_edit_symbol` (with atomic multi-file `ops` &amp; fail-closed `verifyLsp`), `fcg_lsp_rename`, `fcg_lsp_definition`, and `fcg_lsp_diagnostics`.

Language servers treat the workspace as untrusted: rust-analyzer runs without build scripts, proc macros or `cargo check`, TypeScript comes from the server's own install, and gopls runs without cgo. C/C++, Python, PHP, HTML, CSS and Bash servers start as usual. Servers for other languages (Java, Kotlin, C#, Swift, Ruby and the rest) can run the project's build, so they do not start. For a project you trust, set `FCG_LSP_TRUST_WORKSPACE=1`.

- `--allow-analysis`: expose read-only, token-budgeted `fcg_audit`, `fcg_clones`, and `fcg_query` (never exposes `--rewrite`/`--apply`).

<details>
<summary>Full CLI command reference</summary>

```bash
fcg index [PATH] [--scip FILE...]                  # Build or sync index (optional SCIP overlay; alias: sync)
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
fcg workspace <sync|status|find|impact|trace|affected> # members: inside the folder or sibling projects
fcg slice <SPAN...> --repo [PATH]                  # Exact line/symbol reader (FD-confined)
fcg enrich [PATH]                                  # Cache LSP-verified call edges in cas-sem/
fcg verify-edit <TARGET> --body ...                # Speculative in-memory LSP check (incl. callers)
fcg audit [PATH]                                   # Static taint, empty-catch, async-lock & lock-cycle audit
fcg clones [PATH]                                  # Alpha-renamed structural AST clone detection
fcg query <PATTERN> [--rewrite TMPL] [--apply]     # Structural AST metavariable search & codemods
fcg edit <replace|insert|delete|batch> [--verify-lsp] [--apply] # Syntax- & LSP-gated atomic symbolic edits
fcg lsp <status|diagnostics|hover|definition|references|implementations|types|calls|symbols|code-actions|format|rename>
fcg lsp serve [PATH]                               # Persistent JSON-RPC 2.0 stdio LSP broker
fcg bench [PATH] --symbol <NAME>                   # Built-in reproducible benchmark
fcg mcp [PATH] [--explore-only] [--allow-edits] [--allow-analysis] # Start MCP stdio server (+ live watcher)
fcg install [TARGETS...] [--all] [--no-rules]      # Configure MCP & steering rules for 14 agents
fcg uninstall [TARGETS...] [--all]                 # Cleanly remove MCP config & steering rules
```

</details>

[Website](https://techdev009.github.io/fast-code-graph) &middot; [Benchmarks](bench/COMPREHENSIVE.md) &middot; [Changelog](CHANGELOG.md) &middot; [MIT License](LICENSE)
