<div align="center">

<img src="docs/assets/hero-banner.svg" alt="fcg — Fast Code Graph" width="100%" />

<br />

[![CI](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/ci.yml)
[![Release](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml/badge.svg)](https://github.com/TechDev009/fast-code-graph/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.90+](https://img.shields.io/badge/Rust-1.90%2B-orange.svg)](https://www.rust-lang.org)

<p>
  <a href="#quick-start-30-seconds"><strong>Quick Start</strong></a> &nbsp;&middot;&nbsp;
  <a href="#benchmarks"><strong>Benchmarks</strong></a> &nbsp;&middot;&nbsp;
  <a href="#see-it-in-action"><strong>See It In Action</strong></a> &nbsp;&middot;&nbsp;
  <a href="#why-fcg"><strong>Why fcg?</strong></a> &nbsp;&middot;&nbsp;
  <a href="#supported-ai-coding-agents-14"><strong>14 AI Agents</strong></a> &nbsp;&middot;&nbsp;
  <a href="#languages--cross-boundary-bridges"><strong>Bridges</strong></a> &nbsp;&middot;&nbsp;
  <a href="#cli--mcp-reference"><strong>CLI &amp; MCP</strong></a>
</p>

</div>

---

AI coding agents burn **tens of thousands of tokens** grepping noisy strings, reading 1,500-line files in full, and missing cross-boundary callers across frontend/backend stacks. Existing code-graph MCP servers often make it worse—bloating disk with **700+ MB SQLite databases**, injecting **6,000–7,300 tokens of tool schemas** on every turn, and timing out on real monorepos.

**`fcg`** is a single-binary, zero-copy `mmap` Rust engine that indexes **100% of non-binary tracked files** (code, configs, docs, CI workflows), stays live via a native OS file watcher, and gives your AI agent exact symbol bodies and ranked blast-radius graphs in **sub-millisecond** time.

<p align="center">
  <img src="docs/assets/workflow-compare.svg" alt="Without fcg vs With fcg workflow comparison" width="100%" />
</p>

---

## Quick Start (30 Seconds)

```bash
# 1. Install
brew install TechDev009/tap/fcg

# 2. Auto-configure all installed AI coding agents (MCP + read-only auto-approve + steering rules)
fcg install --all
```

That's it. Next time Claude Code, Cursor, Windsurf, Gemini CLI, Codex, Copilot, Zed, Cline, Roo, or OpenCode opens a repo, `fcg mcp` starts in **~5 ms**, indexes in the background without blocking startup, and stays fresh on every file save and `git checkout`.

<details>
<summary><strong>Other install methods (Cargo, Prebuilt Binaries, Windows, Source)</strong></summary>

**Cargo (macOS, Linux, Windows):**
```bash
cargo install fcg-cli --locked
```

**Prebuilt Release Binaries:**
Download the archive for macOS (Apple Silicon / Intel), Linux (`x86_64` / `aarch64`), or Windows (`x86_64`) from [GitHub Releases](https://github.com/TechDev009/fast-code-graph/releases) and verify against `SHA256SUMS.txt`, or inspect and run [`install.sh`](install.sh) / [`install.ps1`](install.ps1).

**From Source (Rust 1.90+):**
```bash
git clone https://github.com/TechDev009/fast-code-graph.git
cd fast-code-graph
cargo build --release
# Binary is at ./target/release/fcg
```

**Target specific agents or undo cleanly:**
```bash
fcg install claude cursor windsurf gemini   # Configure selected agents
fcg install --all --no-rules                # MCP config only (skip steering rules)
fcg uninstall --all                         # Cleanly revert all config & rule edits
fcg update --check                          # Check for newer releases
```

</details>

---

## Benchmarks

<p align="center">
  <img src="docs/assets/benchmark-charts.svg" alt="fcg Benchmark Charts: 96.1% fewer tokens, 12x smaller disk, 7.6x leaner MCP schema" width="100%" />
</p>

### 1. Live AI Coding Agent Benchmark on `vitejs/vite` (3,046 files)

Measured end-to-end with **Codex CLI** (`gpt-6-luna`, `effort=low`) on a real 3,046-file TypeScript monorepo (`vitejs/vite`; `fcg` indexes 2,857 files, 13,512 symbols, 20,616 edges, and 88,845 trigrams in **1,265 ms**). To keep the evaluation strictly apples-to-apples, all three arms ran **CLI-only** (MCP servers disabled) with identical prompts and symmetric smart-routing rules ([raw data](bench/vite/AGENT_EVAL.md)).

| Metric | Baseline (`rg` + shell) | **`fcg` CLI** | CodeGraph CLI |
| :--- | ---: | ---: | ---: |
| **Ground-Truth Pass Rate** | 3 / 6 (50%) | **5 / 6 (83%)** | 2 / 6 (33%) |
| **Median Latency** | 22.0 s | **13.9 s (-37%)** | 15.9 s (-28%) |
| **Total Context Tokens** | 703,424 | **593,640 (-15.6%)** | 624,226 (-11.3%) |
| **Shell Tool Calls** | 17 | **16** | 17 |

<details open>
<summary><strong>Per-task breakdown (Total vs. New/Uncached Tokens &amp; Pass/Recall)</strong></summary>

| Task | Category | Total Tok (`Base / fcg / CG`) | New Tok (`Base / fcg / CG`) | Recall (`Base / fcg / CG`) | Result (`Base / fcg / CG`) |
| :--- | :--- | :--- | :--- | :---: | :---: |
| `V01_ssr_transform_blast_radius` | Blast radius | 116.7k / **55.1k** / 164.4k | 9.4k / **5.7k** / 4.6k | 40% / 0% / 0% | FAIL / FAIL / FAIL |
| `V02_static_affected_tests` | CI impact | 194.5k / **80.7k** / 78.7k | 8.1k / **4.2k** / 4.0k | 100% / **100%** / 0% | PASS / **PASS** / FAIL |
| `V03_create_server_to_merge_config_trace` | Call trace | 109.9k / **77.4k** / 201.7k | 7.0k / 26.6k / 11.8k | 75% / **100%** / 100% | FAIL / **PASS** / PASS |
| `V04_merge_config_impact` | Blast radius | 141.0k / 218.7k / 77.4k | 7.6k / **6.8k** / 26.5k | 100% / **100%** / 0% | PASS / **PASS** / **FAIL (quit)** |
| `V05_ssr_affected_tests` | CI impact | 90.1k / 110.8k / 51.1k | 13.0k / **5.7k** / 1.8k | 50% / **100%** / 0% | **FAIL** / **PASS** / **FAIL (quit)** |
| `V06_monorepo_engines_and_ci` | Non-code config | 51.2k / **50.9k** / 50.9k | 2.9k / **1.5k** / 1.5k | 100% / **100%** / 100% | PASS / **PASS** / PASS |

> **Why `V04` and `V05` show higher *total* tokens for `fcg` even though `fcg` used *fewer* new tokens:**
> - **On `V05`, Baseline and CodeGraph both failed/gave up:** CodeGraph quit after **1 shell call (`0%` recall, FAIL)** and Baseline stopped early at **`50%` recall (FAIL)** while burning **2.3× more new tokens** than `fcg` (`12,967` vs. `5,653`). **`fcg` was the only arm to pass (`100%` recall)** while using **56% fewer new tokens than Baseline**.
> - **On `V04`, CodeGraph gave up (`0%` recall, FAIL) after burning 3.9× more new tokens (`26,503` vs. `6,846`):** `fcg` passed (`100%` recall) slightly faster than Baseline (`29.8s` vs. `30.5s`) and with **10% fewer new tokens** (`6,846` vs. `7,619`). Its `218.7k` total came purely from Codex making 7 small sequential shell calls instead of batching them into 3, replaying ~28k of cached system/prompt prefix on each extra turn.
> - **Smart routing (`V06`):** On a trivial known-path read of root `package.json`, `fcg`'s steering rules skipped the graph completely (`1` shell call, `100%` recall, zero wasted overhead).

</details>

#### Higher-Effort Verification (`gpt-6-luna`, `effort=medium`, 3 hardest multi-hop tasks)

Re-running the 3 hardest multi-hop tasks (`V01`, `V02`, `V04`) at `effort=medium` ([raw data](bench/vite_medium/AGENT_EVAL.md)) shows **`fcg` sweeping every task on pass rate, tokens, latency, and shell calls** once the model batches follow-up commands cleanly:

| Metric (`V01`, `V02`, `V04`) | Baseline (`rg` + shell) | **`fcg` CLI** | CodeGraph CLI |
| :--- | ---: | ---: | ---: |
| **Ground-Truth Pass Rate** | 2 / 3 (67%) | **3 / 3 (100%)** | 1 / 3 (33%) |
| **Total Context Tokens** | 611,518 | **372,208 (-39.1%)** | 491,582 (-19.6%) |
| **Uncached / New Tokens** | 104,751 | **98,377 (-6.1%)** | 97,905 (-6.5%) |
| **Median Latency** | 47.0 s | **30.9 s (-34.3%)** | 38.2 s (-18.8%) |
| **Shell Tool Calls** | 15 | **10** | 14 |

| Task | Category | Baseline Tok | **`fcg` CLI Tok** | CodeGraph Tok | `fcg` Savings | Recall (`Base / fcg / CG`) | Latency (`Base / fcg / CG`) |
| :--- | :--- | ---: | ---: | ---: | ---: | :---: | :---: |
| `V01_ssr_transform_blast_radius` | Blast radius | 184,193 | **156,822** | 218,548 | **14.9%** | 60% / **100%** / 40% | 47.0s / **30.9s** / 53.6s |
| `V02_static_affected_tests` | CI impact | 206,062 | **52,017** | 105,211 | **74.8%** | 100% / **100%** / 0% | 84.2s / **21.3s** / 23.6s |
| `V04_merge_config_impact` | Blast radius | 221,263 | **163,369** | 167,823 | **26.2%** | 100% / **100%** / 100% | 46.9s / **31.4s** / 38.2s |

### 2. Head-to-Head vs. 6 Code-Graph MCP Competitors

Measured on a real **4,690-file** polyglot TypeScript/Rust/TOML/JSON/Markdown/YAML monorepo (`nifra`), targeting symbol `withToolMeta` (`2,569` tokens full file). Latencies are medians of 5 warm MCP `tools/call` round-trips; reproduce anytime with [`bench/head_to_head.py`](bench/head_to_head.py) (raw data: [`bench/HEAD_TO_HEAD.md`](bench/HEAD_TO_HEAD.md)).

| Tool | Cold Index | Warm Sync | Disk Size | MCP Init | Tools / Schema Tok | Find | Callers / Impact | Slice (`withToolMeta`) | Non-Code (`.toml/.json/.md/.yml`) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **`fcg`** | 2,165.8 ms | **127.9 ms** | **59.9 MB** | **3.52 ms** | **6 / 959 tok** | 4.52 ms / 96 tok | **0.13 ms** / 401 tok | **0.61 ms / 315 tok** | **4/4** |
| **`leangraph`** | 1,239.3 ms | 346.3 ms | 49.6 MB | 6.54 ms | 2 / 285 tok | 0.24 ms / 920 tok | 0.06 ms / 275 tok | 0.06 ms / 275 tok | 0/4 |
| **`narsil-mcp`** | 3,250.9 ms | 10.7 ms | 21.3 MB | 10.66 ms | 65 / 7,282 tok | — | 0.21 ms / 105 tok | — | 1/4 |
| **`code-review-graph`** | *(pre-built)* | 3,922.0 ms | 721.9 MB | 1,982.2 ms | 30 / 7,179 tok | 9.21 ms / 207 tok | 7.73 ms / 85 tok | Timeout (>30 s) | 0/4 |
| **`canopy`** | Timeout (>180 s) | — | 353.5 MB | 31.92 ms | 36 / 6,267 tok | Timeout | Timeout | Timeout | 0/4 |
| **`CodeGraphContext`** | Timeout (>180 s) | — | 0.04 MB | 522.55 ms | 29 / 3,728 tok | 3.71 ms *(empty)* | 1.87 ms *(empty)* | No slice tool | 0/4 |
| **`codegraph`** | Failed | — | — | 284.83 ms | 1 / 495 tok | Failed | Failed | Failed | 0/4 |

### 3. Head-to-Head vs. Serena MCP (Rust Repository)

Measured over MCP stdio on this repository (`crates/fcg-core/src/edit.rs#edit_batch`, `fcg` release build vs. Serena v2 backed by `rust-analyzer`); reproduce anytime with [`scripts/bench_vs_serena.py`](scripts/bench_vs_serena.py).

| Metric | **`fcg` MCP** | Serena MCP | Advantage |
| :--- | ---: | ---: | :--- |
| **MCP Init Latency** | **4.74 ms** | 797.68 ms | **168× faster** |
| **Exposed Tool Count** | **6** | 29 | **4.8× fewer** |
| **Tool Schema Tokens / Turn** | **1,198** | 9,870 | **8.2× smaller** (-8,672 tok/turn) |
| **File Overview Latency** | **35.91 ms** | 11,822.06 ms | **329× faster** |
| **File Overview Tokens** | **156** | 172 | **9.3% smaller** (-16 tok) |
| **Symbol + Body Latency** | **1.78 ms** | 5.42 ms | **3.0× faster** |
| **Symbol + Body Tokens** | 1,095 | **1,059** | Tie (+36 tok for line-number prefixes) |
| **Callers / Refs Latency** | **0.10 ms** | 5,650.22 ms | **56,502× faster** |
| **Callers / Refs Tokens** | **124** | 258 | **2.1× smaller** (-134 tok) |

Across the full 4-step workflow (1 init + 3 calls): **`42.53 ms` vs. `18,275.38 ms` (430× faster)** and **`2,573` vs. `11,359` tokens (77.3% fewer tokens)**.

### 4. Multi-Repo Scale & Live MCP Latency ([`bench/multi_repo.py`](bench/multi_repo.py))

| Repository | Files | Symbols | Edges | Cold Index | Warm Sync | 1-File Edit | Disk | MCP Init | Find p50/p95 | Impact p50/p95 | Slice p50 | Avg Token Savings |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `fast-code-graph` | 62 | 891 | 1,666 | 73.5 ms | 7.6 ms | 6.8 ms | 1.62 MB | 5.64 ms | **0.05** / 1.48 ms | **0.05** / 0.07 ms | **0.11 ms** | **97.5%** |
| `nifra` | 4,690 | 50,068 | 233,871 | 2,485.0 ms | 218.9 ms | 171.5 ms | 60.64 MB | 5.59 ms | **0.08** / 74.42 ms | **0.18** / 0.47 ms | **0.68 ms** | **76.9%** |

### 5. 12-Task Retrieval & Token-Savings Evaluation ([`bench/agent_eval.py`](bench/agent_eval.py))

Comparing baseline `git grep` + full-file reads (up to 8 files) against `fcg` (`find` / `impact` / `slice`) on 12 ground-truth engineering tasks ([`bench/tasks_fcg.json`](bench/tasks_fcg.json)):

- **Total Context Tokens:** `147,067` (Baseline) → **`5,736` (`fcg`)** — **`96.1%` reduction (25.6× fewer tokens)**
- **Ground-Truth Recall:** **`12/12` (100%)** on both Baseline and `fcg`
- **Median Wall-Clock Latency:** `23.9 ms` (Baseline) → **`19.3 ms` (`fcg`)**

<details>
<summary><strong>View full 12-task per-query breakdown (exact symbol, security, blast radius, bridges, type dispatch, non-code)</strong></summary>

| Task | Category | Baseline Tok | `fcg` Tok | Savings | Baseline ms | `fcg` ms | Recall (Base / `fcg`) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `T01_root_detection` | exact_symbol | 20,182 | **961** | **95.2%** | 22.7 | 19.8 | 100% / **100%** |
| `T02_confined_read` | security_impact | 13,238 | **420** | **96.8%** | 23.6 | 18.9 | 100% / **100%** |
| `T03_git_ref_validation` | security_audit | 13,238 | **192** | **98.5%** | 25.0 | 23.4 | 100% / **100%** |
| `T04_rpc_line_cap` | security_audit | 7,186 | **474** | **93.4%** | 26.0 | 24.5 | 100% / **100%** |
| `T05_reexport_resolution` | blast_radius | 14,107 | **394** | **97.2%** | 25.4 | 23.7 | 100% / **100%** |
| `T06_budget_writer` | blast_radius | 15,855 | **464** | **97.1%** | 24.3 | 22.4 | 100% / **100%** |
| `T07_nextjs_bridge` | framework_bridge | 16,269 | **123** | **99.2%** | 24.1 | 21.1 | 100% / **100%** |
| `T08_nifra_bridge` | framework_bridge | 15,937 | **1,296** | **91.9%** | 22.3 | 10.6 | 100% / **100%** |
| `T09_laravel_bridge` | framework_bridge | 14,657 | **651** | **95.6%** | 22.5 | 10.2 | 100% / **100%** |
| `T10_type_dispatch` | type_dispatch | 7,756 | **425** | **94.5%** | 21.3 | 10.7 | 100% / **100%** |
| `T11_noncode_cargo` | non_code | 4,147 | **198** | **95.2%** | 26.1 | 11.8 | 100% / **100%** |
| `T12_noncode_vscode` | non_code | 4,495 | **138** | **96.9%** | 23.2 | 10.2 | 100% / **100%** |

</details>

---

## See It In Action

### Launch Demo

[Watch the 39-second launch demo (MP4, 1080p)](docs/assets/fcg-launch-demo.mp4)

### 1. Surgical 3-Step Agent Loop (`812 tok` total vs. `2,569+ tok` per file read)

```bash
# Step 1: Locate symbol across 4,690 files (0.08 ms p50 · 96 tok)
$ fcg find withToolMeta --path .
# fcg_find query=withToolMeta total=3
1.00 | fn   | packages/cli/src/mcp-tool-meta.ts:261 | function withToolMeta(tool: McpTool): McpTool
0.55 | text | packages/cli/src/mcp-exec.ts:54       | import { withToolMeta } from "./mcp-tool-meta.ts"
0.55 | text | packages/cli/src/mcp-exec.ts:779      | return [...catalogTools, ...legacyTools].map(withToolMeta)

# Step 2: Check ranked blast radius — test callers hidden by default (0.13 ms · 401 tok)
$ fcg impact withToolMeta --path .
# fcg_impact target=withToolMeta hops=2 hits=10
1 | 0.86 | IMPORTS | packages/cli/src/mcp-exec.ts:1-1411             | packages/cli/src/mcp-exec.ts
1 | 0.86 | CALLS   | packages/cli/src/mcp-exec.ts:197-780            | projectTools
2 | 0.49 | CALLS   | packages/cli/src/mcp-project-child.ts:68-124    | answerProjectRequest
# omitted: 0 (14 test callers hidden; pass includeTests=true)

# Step 3: Slice only the exact symbol body (0.61 ms · 315 tok — 87.7% smaller than full file)
$ fcg slice withToolMeta --repo .
--- packages/cli/src/mcp-tool-meta.ts:259-279 ---
 259 | /** `tool` with its annotations and field descriptions ... */
 261 | export function withToolMeta(tool: McpTool): McpTool {
 ...
```

### 2. Interactive Offline Graph Explorer (`fcg ui`)

Inspect any symbol's blast radius or your repo's hottest hubs in a **zero-dependency, self-contained HTML5 Canvas force-directed graph**—works 100% offline with pan, zoom, search, node details, and color-coded cross-boundary edges:

```bash
fcg ui . --open                                 # Top repository hubs
fcg ui . --target withToolMeta --hops 2 --open  # Focused 2-hop blast radius
```

---

## Why `fcg`?

| | Capability | Why It Matters |
| :---: | :--- | :--- |
| **⚡** | **Zero-Copy `mmap` Indexes** | CSR call graph (`FCGCSR03`), Roaring-bitmap trigrams (`FCGTRIG2`), and identifier-split BM25 (`FCGBM251`) map straight from disk with zero deserialization. Corrupt or outdated files fail safely and auto-rebuild. |
| **🔀** | **Lock-Free Multi-Worktree CAS** | Every `git worktree` gets isolated index files while sharing one sharded `blake3` Content-Addressed Store under `<git-common-dir>/fcg/`. Run 5 agents on 5 branches simultaneously with zero lock contention. |
| **🎯** | **Static Type-Aware Dispatch (Zero LSP)** | Tracks scoped parameter, variable, `new`, `this`, and `self` types plus `implements`/`extends`/`impl Trait` hierarchies to resolve `svc.process()` to the right class method without spinning up a language server. |
| **🌐** | **Cross-Boundary Polyglot Bridges** | Links frontend `fetch`/RPC/event calls directly to backend route handlers across Tauri, Next.js, Nifra, Express/Fastify/Hono, NestJS, GraphQL, tRPC, gRPC, Axum/Actix, FastAPI/Flask/Django, Go, Spring Boot, Laravel, and Rails. |
| **🪶** | **6-Tool / 959-tok MCP + Session Dedup** | Avoids 30–65-tool schema bloat. `fcg_explore` answers natural-language and symbol queries in one call, while `fcg_slice` resolves bare `SymbolName` or `path#Symbol` directly and replaces unchanged repeated spans within the same MCP session with a 1-line stub. |
| **🔒** | **Hardened Local-Only Security** | Zero telemetry, zero network calls, read-only MCP annotations, FD-level TOCTOU path confinement blocking symlink/traversal escapes and `.gitignore`/`.env` secret reads, bounded 4 MiB JSON-RPC frames, and strict `git:<ref>` validation. |

---

## Supported AI Coding Agents (14)

`fcg install --all` auto-detects and wires up **14 AI coding agents** across macOS, Linux, and Windows—with marker-delimited steering rules:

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

`fcg install` never pre-approves tools: your agent asks before it runs them. Reinstalling removes approvals written by earlier versions.

### Standalone VS Code / Cursor / Windsurf Extension

Prefer a native editor integration? [`editors/vscode/`](editors/vscode/) ships a zero-runtime-dependency TypeScript extension with automatic `vscode.lm.registerMcpServerDefinitionProvider` registration, a live Status Bar index health badge, and 4 Command Palette commands (**Find Symbol or Text**, **Impact Analysis**, **Re-index Workspace**, **Run Doctor**).

---

## Languages & Cross-Boundary Bridges

- **Full Tree-sitter AST (14):** TypeScript, TSX, JavaScript/JSX, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, plus Svelte & Vue SFC `<script>` blocks.
- **Structured Config & Docs (4):** Markdown (headings), JSON, TOML, YAML (nested dotted keys).
- **Universal Trigram + BM25 Coverage:** Swift, Kotlin, Dart, Zig, Scala, Elixir, SQL, Solidity, Terraform/HCL, Protobuf, GraphQL, Nix, and **100% of other non-binary tracked files**.
- **Automatic Cross-Boundary Call Edges:**
  - **Tauri:** `invoke("cmd")`, `tauri-specta` (`commands.cmd(...)`), custom `invoke()` wrappers, and `emit`/`listen` <-> `#[tauri::command]`
  - **Frontend Navigation:** Next.js App/Pages Router, Expo Router, React Router, Vue/Nuxt, and SvelteKit pages <-> `<Link href/to>`, `<a href>`, `<router-link>`, `router.push/replace/navigate`, and `redirect()` via `nav:<path>`
  - **Events & Middleware:** JS/TS EventEmitter (`on`/`emit`) and `CustomEvent` (`addEventListener`/`dispatchEvent`) via `event:<name>`, plus Express `app.use`/`router.use` and Next.js `middleware`/`proxy` matcher chains attached to matching routes
  - **Next.js App Router:** `fetch("/api/...")` <-> `app/api/**/route.{ts,js}` (`GET`/`POST`/`PUT`/`PATCH`/`DELETE`)
  - **Nifra:** `server().get("/users/:id", ...)` <-> `api.users({ id }).get()`, `defineAgentCapability({ name, execute })`, and `live("key")` <-> `publish("key")`
  - **Node / TS HTTP:** Express, Fastify, Hono, and **NestJS** (`@Controller` + `@Get`/`@Post`/`@Put`/`@Patch`/`@Delete`/`@All`)
  - **RPC & Schemas:** **GraphQL** (`.graphql`/`.gql` + TS/JS resolvers), **tRPC** (`*Procedure` + `trpc.*.useQuery`/`.mutate`), and **gRPC / Protobuf** (`.proto` `service`/`rpc` bridged end-to-end with Rust Tonic, Go `grpc-go`, and TS `@grpc/grpc-js` client & server stubs)
  - **DI Container Graphs:** **NestJS / Angular** (`@Injectable`, `@Inject`, constructor DI + `this.<field>.method()`) and **Spring Boot** (`@Autowired`, `@Inject`, `@Resource`, `final` bean fields)
  - **Rust / Python / Go / Java / PHP / Ruby HTTP:** Axum & Actix, FastAPI/Flask/Django, Gin/Chi/Echo, **Spring Boot** (`@RequestMapping` + `@GetMapping`/etc.), **Laravel** (`Route::get(..., [Ctrl::class, 'action'])`), and Rails (`config/routes.rb`)

---

## CLI & MCP Reference

<details>
<summary><strong>6-Tool MCP Reference (959 tok total · read-only hints · hard token budgets)</strong></summary>

| Tool | Purpose | Key Parameters | Default Budget |
| :--- | :--- | :--- | ---: |
| `fcg_explore` | Single-call code exploration: ranked entry points, session-deduped source slices, and related callers/callees for natural-language or symbol queries | `query`, `pathPrefix`, `maxEntries` (1–8), `hops` (1–3), `includeTests`, `maxTokens` (up to 32,000), `json` | 3,000 tok |
| `fcg_find` | Hybrid O(log N) symbol + BM25 + trigram full-text search across all indexed files | `query`, `kind` (`all\|symbol\|file\|text`), `pathPrefix`, `maxTokens`, `json` | 1,200 tok |
| `fcg_outline` | Compact file skeletons (signatures & line ranges, no bodies) for 1–10 files | `paths`, `depth` (`1\|2`), `maxTokens`, `json` | 1,500 tok |
| `fcg_impact` | Ranked blast radius (callers/callees/importers) for symbol, file, or `git:<ref>`; optional single-call Context Bundle | `target`, `direction` (`callers\|callees\|both`), `hops` (1–4), `includeTests`, `bundle`, `maxTokens`, `json` | 1,200 tok |
| `fcg_slice` | Exact line-span reader (`path:start-end`, `path:line`, `path#Symbol`, or `Symbol`) with session dedup | `spans` (1–8), `contextLines` (0–10), `maxTokens`, `json` | 1,600 tok |
| `fcg_status` | Worktree ID, shared CAS path, indexed file count, freshness state, and per-index disk usage | `json` | — |

`fcg mcp --explore-only` exposes only `fcg_explore` (1 tool) for minimal single-tool agent setups.

</details>

<details>
<summary><strong>Full CLI Command Reference</strong></summary>

```bash
fcg index [PATH]                                 # Build or incrementally sync CAS + mmap CSR/trigram/BM25 (alias: `fcg sync`)
fcg init [PATH] [--force] [--no-index]           # Scaffold `.fcg.toml` + `.fcgignore` and build initial index
fcg watch [PATH]                                 # Foreground OS file watcher with live incremental sync logs
fcg ui [PATH] [--target SYM] [--hops 2] [--open] # Export self-contained interactive HTML5 Canvas graph explorer
fcg update [--check] [--method auto|brew|cargo]  # Check for or install `fcg` updates (alias: `fcg upgrade`)
fcg status [PATH]                                # Worktree ID, CAS path, indexed file count, disk MB
fcg clean [PATH] [--all-cas]                     # Remove worktree index files (and optionally shared CAS)
fcg doctor [PATH]                                # Diagnose repo root, index health, config, and 14 AI agents
fcg explore <QUERY> --path [PATH]                # Single-call exploration: entry points, slices, and related graph
fcg find <QUERY> --path [PATH] [--limit N] [--exact] [--compact] # Hybrid symbol + filename + trigram/BM25 search
fcg refs <TARGET> --path [PATH] [--access all|write|read|decl]   # Syntax-aware field/property read, write & decl sites
fcg conflicts [PATHS...] --path [PATH] [--context 2]             # Extract merge conflict hunks (ours/base/theirs) with line spans
fcg diff [PATHS...] [--ref GIT_REF] [--context 2]                # Show changed git diff hunks annotated with enclosing symbols
fcg outline <FILE...> --repo [PATH]              # Compact signatures + line ranges (no bodies)
fcg impact <TARGET> --path [PATH] [--bundle]     # Ranked callers/callees (+ optional definition body) for symbol, file, or git:HEAD
fcg trace <FROM> <TO> --path [PATH]              # Shortest and alternative cross-file/cross-bridge execution paths
fcg affected (<git:ref> | <PATHS...>) [--stdin]  # Direct and transitive affected test files (up to 16 hops)
fcg review [GIT_REF] --path [PATH] [--markdown]  # PR/diff risk briefing: blast radius, exports/routes, untested code & tests
fcg dead --path [PATH] [--exported-only]         # Unused non-test symbols with zero incoming graph references
fcg cycles --path [PATH] [--fail-on-cycle]       # Circular file/module import dependencies (Tarjan SCC)
fcg boundaries --path [PATH] [--fail-on-violation] # Architectural layer boundary checks via `[[boundaries]]` in `.fcg.toml`
fcg workspace <sync|status|find|impact|trace|affected> # Multi-repo workspace graph bridged via shared routes/RPC & clients
fcg slice <SPAN...> --repo [PATH]                # Exact line/symbol reader (FD-confined to indexed repo)
fcg bench [PATH] --symbol <NAME>                 # Reproducible latency, disk, and token benchmark
fcg mcp [PATH] [--explore-only]                  # Start pure-Rust MCP stdio server (+ live watcher)
fcg install [TARGETS...] [--all] [--list] [--no-rules]  # Configure MCP & steering rules for 14 agents
fcg uninstall [TARGETS...] [--all]               # Cleanly remove MCP config & steering rules
```

</details>

<details>
<summary><strong>Configuration (.fcg.toml &amp; .fcgignore) &amp; Manual MCP JSON</strong></summary>

`.fcgignore` supports gitignore syntax including `!negation` to force-index gitignored paths:
```gitignore
tests/fixtures/huge-dump.json
!customer/
```

The index lives under `.git/fcg`. To keep it elsewhere set `FCG_CAS_DIR`; `cas_dir_override` in `.fcg.toml` may only name a directory inside the repository.

`.fcg.toml` scopes monorepo sub-packages and adds additive exclude/include rules:
```toml
[exclude]
extra_global_exclude = ["**/vendor/**", "**/generated/**"]
extra_ast_exclude = ["**/*.min.js", "**/*.d.ts"]

[include]
force_include = [".github/**", ".env.example"]

[search]
enable_synonyms = true  # Built-in domain synonyms (auth, billing, db, cache, queue, retry, etc.)

[search.synonyms]
checkout = ["cart", "payment", "invoice"]

[[boundaries]]
name = "ui-no-db"
from = ["src/ui/**"]
deny = ["src/db/**"]
```

`fcg.workspace.toml` links multiple repositories into one cross-repo graph (also supported inline under `[workspace]` in `.fcg.toml`):
```toml
[[repos]]
name = "api"
path = "./services/api"

[[repos]]
name = "web"
path = "./apps/web"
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

<details>
<summary><strong>Architecture Diagram (Multi-Worktree CAS + Zero-Copy mmap)</strong></summary>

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
    W1 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP1["fcg mcp (6 tools · 959 tok)"]
    W2 -- "zero-copy mmap (FCGCSR03 / FCGTRIG2 / FCGBM251)" --> MCP2["fcg mcp (6 tools · 959 tok)"]
```

</details>

---

## Documentation & License

- [v0.2 Design: Zero-Copy `mmap` Indexes, Identifier-Split BM25 & Symbol Slicing](docs/v0.2-mmap-bm25-design.md)
- [ADR-0001: Architecture, CAS Worktree Engine & MCP Distribution](docs/adr-0001-architecture-and-cas-worktree-engine.md)
- [ADR-0002: Tree-sitter Extraction & Cross-File Edge Resolution](docs/adr-0002-tree-sitter-extraction-and-edge-resolution.md)
- [Security Policy](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [MIT License](LICENSE)
