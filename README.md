<div align="center">

<img src="docs/assets/fcg-icon.svg" alt="" width="72" height="72">

# fcg

**Ask your code. Get lines, not files.**

A local code graph for your coding agent, your terminal and your editor, in one Rust binary.<br>
Local only: no account, no model.

[Website](https://techdev009.github.io/fast-code-graph) &middot; [Install](#install) &middot; [Features](#what-it-does) &middot; [Benchmarks](#benchmarks) &middot; [Releases](https://github.com/TechDev009/fast-code-graph/releases) &middot; [Security](SECURITY.md)

<img src="docs/assets/graph-explorer.webp" alt="The fcg graph explorer showing one function and the 43 symbols around it" width="900">

<sub><code>fcg ui --target build_with_overlays</code> on fcg's own source.</sub>

</div>

## Install

```bash
brew install TechDev009/tap/fcg
```

```bash
fcg install --all
```

The second command connects the AI agents found on your machine. It never pre-approves a tool.

<details>
<summary>Cargo, prebuilt binaries, source, uninstall</summary>

```bash
cargo install fcg-cli --locked
```

Archives for macOS (Apple Silicon and Intel), Linux (`x86_64`, `aarch64`) and Windows (`x86_64`) are on [GitHub Releases](https://github.com/TechDev009/fast-code-graph/releases); verify them against `SHA256SUMS.txt`, or inspect and run [`install.sh`](install.sh) / [`install.ps1`](install.ps1). With a signed-in GitHub CLI the scripts also verify the release's build attestation (`FCG_REQUIRE_ATTESTATION=1` makes that mandatory).

From source (Rust 1.91+):

```bash
git clone https://github.com/TechDev009/fast-code-graph.git && cd fast-code-graph && cargo build --release
```

Scoped setup and cleanup:

```bash
fcg install claude cursor windsurf gemini   # selected agents only
fcg install --all --no-rules                # MCP config only, no steering rules
fcg uninstall --all                         # revert every config and rule edit
fcg update --check                          # look for a newer release
```

</details>

## Powers IDE mode in Runrail

[Runrail Desktop](https://github.com/TechDev009/runrail-desktop) runs Claude Code, Codex, GitHub Copilot and other agents beside a full editor. Its IDE mode gets its code intelligence from fcg:

| In Runrail | What fcg does |
| :--- | :--- |
| Diagnostics, completion, formatting, hover, signature help, code actions | Bridges to your language servers (`fcg lsp serve`) |
| Go to definition, references, rename preview | Language server results, with rename shown before it is applied |
| Callers and outline panel | `fcg impact` and `fcg outline` |
| Impact badges in diff review | Who calls what the agent just changed |

fcg is installed separately and stays optional. Runrail says when it is missing.

![Runrail Desktop IDE mode with file tree, editor, terminal, agent thread and the FCG Graph status](docs/assets/runrail-ide.webp)

<sub>Runrail Desktop's IDE mode, shown with its sample project.</sub>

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

## What it does

### Four tools for your agent

| Tool | The question it answers |
| :--- | :--- |
| `fcg_find` | Where is this symbol, string or config key? |
| `fcg_impact` | What calls this, what does it call, and what breaks if it changes? |
| `fcg_slice` | Show exactly this function or these lines. |
| `fcg_explore` | Entry points, code and callers for a task, in one call. |

All four are read-only and cost about a thousand tokens of schema per request. `--explore-only` exposes one. `--allow-edits` adds four more (symbol edits, rename, definition, diagnostics) and `--allow-analysis` three (audit, clone detection, structural query).

```text
$ fcg impact base_names --hops 1
crates/fcg-core/src/graph/build.rs: imports, build_with_overlays:55

$ fcg affected crates/fcg-core/src/graph/inherit.rs
# fcg_affected changed=1 affected=32 (direct=2, transitive=30, max_hops=12)
```

### Understand a codebase

| Command | What you get |
| :--- | :--- |
| `explore` | Entry points, sliced code and callers/callees in one call |
| `find`, `refs` | Symbol, filename and full-text search; every read and write of a field |
| `outline`, `slice` | Signatures without bodies; exact line spans or one function |
| `impact`, `trace` | Ranked blast radius; shortest path between two symbols |
| `ui` | Interactive graph in one HTML file, or a Mermaid diagram |

### Follow calls across languages

Text search stops where one language calls another. fcg links them: Tauri `invoke` to the Rust command, HTTP calls to Express, Axum, FastAPI, Django, Rails, Go and Next.js handlers, gRPC, GraphQL and tRPC clients to resolvers, NestJS and Spring injection, events and front-end navigation. `fcg workspace` does the same across several repositories.

### Change code with a safety net

| Command | What you get |
| :--- | :--- |
| `affected` | The tests a change reaches, for CI test selection |
| `review` | A risk briefing for a diff: blast radius, changed exports and routes, untested symbols |
| `api-diff` | Public signatures added, removed or changed since a ref |
| `diff`, `conflicts`, `overlap` | Hunks with their enclosing symbol; merge conflicts; collisions between worktrees |
| `edit`, `verify-edit` | Replace, insert or delete by symbol name, previewed, syntax-checked and optionally type-checked before it touches disk |
| `plan` | A token-budgeted design brief before editing |

### Keep it healthy

| Command | What you get |
| :--- | :--- |
| `audit` | Taint, empty catch, async lock and lock-cycle findings |
| `clones` | Copied code, even with variables renamed |
| `dead`, `cycles` | Unused symbols; circular imports |
| `boundaries` | Layer rules from `.fcg.toml`, checkable in CI |
| `hotspots`, `communities` | Churn times fan-in; how the files cluster |
| `query` | Structural search and codemods over syntax trees |

### Fits where you work

- **14 agents:** Claude Code, Claude Desktop, Cursor, Windsurf, Gemini CLI, Codex CLI, VS Code, OpenCode, Zed, Cline, Roo Code, Continue, Kiro, Amp.
- **Editors:** [Runrail IDE mode](#powers-ide-mode-in-runrail) and a [VS Code extension](editors/vscode/).
- **CI:** a [GitHub Action](.github/actions/fcg-pr-gate) that runs the risk briefing, audit, boundary and cycle checks on a pull request.
- **Worktrees:** parallel agents share one content-addressed cache instead of re-indexing.
- **Live:** the MCP server watches files; `fcg watch` does it on its own.
- **Precision when you want it:** `fcg enrich` confirms uncertain links with a language server, and `fcg index --scip` imports compiler indexes.

**Languages:** syntax trees for TypeScript, TSX, JavaScript, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, Kotlin, Swift, Zig, HTML, CSS, Scala, Elixir, Lua and Haskell, plus Svelte, Vue, Astro, notebooks, SQL, Prisma, Protobuf, GraphQL, Terraform and config files. The language-server bridge covers 36 languages.

## Benchmarks

20 repositories across 15 languages, drawn at random and not used to tune fcg. 763 functions asked, network removed. In short: fcg `impact` finds as many callers as CodeGraph `callers`, names slightly fewer wrong files, and indexes faster in far less memory.

![Benchmark on twenty randomly drawn repositories](docs/assets/benchmark-card.png)

| Query | Callers found | Real | Right source | Tokens per answer | Index all 20 | Peak memory |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| fcg impact | 79.1% | 97.0% | 94.3% | 57 | 15.54 s | 107 MB |
| CodeGraph callers | 79.3% | 96.3% | 93.1% | 58 | 115.69 s | 725 MB |
| fcg explore | 84.9% | 63.3% | 93.1% | 316 | 16.08 s | 106 MB |
| CodeGraph explore | 80.3% | 68.7% | 97.3% | 393 | 120.59 s | 724 MB |
| code-review-graph | 80.8% | 93.2% | 80.4% | 849 | 172.27 s | 243 MB |
| codebase-memory-mcp | 63.5% | 93.0% (19 of 20) | 83.0% | 115 | 101.37 s | 249 MB |
| Narsil | 29.6% | 94.7% (11 of 20) | 88.1% | 36 | 16.05 s | 136 MB |

<details>
<summary>Callers found, by language (one or two repositories each)</summary>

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

**Where other tools do better** (repositories on which each beat fcg `impact`)

- More callers found: CodeGraph explore on 11, CodeGraph callers on 11, code-review-graph on 10, codebase-memory-mcp on 7, Narsil on 3 of 20.
- More of the named files real: codebase-memory-mcp on 7, code-review-graph on 5, Narsil on 4, CodeGraph callers on 3 of 20.
- Right source more often: CodeGraph explore on 12, Narsil on 9, CodeGraph callers on 9, codebase-memory-mcp on 5, code-review-graph on 1 of 20.
- Faster indexing: Narsil on 7 of 20.
- Shorter caller answers: Narsil on 14, CodeGraph callers on 12, codebase-memory-mcp on 1 of 20.
- Less memory: Narsil on 3, code-review-graph on 1 of 20.
- Smaller index on disk: Narsil on 20, CodeGraph explore on 2, CodeGraph callers on 2 of 20.
- Smaller tool schema: CodeGraph explore on 20 of 20.
- fcg impact trails CodeGraph callers by ten points or more on Lua (42% against 84%), Swift (70% against 94%), TypeScript (75% against 92%), Scala (70% against 83%).

Per-repository numbers and method: [bench/WIDE.md](bench/WIDE.md) &middot; [the run](https://github.com/TechDev009/fast-code-graph/actions/runs/51383846349). Repositories: [curl](https://github.com/curl/curl), [AutoFixture](https://github.com/AutoFixture/AutoFixture), [re2](https://github.com/google/re2), [zap](https://github.com/uber-go/zap), [gson](https://github.com/google/gson), [retrofit](https://github.com/square/retrofit), [moment](https://github.com/moment/moment), [pdf.js](https://github.com/mozilla/pdf.js), [ktor](https://github.com/ktorio/ktor), [okio](https://github.com/square/okio), [snacks.nvim](https://github.com/folke/snacks.nvim), [flysystem](https://github.com/thephpleague/flysystem), [aiohttp](https://github.com/aio-libs/aiohttp), [fastapi](https://github.com/fastapi/fastapi), [devise](https://github.com/heartcombo/devise), [jekyll](https://github.com/jekyll/jekyll), [bat](https://github.com/sharkdp/bat), [fs2](https://github.com/typelevel/fs2), [RxSwift](https://github.com/ReactiveX/RxSwift), [typeorm](https://github.com/typeorm/typeorm).

## Security

fcg is meant to be pointed at code you have not read: no network calls from the indexer or MCP server, read-only default tools, refused path traversal and secret files, parsing of files over 1 KB in a child process with time and memory limits, and no language server that can run project build code unless you set `FCG_LSP_TRUST_WORKSPACE=1`. See [SECURITY.md](SECURITY.md).

## CLI reference

<details>
<summary>Every command</summary>

```bash
fcg index [PATH] [--scip FILE...]                  # Build or sync index (optional SCIP overlay; alias: sync)
fcg init [PATH] [--force] [--no-index]             # Scaffold .fcg.toml + .fcgignore and index
fcg watch [PATH]                                   # Foreground OS file watcher with live sync logs
fcg ui [PATH] [--target SYM] [--hops 2] [--open]   # Interactive HTML5 Canvas graph explorer
fcg ui [PATH] --mermaid [--target SYM] [--hops 2]  # Export sanitized Mermaid diagram
fcg status [PATH] [--json]                         # Worktree ID, CAS path, file count, disk MB
fcg stats [PATH]                                   # Local token-savings telemetry
fcg clean [PATH] [--all-cas]                       # Remove worktree index files (and optional CAS)
fcg doctor [PATH]                                  # Diagnose root, index health, config, and agents
fcg explore <QUERY> --path [PATH]                  # Single-call exploration
fcg find <QUERY> --path [PATH] [--limit N]         # Hybrid symbol + filename + trigram/BM25 search
fcg refs <TARGET> --path [PATH]                    # Syntax-aware read, write & declaration sites
fcg outline <FILE...> --repo [PATH]                # Compact signatures + line ranges
fcg slice <SPAN...> --repo [PATH]                  # Exact line/symbol reader (FD-confined)
fcg impact <TARGET> --path [PATH] [--limit N]      # Ranked callers/callees
fcg trace <FROM> <TO> --path [PATH]                # Shortest cross-file/cross-bridge paths
fcg affected (<git:ref> | <PATHS...>) [--stdin]    # Direct and transitive affected test files
fcg plan <QUERY> --path [PATH]                     # Token-budgeted design/change plan
fcg diff [PATHS...] [--ref GIT_REF]                # Changed hunks with enclosing symbols
fcg conflicts [FILES...]                           # Merge conflict hunks
fcg overlap [PEER]                                 # Collisions with sibling git worktrees
fcg api-diff <REF_RANGE> --path [PATH]             # Exported API surface diff
fcg hotspots [PATH] [--limit N] [--blame FILE]     # Git churn x fan-in hotspots & blame summary
fcg communities [PATH] [--min-size N]              # Deterministic label-propagation clustering
fcg review [GIT_REF] --path [PATH] [--markdown]    # PR/diff risk briefing
fcg dead --path [PATH] [--exported-only]           # Unused non-test symbols
fcg cycles --path [PATH] [--fail-on-cycle]         # Circular module import detection (Tarjan SCC)
fcg boundaries --path [PATH] [--check-edge A B]    # Layer boundary checks via [[boundaries]]
fcg workspace <sync|status|find|impact|trace|affected> # members: inside the folder or sibling projects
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

[Changelog](CHANGELOG.md) &middot; [Contributing](CONTRIBUTING.md) &middot; [MIT License](LICENSE)
