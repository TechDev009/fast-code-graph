<div align="center">

<img src="docs/assets/fcg-icon.svg" alt="" width="64" height="64">

# fcg

**Ask your code. Get lines, not files.**

A local code graph for AI coding agents, in one Rust binary.

[Website](https://techdev009.github.io/fast-code-graph) &middot; [Releases](https://github.com/TechDev009/fast-code-graph/releases) &middot; [Benchmarks](#benchmarks) &middot; [Security](SECURITY.md) &middot; [MIT](LICENSE)

</div>

fcg indexes your repository and answers the questions an agent otherwise answers by reading whole files: where a symbol is, who calls it, what its body is, and what a change touches. No network, no account, no model.

```text
$ fcg find get_environment_proxies
1.00 | fn | httpx/_utils.py:30 | def get_environment_proxies() -> dict[str, str | None]

$ fcg impact get_environment_proxies --hops 1
httpx/_client.py: imports, _get_proxy_map:239

$ fcg slice get_environment_proxies
--- httpx/_utils.py:28-78 ---
  37 |     proxy_info = getproxies()
  38 |     mounts: dict[str, str | None] = {}
  39 |
  40 |     for scheme in ("http", "https", "all"):
  41 |         if proxy_info.get(scheme):
  42 |             hostname = proxy_info[scheme]
```

## Install

```bash
brew install TechDev009/tap/fcg
```

```bash
fcg install --all
```

The second command connects the AI agents found on your machine. It never pre-approves a tool.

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

## The four tools

| Tool | The question it answers |
| :--- | :--- |
| `fcg_find` | Where is this symbol, string or config key? |
| `fcg_impact` | What calls this, what does it call, and what breaks if it changes? |
| `fcg_slice` | Show exactly this function or these lines. |
| `fcg_explore` | Give me the entry points, code and callers for a task in one call. |

They are read-only and cost about a thousand tokens of schema per request. `--explore-only` exposes one tool. `--allow-edits` adds syntax-checked symbol edits and LSP rename, definition and diagnostics; `--allow-analysis` adds audit, clone detection and structural queries.

## Benchmarks

![Benchmark on five randomly drawn repositories](docs/assets/benchmark-card.png)

Five repositories drawn at random: [hyper](https://crates.io/crates/hyper), [syn](https://crates.io/crates/syn), [marshmallow](https://pypi.org/project/marshmallow/), [httpx](https://pypi.org/project/httpx/), [zod](https://github.com/colinhacks/zod). Averages over the five; indexing time is the total.

| Tool | Callers found | Callers that are real | Right source returned | Time to index all five | Tokens per caller answer | Peak memory |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| fcg | 92.3% | 98.5% | 95.5% | 1.7 s | 35 | 50 MB |
| CodeGraph | 94.7% | 81.8% | 98.0% | 14.4 s | 342 | 468 MB |
| codebase-memory-mcp | 67.3% | 95.0% | 97.5% | 13.0 s | 95 | 151 MB |
| Narsil | 58.8% | 96.8% | 99.0% | 1.6 s | 37 | 92 MB |
| Serena | 81.7% (3 of 5) | 96.5% (3 of 5) | 79.8% | 39.6 s | 161 (3 of 5) | 924 MB |
| code-review-graph | 77.2% | 97.5% | 77.8% | 20.2 s | 592 | 201 MB |

**Where other tools do better**

- Caller recall: Narsil on hyper, syn; CodeGraph on syn, zod; codebase-memory-mcp on syn; Serena on zod; code-review-graph on zod.
- Caller precision: Serena on zod.
- Right source: Narsil on hyper, syn, zod; codebase-memory-mcp on syn, zod; CodeGraph on zod.
- Faster indexing: Narsil on syn, zod.
- Shorter caller answers: Narsil on marshmallow, zod.
- Less memory: Narsil on zod.
- Smaller index: Narsil on hyper, syn, httpx, zod.
- Smaller tool schema: CodeGraph on all five.

Per-repository numbers and method: [bench/COMPARE.md](bench/COMPARE.md).

## What else is in the binary

- **Languages:** syntax trees for TypeScript, TSX, JavaScript, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, Kotlin, Swift, Zig, HTML, CSS, Scala, Elixir, Lua and Haskell, plus Svelte, Vue, Astro, notebooks, SQL, Prisma, Protobuf, GraphQL, Terraform and config files.
- **Language servers:** an optional bridge for 36 languages. `fcg enrich` uses it to confirm uncertain call edges.
- **Change risk:** `affected`, `api-diff`, `hotspots`, `cycles`, `boundaries`, `dead`, `review`, `plan`.
- **Worktrees:** git worktrees share one content-addressed cache.
- **Agents:** Claude Code, Claude Desktop, Cursor, Windsurf, Gemini CLI, Codex CLI, VS Code, OpenCode, Zed, Cline, Roo Code, Continue, Kiro, Amp. A VS Code extension is in [`editors/vscode/`](editors/vscode/).

## Security

fcg is meant to be pointed at code you have not read: no network calls from the indexer or MCP server, read-only default tools, refused path traversal and secret files, parsing of files over 1 KB in a child process with time and memory limits, and no language server that can run project build code unless you set `FCG_LSP_TRUST_WORKSPACE=1`. See [SECURITY.md](SECURITY.md).

## CLI reference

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
fcg impact <TARGET> --path [PATH] [--limit N]      # Ranked callers/callees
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

[Changelog](CHANGELOG.md) &middot; [Contributing](CONTRIBUTING.md) &middot; [MIT License](LICENSE)
