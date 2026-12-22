<div align="center">

<img src="docs/assets/fcg-icon.svg" alt="" width="64" height="64">

# fcg

**Ask your code. Get lines, not files.**

A local code graph for AI coding agents, in one Rust binary.

[Website](https://techdev009.github.io/fast-code-graph) &middot; [Releases](https://github.com/TechDev009/fast-code-graph/releases) &middot; [Benchmarks](#benchmarks) &middot; [Security](SECURITY.md) &middot; [MIT](LICENSE)

</div>

fcg indexes your repository and answers the questions an agent otherwise answers by reading whole files: where a symbol is, who calls it, what its body is, and what a change touches. No network, no account, no model.

```text
$ fcg find try_acquire_owned
1.00 | method | src/sync/semaphore.rs:999 | pub fn try_acquire_owned(self: Arc<Self>) -> ...

$ fcg impact try_acquire_owned --hops 1 --include-tests
1 | 0.55 | TESTED_BY | tests/sync_panic.rs:233-246            | semaphore_merge_unrelated_owned_permits
1 | 0.55 | TESTED_BY | tests/sync_semaphore_owned.rs:109-115  | merge_unrelated_permits
1 | 0.26 | TESTED_BY | tests/sync_semaphore.rs:79-110         | close_drops_wakers_outside_lock

$ fcg slice try_acquire_owned
--- src/sync/semaphore.rs:999-1007 ---
pub fn try_acquire_owned(self: Arc<Self>) -> Result<OwnedSemaphorePermit, TryAcquireError> {
    match self.ll_sem.try_acquire(1) {
        Ok(()) => Ok(OwnedSemaphorePermit {
            sem: self,
            permits: 1,
        }),
        Err(e) => Err(e),
    }
}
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

Every tool got the same questions over MCP on one Mac (arm64 macOS 15.6.1, 16 cores), with the network blocked: CodeGraph 1.6.7, codebase-memory-mcp 0.13.0, Narsil 1.9.0, Serena 2.1.0 and code-review-graph 2.4.0.1. Bold marks the best in a column.

### Who calls this? Repositories fcg was not tuned on

Each cell is recall / precision of the calling files.

| Tool | rayon (Rust) | rich (Python) |
| :--- | ---: | ---: |
| fcg | 57% / **100%** | 98% / 95% |
| CodeGraph | **100%** / 83% | **100%** / 82% |
| codebase-memory-mcp | 79% / **100%** | 66% / **100%** |
| Narsil | 95% / **100%** | 25% / 97% |
| Serena | n/a | n/a |
| code-review-graph | 75% / **100%** | 84% / 93% |

### Who calls this? Repositories used while fixing fcg

| Tool | tokio (Rust) | sqlalchemy (Python) | nifra (TypeScript) |
| :--- | ---: | ---: | ---: |
| fcg | **87%** / 98% | 92% / 92% | 96% / 86% |
| CodeGraph | 68% / 48% | **100%** / 70% | **99%** / 59% |
| codebase-memory-mcp | 61% / 99% | 66% / **100%** | 92% / **87%** |
| Narsil | 76% / **100%** | 13% / **100%** | 62% / 82% |
| Serena | n/a | n/a | 90% / 76% |
| code-review-graph | 56% / **100%** | 59% / 79% | **99%** / **87%** |

### Find it, then read it

Each cell is the share of symbols found / returned with the right source.

| Tool | rayon (Rust) | rich (Python) | tokio (Rust) | sqlalchemy (Python) | nifra (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | **100%** / **100%** | **100%** / 98% | **100%** / **100%** | **100%** / **100%** | **100%** / 98% |
| CodeGraph | **100%** / **100%** | **100%** / **100%** | 98% / 80% | **100%** / **100%** | **100%** / **100%** |
| codebase-memory-mcp | **100%** / **100%** | **100%** / **100%** | 80% / 80% | **100%** / **100%** | **100%** / 85% |
| Narsil | **100%** / **100%** | **100%** / **100%** | 80% / 80% | **100%** / **100%** | **100%** / 98% |
| Serena | n/a | n/a | n/a | n/a | **100%** / 82% |
| code-review-graph | **100%** / 80% | **100%** / 12% | 80% / 75% | **100%** / 75% | **100%** / 72% |

### What it costs, on the largest repository (nifra, 3,956 files)

| Tool | Index | Re-index | Callers query | Callers answer, tokens | Peak memory | Disk |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| fcg | **3.8 s** | **203 ms** | **0.36 ms** | 164 | **483 MB** | 69 MB |
| CodeGraph | 31.4 s | 1.1 s | 15 ms | 442 | 3.2 GB | 288 MB |
| codebase-memory-mcp | 11.4 s | 1.2 s | 13 ms | 134 | 722 MB | 394 MB |
| Narsil | n/a | n/a | 1.75 ms | **84** | 522 MB | **25 MB** |
| Serena | n/a | n/a | 317 ms | 686 | 4.9 GB | 226 MB |
| code-review-graph | 37.4 s | 1.5 s | 26 ms | 1,392 | 571 MB | 1.0 GB |

### Where other tools do better

- Caller recall: CodeGraph on rayon, rich, sqlalchemy, nifra; codebase-memory-mcp on rayon; Narsil on rayon; code-review-graph on rayon, nifra.
- Caller precision: codebase-memory-mcp on rich, tokio, sqlalchemy, nifra; Narsil on rich, tokio, sqlalchemy; code-review-graph on tokio, nifra.
- Returning the right source: CodeGraph on rich, nifra; codebase-memory-mcp on rich; Narsil on rich.
- Index size on disk: Narsil on rayon, rich, tokio, sqlalchemy, nifra; Serena on rayon, rich, tokio, sqlalchemy.
- Shorter caller answers: Narsil on rich, tokio, sqlalchemy, nifra; codebase-memory-mcp on nifra.
- Smaller tool schema: CodeGraph on rayon, rich, tokio, sqlalchemy, nifra.

### What each one is

| Tool | Licence | MCP tools | Schema tokens | Finds text in docs and config |
| :--- | ---: | ---: | ---: | ---: |
| fcg | MIT | 4 | 986 | yes |
| CodeGraph | MIT | 1 | 500 | no |
| codebase-memory-mcp | MIT | 17 | 5,847 | partly |
| Narsil | Apache-2.0 | 65 | 7,703 | no |
| Serena | GPL-3.0-or-later | 21 | 6,569 | not tested |
| code-review-graph | MIT | 30 | 11,313 | no text search |

### How to read these numbers

- fcg was measured from source after 0.10.0, with resolver fixes that are not in a release yet. The released 0.10.0 finds fewer callers.
- The answer key is a text search, not a compiler: 40 functions per repository that are defined once, and the files that call them, with comments, strings and standard-library calls removed. Its misses count against every tool alike.
- fcg was fixed using tokio, sqlalchemy and nifra. Its scores there are optimistic; rayon and rich were not looked at while fixing it, and are the better guide.
- CodeGraph answers with one tool that returns surrounding source as well, so its precision is understated here.
- Serena needs a language server per language. Rust and Python ones were not available offline, so those cells are n/a, not zero.
- Timings are single runs on a machine in use (load average from 6 to 55 on 16 cores), and repeated runs varied by up to a factor of two. Read them as rough.
- Narsil indexes while it serves, so its index time is not comparable and is left out.
- Accuracy was measured with default settings, test callers included where a tool hides them by default.

Full method: [bench/COMPARE.md](bench/COMPARE.md).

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

[Changelog](CHANGELOG.md) &middot; [Contributing](CONTRIBUTING.md) &middot; [MIT License](LICENSE)
