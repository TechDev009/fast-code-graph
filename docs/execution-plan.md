# Execution Plan: `fast-code-graph` (`fcg`)

- **Goal:** Build a standalone, pure-Rust code indexer + MCP `stdio` server that indexes **every** text file in a repository, shares worktree state via Content-Addressed Storage (CAS), runs in milliseconds, and cuts coding-agent token usage by **80–95%** compared to `code-review-graph` and raw `rg`/file-read workflows.
- **Benchmark Repo:** `/Users/a2/Desktop/apps/nifra` (baseline to beat: 757 MB `.code-review-graph/graph.db`, 600+ missed non-TS files, zero worktree sharing).

---

## Cargo Workspace Layout

```text
fast-code-graph/
├── Cargo.toml                  # Workspace root (edition 2021, MSRV 1.85+, clippy::all + perf deny)
├── docs/
│   ├── adr-0001-architecture-and-cas-worktree-engine.md
│   ├── adr-0002-tree-sitter-extraction-and-edge-resolution.md
│   └── execution-plan.md
├── crates/
│   ├── fcg-core/               # Pure Rust library: walker, git-worktree, CAS, extractors, trigram, CSR graph, budget
│   ├── fcg-mcp/                # Native Rust MCP stdio server (JSON-RPC 2.0, zero Node/Bun/Python)
│   └── fcg-cli/                # Single static binary `fcg`: `index`, `find`, `outline`, `impact`, `slice`, `status`, `mcp`, `bench`
└── benches/
    └── nifra_benchmark.rs      # Reproducible benchmark harness targeting /Users/a2/Desktop/apps/nifra
```

---

## Performance & Quality Targets (Hard Gates)

| Metric | `code-review-graph` (`nifra`) | `fcg` Target Gate |
|---|---|---|
| Total index disk size (`nifra`) | 757 MB | **< 25 MB** (>30x smaller) |
| Cold full index (`nifra`, ~4,600 files) | ~30–60 s | **< 1.5 s** |
| New `git worktree` sync (99.9% unchanged) | Full re-index + 757 MB dup | **< 100 ms** + < 2 MB delta |
| Single-file incremental edit update | ~500 ms–2 s | **< 15 ms** |
| `fcg_find` / `fcg_impact` query latency | ~50–300 ms | **< 5 ms** (mmap'd CSR + Roaring) |
| Tracked text file coverage (`nifra`) | ~85% (misses MD/JSON/TOML/YML/RS) | **100%** (all non-binary tracked files) |
| Agent token usage on 10 benchmark tasks | Baseline | **80–95% reduction** vs raw file reads |

---

## Phased Execution Plan

### Phase 1: Workspace Scaffold, Git Worktree Resolution & CAS Store (Days 1–2)
- Initialize Cargo workspace (`fcg-core`, `fcg-mcp`, `fcg-cli`) with `blake3`, `ignore`, `rayon`, `redb`, `rkyv`, `roaring`, `memmap2`, `clap`, `serde`, `serde_json`.
- Implement `git_worktree.rs`: resolve `<git-common-dir>` for main repos, linked worktrees (`.git` file pointing to `worktrees/<name>`), and non-git directories (fallback to `.fcg/`).
- Implement `walker.rs`: parallel directory walk honoring `.gitignore`, optional `.fcg.toml` overrides, NUL-byte binary detection, and >2 MB cap.
- Implement `cas.rs` (`redb` + `rkyv`) and per-worktree `manifest.redb` (`rel_path -> (mtime_ns, size, blake3)`).
- **Exit Gate:** Integration test creates two linked `git worktree` checkouts in a temp repo, indexes both, and asserts **>99% CAS hit rate** on the second worktree in **<50 ms**.

### Phase 2: Universal Trigram Index + Structured Extractors (Days 3–4)
- Implement `trigram.rs`: extract sorted `u32` ASCII/UTF-8 trigrams per blob into `cas.redb` (`blob_trigrams`), then build worktree `trigram.idx` using Roaring bitmaps with atomic temp-file `rename()`.
- Implement `extract/structured.rs` for `.md`/`.mdx`, `.json`, `.toml`, `.yaml`/`.yml` so configs and docs have structural symbols in `fcg_outline` and `fcg_find`.
- Wire `fcg index`, `fcg find`, and `fcg status` CLI subcommands.
- **Exit Gate:** Run `fcg index /Users/a2/Desktop/apps/nifra` — **100% of tracked non-binary files** indexed in **<1 s**, substring/regex candidate lookup in **<5 ms**.

### Phase 3: Tree-sitter Code Extractors (TS/TSX/JS, Rust, Svelte/Vue) (Days 5–6)
- Implement `extract/ts_js.rs` (`tree-sitter-typescript`, `tree-sitter-javascript`), `extract/rust.rs` (`tree-sitter-rust`), and `extract/web_sfc.rs` (`<script>` slicing with exact line-offset shifting).
- Populate `ParsedFile` IR in `cas.redb` (`blob_ast`) with collapsed single-line signatures, line spans, raw imports/re-exports, calls, type refs, and `FLAG_IS_TEST`.
- Wire `fcg outline` and `fcg slice` CLI subcommands.
- **Exit Gate:** Snapshot tests verify exact symbol names, signatures, and line spans on real files from `nifra` (`packages/cli/src/mcp-tool-meta.ts`, `native/nifra-engine/crates/nifra-http/src/lib.rs`, and a `.svelte`/`.vue` fixture).

### Phase 4: Cross-File Edge Linker & Interned CSR Graph (Days 7–8)
- Implement `resolve/ts_workspace.rs` (`package.json` workspaces + `exports`, `tsconfig.json` `extends` + `paths`, ESM `.js`→`.ts` remapping, barrel re-export chasing up to depth 8).
- Implement `resolve/cargo_workspace.rs` (`Cargo.toml` workspace crate roots, `mod` trees, `crate::`/`super::`/`pub use` resolution).
- Implement `graph.rs`: `u32` StringPool interner, 12-byte `PackedEdge`, forward + reverse CSR arrays written atomically to `graph.csr` and read via `memmap2`.
- Implement hub-dampened BFS + confidence-weighted scoring (`Exact: 1.0`, `Resolved: 0.7`, `Heuristic: 0.35`, `includeTests: false` default) and `fcg impact`.
- **Exit Gate:** On `nifra`, `fcg impact withToolMeta` returns exact callers across `packages/cli/src/` in **<2 ms**, and total `<git-common-dir>/fcg/` size is **<25 MB** (vs 757 MB).

### Phase 5: Token-Budgeted Formatter & Native Rust MCP `stdio` Server (Days 9–10)
- Implement `budget.rs`: deterministic token estimator (`bytes / 3.8`), compact pipe-delimited formatter, hard `maxTokens` truncation with actionable refinement footer (`# omitted: N ...`).
- Implement `fcg-mcp` (`fcg mcp` subcommand): JSON-RPC 2.0 over `stdio` exposing `fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, and `fcg_status` with strict MCP `readOnlyHint: true` annotations.
- Add automatic pre-query dirty-file refresh (stat-check + incremental re-link when dirty files exist, plus optional background `notify` watcher).
- **Exit Gate:** Register `fcg mcp` in a test `.mcp.json` and run end-to-end MCP tool calls against `nifra` (including editing a file mid-session and verifying fresh line numbers on the very next query).

### Phase 6: Head-to-Head Benchmark Harness & Release Packaging (Days 11–12)
- Build `benches/nifra_benchmark.rs` comparing `fcg` vs `.code-review-graph/graph.db` vs raw `rg` + full-file reads on 10 real agent tasks in `/Users/a2/Desktop/apps/nifra`:
  1. Find all callers of `withToolMeta` (TS cross-file)
  2. Trace `nifra-http` exports into `nifra-napi` (Rust cross-crate)
  3. Locate `mcpServers` and `rust-version` across `.json`/`.toml` configs (blind-spot test)
  4. Impact cone of editing `packages/core/src/server.ts` (high-fan-out test)
  5. Linked `git worktree` creation + immediate query latency
- Add `cargo-dist` / GitHub Actions workflow for macOS (arm64/x64) + Linux (x64/arm64) binaries + thin `npx` launcher wrapper.
- **Exit Gate:** All target gates in the table above pass and are committed in `docs/benchmarks.md`.

---

## Risk Matrix & Mitigations

| Risk | Mitigation |
|---|---|
| High-fan-out method names (`.get()`, `.map()`, `.clone()`) create noisy edges | Cap Tier-2 heuristic call edges to symbols with ≤8 global definitions; weight at `0.35x`. |
| Concurrent agent terminals querying/updating the same worktree | Append-only short `redb` write transactions + atomic `.tmp.<pid>` → `rename()` swap for `graph.csr` and `trigram.idx`. |
| Stale results after an agent edits a file | Fast stat-check (`mtime_ns`, `size`) on worktree manifest before every query (<5 ms) + incremental dirty overlay. |
| Monorepo path alias edge cases (`tsconfig` references, subpath exports) | Start with `nifra`'s real 69-package workspace as the golden test fixture in Phase 4. |
