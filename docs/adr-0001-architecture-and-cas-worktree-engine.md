# ADR-0001: Standalone Rust Architecture, CAS Worktree Engine & MCP Distribution

- **Status:** Accepted
- **Date:** 2026-12-14
- **Repo:** `fast-code-graph` (`fcg`)
- **Primary Benchmark Target:** `/Users/a2/Desktop/apps/nifra` (4,600+ mixed TS/TSX/Rust/Svelte/Vue/JSON/TOML/MD files)

---

## 1. Context & Problem Statement

Existing code-graph MCP tools (such as `code-review-graph` and `serena`) fail on large, multi-language monorepos and active `git worktree` workflows in four measurable ways. A forensic inspection of `/Users/a2/Desktop/apps/nifra/.code-review-graph/graph.db` (757 MB on disk, 184,806 SQLite 4 KB pages) revealed:

| Failure Mode | Observed Evidence in `nifra/.code-review-graph/graph.db` | Impact on Coding Agents |
|---|---|---|
| **Severe storage bloat** | **627.5 MB (83%)** is the `edges` table (173.9 MB, 515,773 rows) + 8 B-tree indexes (453.6 MB). Every edge repeats 3 full absolute path strings (`source_qualified`, `target_qualified`, `file_path`; 171–245 B/row). | Slow cold/warm queries, bloated disk, WAL lock stalls. |
| **Broken worktree sharing** | Every row hardcodes `/Users/a2/Desktop/apps/nifra/...`. | Every `git worktree` forces a full re-parse and another ~750 MB DB. |
| **Blind spots across non-TS files** | Compared to `git ls-files`: **293/293** `.md`/`.mdx`, **278/284** `.json`, **28/28** `.toml`, **20/21** `.yml`, **16/38** `.rs`, and **104/104** no-ext/`.txt`/`.css`/`.grit` files are missing. | Agents fall back to slow `grep` + full-file reads, burning tokens. |
| **Token-heavy tool responses** | Verbose JSON objects + 170,632 `TESTED_BY` edges mixed into caller queries. | Context window fills with boilerplate keys, test noise, and whole files. |

---

## 2. Architectural Decisions

### 2.1 Standalone Pure-Rust Repo (Inverted Dependency Direction)
`fast-code-graph` lives in its own pure-Rust Cargo workspace with **zero dependency on Nifra** (or Node/Bun/Python).
- Any repository (TypeScript, Rust, Python, Go, monorepo) can install a single static binary (`fcg`).
- Nifra can optionally consume `fcg` later via `.mcp.json` or an optional CLI wrapper without bloating `native/nifra-engine` (`nifra_napi.node`) or coupling release cycles.

### 2.2 Content-Addressed Storage (CAS) for Instant Worktrees
We decouple **file parsing** (keyed by content hash `blake3[32]`) from **worktree graph assembly** (keyed by repo-relative paths):

```text
<git-common-dir>/fcg/
├── cas.redb                  # Shared across ALL linked worktrees
│   ├── blob_ast              # blake3 -> rkyv(ParsedFile: path-independent local IR)
│   └── blob_trigrams         # blake3 -> rkyv(Vec<u32> sorted unique trigrams)
└── worktrees/
    └── <worktree-id>/        # blake3(canonical_worktree_root)[..8]
        ├── manifest.redb     # rel_path -> (mtime_ns, size, blake3[32], flags)
        ├── graph.csr         # mmap'd interned StringPool + forward/reverse CSR edges
        └── trigram.idx       # mmap'd Roaring bitmap posting lists
```

- **Instant worktrees:** Spinning up a new worktree hashes files in parallel (`rayon` + `blake3`), hits `cas.redb` for ~99.9% of blobs, and only parses dirty/unseen files.
- **50–90x smaller disk footprint:** Replacing raw path strings in edges with `u32` `FileId`/`SymbolId` in packed CSR arrays shrinks 515k edges from **627.5 MB** to **~6–10 MB** (total index target: **<25 MB** for `nifra`).
- **Lock-free reads, atomic swaps:** Writers build new `graph.csr.tmp.<pid>` / `trigram.idx.tmp.<pid>` and atomically `rename()` over the active file. Concurrent MCP readers use `memmap2` without blocking on SQLite write locks.

### 2.3 Two-Tier Indexing ("Find Anything")
1. **Tier 1 — Universal Trigram + Structured Index:** Every non-binary text file (`.md`, `.json`, `.toml`, `.yml`, `.grit`, `.css`, `.env.example`, no-ext) is indexed into Roaring-bitmap trigram posting lists plus lightweight structural symbols (headings, top-level keys, scripts).
2. **Tier 2 — Tree-sitter AST + Call/Import Graph:** Supported code languages (TS, TSX, JS, MJS, Rust, Svelte/Vue `<script>`) extract typed symbols, signatures, line ranges, imports, calls, and inheritance/trait edges (detailed in [ADR-0002](./adr-0002-tree-sitter-extraction-and-edge-resolution.md)).

### 2.4 Minimal-Token MCP Tool Surface
All 5 MCP tools are strictly **read-only** (`readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`) and enforce a hard `maxTokens` budget (`bytes / 3.8` conservative estimator) with a compact pipe-delimited default wire format (optional `json: true` for scripts):

| Tool | Inputs | Default Output & Token Strategy |
|---|---|---|
| `fcg_find` | `query`, `kind?` (`symbol\|file\|text\|all`), `pathPrefix?`, `maxTokens?` (600) | Hybrid symbol + trigram ranked hits; 1 line per hit (`score \| kind \| path:lines \| symbol`). |
| `fcg_outline` | `paths[]` (1–10), `depth?` (1–2), `maxTokens?` (800) | File skeletons: exported/top-level signatures + `[start-end]` line spans only, zero function bodies. |
| `fcg_impact` | `target` (`symbol\|path\|git:HEAD`), `direction?` (`callers\|callees\|both`), `hops?` (2), `includeTests?` (`false`), `maxTokens?` (1000) | Hub-dampened BFS blast radius. Excludes `TESTED_BY` noise by default; returns exact line spans. |
| `fcg_slice` | `spans[]` (`path:start-end` or `symbolId`), `contextLines?` (2), `maxTokens?` (1200) | Reads only the exact symbol spans needed instead of 600-line files. |
| `fcg_status` | `dir?` | ~60-token health check: indexed files, CAS hit %, dirty files, index size MB, last sync ms. |

Example compact output (`fcg_impact`):
```text
# fcg_impact target=withToolMeta hops=2 (6/41, ~240 tok)
# fmt: hop | score | edge | path:lines | symbol | sig
1 | 0.98 | CALLS | packages/cli/src/mcp.ts:142-158 | registerProjectTools | (server, root) => void
1 | 0.91 | CALLS | packages/cli/src/mcp-exec.ts:88-104 | resolveToolAnnotations | (name: string) => McpToolAnnotations
2 | 0.74 | IMPORTS | packages/cli/src/cli.ts:410-425 | runMcpCommand | (args: CliArgs) => Promise<void>
# omitted: 35 (28 tests hidden; pass includeTests=true or hops=3)
```

---

## 3. Distribution Decision: Pure Rust MCP `stdio` Binary vs. NAPI-RS Wrapper

| Dimension | Pure Rust `stdio` Binary (`fcg mcp`) | NAPI-RS Native Addon (`@fcg/native`) |
|---|---|---|
| **Host compatibility** | Works with **every** MCP client (Claude Code, Cursor, Codex, Windsurf, Pi, Zed, Gemini CLI) via a single command in `.mcp.json`. | Only usable inside Node.js / Bun processes; still needs a JS MCP server wrapper to talk to editors. |
| **Runtime dependencies** | **Zero.** Single static binary (~8–15 MB). No Node, Bun, Python, or ABI mismatch issues. | Requires Node/Bun runtime + matching N-API ABI; complicates Python/Go/Rust-only repos. |
| **Startup & query latency** | **~2–5 ms** cold process start; **<2 ms** mmap query once warm (`stdio` stays resident for the whole agent session). | **<0.5 ms** in-process call if host is already Bun/Node; no meaningful advantage over persistent `stdio` MCP. |
| **Distribution channels** | `cargo install`, Homebrew tap, GitHub Release binaries, **and** thin `npx` launcher (`optionalDependencies` platform binaries like `esbuild`/`biome`/`oxc`). | npm-only (`optionalDependencies` `.node` prebuilds per OS/arch). |
| **Maintenance burden** | Low: one Rust workspace, standard `cargo-dist` / GitHub Actions release matrix. | Higher: cross-compiling `.node` cdylibs, JS/TS type bindings, and Node vs Bun N-API quirks. |

### Verdict
**Ship the pure Rust `stdio` binary first** (`fcg` CLI + `fcg mcp` stdio server), distributed via GitHub Releases, Homebrew, Cargo, and an optional thin npm wrapper package (the exact pattern used by `biome`, `ripgrep`, and `esbuild`).

Only add a thin `crates/fcg-napi` crate **later** if a JS/TS host (such as `@nifrajs/cli` running in-process checks) specifically needs direct programmatic graph queries without spawning a subprocess. Because `crates/fcg-core` is a pure Rust library with zero MCP/CLI coupling, adding NAPI-RS later is a ~200-line wrapper with zero core refactoring.

---

## 4. Non-Negotiable Guardrails

1. **Atomic swaps only:** Never mutate `graph.csr` or `trigram.idx` in place; write `.tmp.<pid>` and `rename()`.
2. **Dirty-file freshness:** Before serving any query, stat-check `(mtime_ns, size)` against `manifest.redb` (or consume `notify` watcher events) and re-parse changed files in-memory/overlay before answering — never return stale line numbers.
3. **File size & binary caps:** Skip NUL-byte binaries and files >2 MB (configurable via `.fcg.toml`); exclude lockfiles/build outputs (`node_modules/`, `target/`, `dist/`, `bun.lock`) from AST parsing while allowing opt-in trigram indexing.
4. **No secret leakage:** Respect `.gitignore` by default (including `.env` files); allow explicit opt-in include patterns in `.fcg.toml` for gitignored generated types if needed.
