<div align="center">

<br>

<img src="docs/assets/mark.svg" alt="fcg" width="52" height="39">

<h1>Fast Code Graph</h1>

<p><strong>Code intelligence at full speed.</strong><br>
A local code graph for your coding agent, terminal, and editor &mdash; in one Rust binary.<br>
<sub>No account &middot; No cloud index &middot; No model required</sub></p>

<p>
  <a href="https://github.com/TechDev009/fast-code-graph/releases"><img src="https://img.shields.io/github/v/release/TechDev009/fast-code-graph?label=release&color=ff6127&style=flat-square" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-343437?style=flat-square" alt="MIT license"></a>
  <a href="https://techdev009.github.io/fast-code-graph/"><img src="https://img.shields.io/badge/website-techdev009.github.io-1c1c1f?style=flat-square" alt="Website"></a>
  <a href="https://github.com/TechDev009/fast-code-graph/actions"><img src="https://img.shields.io/badge/rust-1.91%2B-343437?style=flat-square" alt="Rust 1.91+"></a>
  <a href="https://techdev009.github.io/awesome-blood/"><img src="https://img.shields.io/badge/Blood-supported-bf1a2d?style=flat-square" alt="Supports Blood"></a>
</p>

<p>
  <a href="https://techdev009.github.io/fast-code-graph/">Website</a> &nbsp;&middot;&nbsp;
  <a href="#install">Install</a> &nbsp;&middot;&nbsp;
  <a href="#benchmarks">Benchmarks</a> &nbsp;&middot;&nbsp;
  <a href="#what-it-does">Features</a> &nbsp;&middot;&nbsp;
  <a href="#powers-ide-mode-in-runrail">IDE Mode</a> &nbsp;&middot;&nbsp;
  <a href="#security">Security</a> &nbsp;&middot;&nbsp;
  <a href="#cli-reference">CLI</a>
</p>

<br>

<a href="https://techdev009.github.io/fast-code-graph/">
  <img src="docs/assets/social-preview.png" alt="Fast Code Graph — 20 repositories indexed in 15.54 seconds across 15 languages" width="100%">
</a>

</div>

<br>

| | | | |
| :---: | :---: | :---: | :---: |
| **15.54 s**<br><sub>Index 20 repositories</sub> | **7.44&times;**<br><sub>Faster than CodeGraph</sub> | **97.0%**<br><sub>Caller precision (`fcg impact`)</sub> | **107 MB**<br><sub>Avg peak memory / repo</sub> |

<p align="center"><sub>Measured on the <a href="#benchmarks">20-repository, 15-language benchmark</a> (<code>fcg 0.11.0</code> run, network disabled).</sub></p>

---

## Install

```bash
brew install TechDev009/tap/fcg
fcg install --all
```

`fcg install --all` connects every supported AI coding agent detected on your machine. It never pre-approves a tool.

<details>
<summary><strong>Cargo, install scripts, prebuilt binaries, source, and cleanup</strong></summary>

<br>

**Cargo (crates.io):**

```bash
cargo install fcg-cli --locked
```

**Prebuilt binaries & install scripts:**

Archives for macOS (Apple Silicon & Intel), Linux (`x86_64`, `aarch64`), and Windows (`x86_64`) are published on [GitHub Releases](https://github.com/TechDev009/fast-code-graph/releases). Verify downloads against `SHA256SUMS.txt`, or inspect and run [`install.sh`](install.sh) / [`install.ps1`](install.ps1). When `gh` is signed in, the scripts also verify the release build attestation (`FCG_REQUIRE_ATTESTATION=1` makes it mandatory).

**From source (Rust 1.91+):**

```bash
git clone https://github.com/TechDev009/fast-code-graph.git
cd fast-code-graph
cargo build --release
```

**Scoped setup, updates, and uninstall:**

```bash
fcg install claude cursor windsurf gemini   # selected agents only
fcg install --project                       # repo-local MCP config (e.g. .mcp.json)
fcg install --local                         # Claude per-repo entry in ~/.claude.json
fcg install --all --no-rules                # MCP config only, no steering rules
fcg update --check                          # check for a newer release
fcg uninstall --all                         # cleanly revert every config & rule edit
```

</details>

---

## Benchmarks

20 repositories across 15 languages, drawn at random and not used to tune `fcg`. 763 functions asked over MCP on 4-core Ubuntu runners with the network removed. `fcg impact` finds virtually as many callers as CodeGraph `callers`, returns fewer wrong files, and indexes **7.44&times; faster** in **85% less peak memory**.

<p align="center">
  <img src="docs/assets/benchmark-card.png" alt="Benchmark across 20 randomly drawn repositories comparing fcg, CodeGraph, code-review-graph, codebase-memory-mcp, and Narsil" width="100%">
</p>

| Query | Callers found | Real | Right source | Tokens / answer | Index all 20 | Peak memory |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **fcg impact** | 79.1% | **97.0%** | 94.3% | 57 | **15.54 s** | 107 MB |
| CodeGraph callers | 79.3% | 96.3% | 93.1% | 58 | 115.69 s | 725 MB |
| **fcg explore** | **84.9%** | 63.3% | 93.1% | 316 | 16.08 s | **106 MB** |
| CodeGraph explore | 80.3% | 68.7% | **97.3%** | 393 | 120.59 s | 724 MB |
| code-review-graph | 80.8% | 93.2% | 80.4% | 849 | 172.27 s | 243 MB |
| codebase-memory-mcp | 63.5% | 93.0% *(19/20)* | 83.0% | 115 | 101.37 s | 249 MB |
| Narsil | 29.6% | 94.7% *(11/20)* | 88.1% | **36** | 16.05 s | 136 MB |

<details>
<summary><strong>Callers found, by language</strong> (one or two repositories each)</summary>

<br>

| Language (repos) | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C (1) | 86% | 91% | 88% | 90% | 96% | 27% | 97% |
| C# (1) | 81% | 64% | 89% | 65% | 37% | 49% | 6% |
| C++ (1) | 92% | 100% | 92% | 100% | 16% | 29% | 37% |
| Go (1) | 91% | 98% | 95% | 97% | 100% | 0% | 68% |
| Java (2) | 85% | 76% | 89% | 78% | 80% | 86% | 0% |
| JavaScript (2) | 80% | 73% | 85% | 71% | 82% | 60% | 42% |
| Kotlin (2) | 90% | 92% | 94% | 93% | 92% | 94% | 0% |
| Lua (1) | 42% | 84% | 56% | 88% | 95% | 0% | 0% |
| PHP (1) | 59% | 59% | 82% | 78% | 98% | 69% | 0% |
| Python (2) | 89% | 89% | 92% | 90% | 87% | 78% | 53% |
| Ruby (2) | 73% | 38% | 75% | 40% | 65% | 85% | 0% |
| Rust (1) | 82% | 84% | 87% | 85% | 79% | 81% | 91% |
| Scala (1) | 70% | 83% | 76% | 84% | 100% | 82% | 93% |
| Swift (1) | 70% | 94% | 78% | 94% | 96% | 59% | 0% |
| TypeScript (1) | 75% | 92% | 86% | 82% | 86% | 69% | 9% |

</details>

<details>
<summary><strong>Where other tools do better</strong> (repositories on which each beat <code>fcg impact</code>)</summary>

<br>

- **More callers found:** CodeGraph explore (11), CodeGraph callers (11), code-review-graph (10), codebase-memory-mcp (7), Narsil (3) of 20.
- **More named files real:** codebase-memory-mcp (7), code-review-graph (5), Narsil (4), CodeGraph callers (3) of 20.
- **Right source more often:** CodeGraph explore (12), Narsil (9), CodeGraph callers (9), codebase-memory-mcp (5), code-review-graph (1) of 20.
- **Faster indexing:** Narsil (7) of 20.
- **Shorter caller answers:** Narsil (14), CodeGraph callers (12), codebase-memory-mcp (1) of 20.
- **Less memory:** Narsil (3), code-review-graph (1) of 20.
- **Smaller index on disk:** Narsil (20), CodeGraph explore (2), CodeGraph callers (2) of 20.
- **Smaller tool schema:** CodeGraph explore (20) of 20.
- `fcg impact` trails CodeGraph callers by 10+ points on Lua (42% vs. 84%), Swift (70% vs. 94%), TypeScript (75% vs. 92%), and Scala (70% vs. 83%).

</details>

<sub>Full per-repository numbers and methodology: [bench/WIDE.md](bench/WIDE.md) &middot; [GitHub Actions run](https://github.com/TechDev009/fast-code-graph/actions/runs/51383846349) &middot; Interactive charts: [techdev009.github.io/fast-code-graph/#benchmarks](https://techdev009.github.io/fast-code-graph/#benchmarks).<br>
Repositories: [curl](https://github.com/curl/curl), [AutoFixture](https://github.com/AutoFixture/AutoFixture), [re2](https://github.com/google/re2), [zap](https://github.com/uber-go/zap), [gson](https://github.com/google/gson), [retrofit](https://github.com/square/retrofit), [moment](https://github.com/moment/moment), [pdf.js](https://github.com/mozilla/pdf.js), [ktor](https://github.com/ktorio/ktor), [okio](https://github.com/square/okio), [snacks.nvim](https://github.com/folke/snacks.nvim), [flysystem](https://github.com/thephpleague/flysystem), [aiohttp](https://github.com/aio-libs/aiohttp), [fastapi](https://github.com/fastapi/fastapi), [devise](https://github.com/heartcombo/devise), [jekyll](https://github.com/jekyll/jekyll), [bat](https://github.com/sharkdp/bat), [fs2](https://github.com/typelevel/fs2), [RxSwift](https://github.com/ReactiveX/RxSwift), [typeorm](https://github.com/typeorm/typeorm).</sub>

---

## What it does

### Four read-only tools for your agent

Ask your code and get exact lines &mdash; not whole files.

| Tool | What it answers |
| :--- | :--- |
| **`fcg_find`** | Where is this symbol, file, string, field reference, or config key? |
| **`fcg_impact`** | What calls this, what does it call, what breaks, or what's the path / plan? |
| **`fcg_slice`** | Show exactly this function, outline, diff, conflict hunk, or line span. |
| **`fcg_explore`** | Entry points, sliced code, callers, and callees for a task &mdash; in one call. |

All four are **read-only** by default and cost ~1,000 tokens of schema per request. Opt-in flags expand the surface only when you want it:

- `--explore-only` &mdash; expose just `fcg_explore`
- `--allow-edits` &mdash; add `fcg_edit_symbol`, `fcg_lsp_rename`, `fcg_lsp_definition`, `fcg_lsp_diagnostics` (edits preview by default)
- `--allow-analysis` &mdash; add read-only `fcg_audit`, `fcg_clones`, `fcg_query`

```text
$ fcg impact base_names --hops 1
# fcg_impact target=base_names hops=1 hits=2
crates/fcg-core/src/graph/build.rs: imports, build_with_overlays:57

$ fcg affected crates/fcg-core/src/graph/inherit.rs
# fcg_affected changed=1 affected=46 (direct=2, transitive=44, max_hops=12)
```

### Explore, trace, and visualize

<p align="center">
  <img src="docs/assets/graph-explorer.webp" alt="The fcg interactive graph explorer centered on build_with_overlays" width="100%">
  <br><sub><code>fcg ui --target build_with_overlays</code> on fcg's own source.</sub>
</p>

| Area | Commands | What you get |
| :--- | :--- | :--- |
| **Understand** | `explore`, `find`, `refs`, `outline`, `slice`, `impact`, `trace`, `ui` | Entry points, hybrid trigram + BM25 search, field reads/writes, signatures, blast radius, shortest paths, self-contained HTML5 graph or Mermaid diagram |
| **Cross-language & multi-repo** | `workspace` | Links Tauri `invoke` to Rust, HTTP clients to Express/Axum/FastAPI/Django/Rails/Go/Next.js handlers, gRPC/GraphQL/tRPC stubs to resolvers, NestJS/Spring DI, events, and frontend routes across repositories |
| **Safe changes** | `affected`, `review`, `api-diff`, `diff`, `conflicts`, `overlap`, `edit`, `verify-edit`, `plan` | CI test selection, PR risk briefings, public API diffs, symbol-annotated diffs, worktree collision detection, and syntax-/LSP-gated symbolic edits |
| **Code health** | `audit`, `clones`, `dead`, `cycles`, `boundaries`, `hotspots`, `communities`, `query` | Taint/empty-catch/async-lock checks, alpha-renamed AST clone detection, unused symbols, Tarjan SCC cycles, layer rules in `.fcg.toml`, churn &times; fan-in, structural codemods |

### Fits where you work

- **14 coding agents:** Claude Code, Claude Desktop, Cursor, Windsurf, Gemini CLI, Codex CLI, VS Code (GitHub Copilot), OpenCode, Zed, Cline, Roo Code, Continue, Kiro, and Amp.
- **Editors:** [Runrail Desktop IDE mode](#powers-ide-mode-in-runrail) and a [VS Code extension](editors/vscode/).
- **CI:** A [GitHub Action](.github/actions/fcg-pr-gate) for PR risk briefings, audit, boundary, and cycle gates.
- **Parallel worktrees:** Git worktrees share one content-addressed cache (`cas/`) instead of re-indexing from scratch.
- **Live freshness:** The MCP server watches OS file events automatically; `fcg watch` streams sync logs standalone.
- **Optional compiler precision:** `fcg enrich` caches LSP-verified call edges in `cas-sem/`, and `fcg index --scip` imports `.scip` compiler indexes.

**Languages:** Tree-sitter extraction for TypeScript, TSX, JavaScript, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, Kotlin, Swift, Zig, HTML, CSS, Scala, Elixir, Lua, Haskell, and Blood. Also indexes Svelte, Vue, Astro, notebooks, SQL, Prisma, Protobuf, GraphQL, Terraform, and config files. The LSP bridge covers **36 languages**.

---

## Powers IDE mode in Runrail

[Runrail Desktop](https://github.com/TechDev009/runrail-desktop) runs Claude Code, Codex, GitHub Copilot, and other agents beside a full editor. Its IDE mode gets its code intelligence from `fcg`:

| In Runrail | What `fcg` powers |
| :--- | :--- |
| Diagnostics, completion, formatting, hover, signature help, code actions | Bridges to your language servers (`fcg lsp serve`) |
| Go to definition, references, rename preview | Language-server results, with rename diff shown before apply |
| Callers & outline panel | `fcg impact` and `fcg outline` |
| Impact badges in diff review | Who calls what the agent just changed |

`fcg` stays optional and separately installed; Runrail detects it automatically and tells you if it is missing.

<p align="center">
  <img src="docs/assets/runrail-ide.webp" alt="Runrail Desktop IDE mode with file tree, editor, terminal, agent thread, and the FCG Graph status" width="100%">
  <br><sub>Runrail Desktop IDE mode, shown with its sample project.</sub>
</p>

### Workspace diagnostics for editor clients

Start one `fcg lsp serve PATH` process per checkout. Send JSON-RPC requests as one line each on stdin. The first request can run before any file is open.

```json
{"jsonrpc":"2.0","id":1,"method":"lsp/workspaceOpen","params":{"notifications":true}}
```

Use the returned `session` on subsequent calls. Opening the workspace starts eligible language servers and checks supported files in the background. The default pool holds up to four servers. Set `maxServers` (1-12), `keepAlive` (default true), or `backgroundDiagnostics` (default true) when opening.

- On `lsp/diagnosticsChanged`, `lsp/indexingProgress` or `lsp/workspaceDiagnosticsComplete`, request `lsp/workspaceDiagnostics` with `since` set to the last **page** generation. Start at zero for a full snapshot. Keep reading while `more` is true. Without notifications, poll the same endpoint.
- Replace each file's previous results, including empty lists. Remove `deleted` rows. Check `fresh`, `status`, `skipped`, `reasons` and `truncated` before treating the workspace as clean. Some servers publish unversioned results marked `partial`. Discovery stops at 20,000 files and reports at most 150 diagnostics per file.
- Send `lsp/didOpen` and `lsp/didChange` with a canonical relative `path`, increasing integer `documentVersion` and full unsaved `text`. Use `fromDisk: true` for clean buffers. Send `lsp/didSave` after writing and `lsp/didClose` on close, each with a newer version. Ignore results for earlier versions.
- Use `lsp/filesChanged` to request an immediate disk scan. The worker also checks periodically. Send `lsp/workspaceClose` to release the session and its language servers.

---

## Security

`fcg` is built to be pointed at repositories you have not read yet:

- **Zero network access** from the indexer or MCP server &mdash; no accounts, hosted indexes, or telemetry.
- **Read-only by default** &mdash; the four default MCP tools cannot modify files.
- **Strict filesystem confinement** &mdash; blocks path traversal outside the repo root and skips sensitive files (`.env`, private keys, etc.).
- **Isolated parsing** &mdash; files over 1 KB are parsed in a child process with time and memory limits.
- **Explicit workspace trust** &mdash; language servers that can execute project build code stay disabled unless you set `FCG_LSP_TRUST_WORKSPACE=1`.

See [SECURITY.md](SECURITY.md) for the full threat model and reporting instructions.

---

## CLI reference

<details>
<summary><strong>Every command</strong></summary>

```bash
fcg index [PATH] [--scip FILE...]                                 # Build or sync index (optional SCIP overlay; alias: sync)
fcg init [PATH] [--force] [--no-index]                            # Scaffold .fcg.toml + .fcgignore and index
fcg watch [PATH]                                                  # Foreground OS file watcher with live sync logs
fcg ui [PATH] [--target SYM] [--hops 2] [--open]                  # Interactive HTML5 Canvas graph explorer
fcg ui [PATH] --mermaid [--target SYM] [--hops 2] [--file-level]  # Export sanitized Mermaid diagram
fcg status [PATH] [--json]                                        # Worktree ID, CAS path, file count, disk MB
fcg stats [PATH] [--reset] [--json]                               # Local token-savings telemetry
fcg clean [PATH] [--all-cas] [--prune-worktrees] [--json]         # Remove worktree index files / optional CAS / stale peers
fcg doctor [PATH]                                                 # Diagnose root, index health, config, and agents
fcg explore <QUERY> --path [PATH]                                 # Single-call exploration (entry points + code + callers/callees)
fcg find <QUERY> --path [PATH] [--kind K] [--limit N] [--exact]   # Hybrid symbol + filename + trigram/BM25 search
fcg refs <TARGET> --path [PATH] [--access A] [--limit N]          # Syntax-aware read, write & declaration sites
fcg outline <FILE...> --repo [PATH] [--depth N] [--compact]       # Compact signatures + line ranges
fcg slice <SPAN...> --repo [PATH] [--context N]                   # Exact line/symbol reader (FD-confined)
fcg impact <TARGET> --path [PATH] [--direction D] [--hops N]      # Ranked callers/callees (supports --bundle, --limit)
fcg trace <FROM> <TO> --path [PATH] [--max-hops N]                # Shortest cross-file/cross-bridge paths
fcg affected (<git:ref> | <PATHS...>) [--stdin]                   # Direct and transitive affected test files
fcg plan <QUERY> --path [PATH] [--hops N]                         # Token-budgeted pre-edit design brief
fcg diff [PATHS...] [--ref GIT_REF] [--summary]                   # Changed hunks annotated with enclosing symbols
fcg conflicts [FILES...] [--context N]                            # Merge conflict hunks
fcg overlap [PEER]                                                # Semantic collisions with sibling git worktrees
fcg api-diff [REF_RANGE] --path [PATH]                            # Exported API surface diff
fcg hotspots [PATH] [--limit N] [--blame FILE]                    # Git churn x fan-in hotspots & blame summary
fcg communities [PATH] [--min-size N]                             # Deterministic label-propagation clustering
fcg review [GIT_REF] --path [PATH] [--markdown]                   # PR/diff risk briefing
fcg dead --path [PATH] [--exported-only] [--ignore GLOB]          # Unused non-test symbols
fcg cycles --path [PATH] [--fail-on-cycle]                        # Circular module import detection (Tarjan SCC)
fcg boundaries --path [PATH] [--check-edge A:B] [--check-cycles]  # Layer boundary checks via [[boundaries]]
fcg workspace <sync|status|find|impact|trace|affected>            # Multi-repo workspace graph commands
fcg enrich [PATH]                                                 # Cache LSP-verified call edges in cas-sem/
fcg verify-edit <TARGET> --body ...                               # Speculative in-memory LSP check (incl. callers)
fcg audit [PATH]                                                  # Static taint, empty-catch, async-lock & lock-cycle audit
fcg clones [PATH]                                                 # Alpha-renamed structural AST clone detection
fcg query <PATTERN> [--rewrite TMPL] [--apply]                    # Structural AST metavariable search & codemods
fcg edit <replace|insert-before|insert-after|delete|batch> [--verify-lsp] [--apply]
fcg lsp <status|diagnostics|hover|definition|references|implementations|types|calls|symbols|rename>
fcg lsp serve [PATH]                                              # Persistent JSON-RPC 2.0 stdio LSP broker
fcg bench [PATH] --symbol <NAME>                                  # Built-in reproducible benchmark
fcg mcp [PATH] [--explore-only] [--allow-edits] [--allow-analysis] # Start MCP stdio server (+ live watcher)
fcg install [TARGETS...] [--all] [--list] [--project|--local] [--no-rules] [--dry-run]
fcg uninstall [TARGETS...] [--all] [--project|--local] [--dry-run]
fcg update [--check] [--method auto|brew|cargo]                   # Check or install updates (alias: upgrade)
```

</details>

---

<p align="center">
  <a href="https://techdev009.github.io/fast-code-graph/blog/">Release blog</a> &nbsp;&middot;&nbsp;
  <a href="CHANGELOG.md">Changelog</a> &nbsp;&middot;&nbsp;
  <a href="CONTRIBUTING.md">Contributing</a> &nbsp;&middot;&nbsp;
  <a href="SECURITY.md">Security</a> &nbsp;&middot;&nbsp;
  <a href="LICENSE">MIT License</a>
</p>
