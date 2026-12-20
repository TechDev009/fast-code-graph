use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::{edit, lsp, semantic_args};

#[derive(Debug, Parser)]
#[command(
    name = "fcg",
    version,
    about = "Fast Code Graph - ultra-fast local code indexing, impact graph, and MCP server"
)]
pub(crate) struct Cli {
    /// Skip the filesystem freshness walk when an index already exists on disk (also via `FCG_NO_SYNC=1`).
    #[arg(long, global = true)]
    pub(crate) no_sync: bool,
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Index or incrementally sync a repository into the shared CAS + worktree graph/trigram index.
    #[command(visible_alias = "sync")]
    Index {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Scaffold starter `.fcg.toml` and `.fcgignore` files and build the initial index.
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Overwrite existing `.fcg.toml` / `.fcgignore` files.
        #[arg(long)]
        force: bool,
        /// Skip running initial indexing after scaffolding config files.
        #[arg(long)]
        no_index: bool,
    },
    /// Show worktree ID, shared CAS path, indexed file count, and disk usage.
    Status {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Show local token-savings telemetry recorded for this worktree (never leaves the machine).
    Stats {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Reset (delete) recorded local stats for this worktree.
        #[arg(long)]
        reset: bool,
        #[arg(long)]
        json: bool,
    },
    /// Remove cached index files for this worktree (and optionally the shared CAS store or orphaned worktrees).
    Clean {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Also delete the shared `cas/` content-addressed store across worktrees.
        #[arg(long)]
        all_cas: bool,
        /// Prune stale sibling worktree index directories whose checkout paths no longer exist.
        #[arg(long)]
        prune_worktrees: bool,
        #[arg(long)]
        json: bool,
    },
    /// Diagnose repo root detection, index health, config files, and configured AI agents.
    Doctor {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Single-call intelligent exploration: entry points, sliced code, and callers/callees.
    Explore {
        query: String,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        path_prefix: Option<String>,
        #[arg(long, default_value_t = 4)]
        max_entries: usize,
        #[arg(long, default_value_t = 2)]
        hops: u8,
        #[arg(long)]
        include_tests: bool,
        /// Token ceiling (only used as needed; raise up to 32000 for larger bodies).
        #[arg(long, default_value_t = 3000)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Hybrid symbol, filename, and trigram full-text search across all indexed files.
    Find {
        query: String,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value = "all")]
        kind: String,
        #[arg(long)]
        path_prefix: Option<String>,
        /// Hard cap on returned hits.
        #[arg(long)]
        limit: Option<usize>,
        /// Require exact symbol name or exact literal match (disable fuzzy/BM25/synonyms).
        #[arg(long)]
        exact: bool,
        /// Drop the float score column for compact token-saving output.
        #[arg(long)]
        compact: bool,
        #[arg(long, default_value_t = 600)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Find syntax-aware read/write/declaration references for a field, property, or member expression.
    Refs {
        /// Field, property, or member expression (e.g. `source.asyncScope`, `asyncScope`).
        target: String,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Optional repo-relative path prefix filter.
        #[arg(long, alias = "path-prefix")]
        prefix: Option<String>,
        /// Filter by access kind (`all`, `write`, `read`, `decl`).
        #[arg(long, default_value = "all")]
        access: String,
        /// Maximum number of references to return.
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long, default_value_t = 1000)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// List merge conflict hunks (`ours`, optional `base`, `theirs`) for files or all unmerged git paths.
    Conflicts {
        /// Optional repo-relative file paths (auto-discovers unmerged git files when omitted).
        paths: Vec<String>,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Number of surrounding context lines before/after each conflict hunk.
        #[arg(long, default_value_t = 2)]
        context: u32,
        #[arg(long, default_value_t = 1600)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Show changed git diff hunks annotated with enclosing symbols instead of full files.
    Diff {
        /// Optional repo-relative file paths to restrict the diff to.
        paths: Vec<String>,
        /// Optional git ref or range (e.g. `HEAD`, `HEAD~1`, `main..HEAD`). Defaults to working tree diff.
        #[arg(long = "ref")]
        git_ref: Option<String>,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Number of unified diff context lines around each hunk.
        #[arg(long, default_value_t = 2)]
        context: u32,
        /// Print compact symbol-only diff summary (changed files + enclosing symbols, no hunk bodies).
        #[arg(long)]
        summary: bool,
        #[arg(long, default_value_t = 1600)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Detect semantic collisions (caller/callee overlap, signature drift, shared files) against sibling git worktrees.
    Overlap {
        /// Optional 16-hex sibling worktree ID to compare against (scans all active sibling worktrees when omitted).
        peer: Option<String>,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Include test files in overlap detection.
        #[arg(long)]
        include_tests: bool,
        #[arg(long, default_value_t = 1200)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Print compact file skeletons (signatures + line spans, no bodies).
    Outline {
        paths: Vec<String>,
        #[arg(long, alias = "path", default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = 1)]
        depth: u8,
        /// Group symbol names by kind without full type signatures.
        #[arg(long)]
        compact: bool,
        #[arg(long, default_value_t = 800)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Compute ranked blast radius for a symbol, repo-relative file path, or `git:<ref>`.
    Impact {
        target: String,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value = "callers")]
        direction: String,
        #[arg(long, default_value_t = 2)]
        hops: u8,
        #[arg(long)]
        include_tests: bool,
        /// Also include the target symbol's definition body in the same output.
        #[arg(long)]
        bundle: bool,
        #[arg(long, default_value_t = 1000)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Read exact line spans (`path:start-end`, `path:line`, `path#Symbol`, or `Symbol`) instead of full files.
    Slice {
        spans: Vec<String>,
        #[arg(long, alias = "path", default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = 2)]
        context: u32,
        #[arg(long, default_value_t = 1200)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Trace shortest and alternative execution paths between two symbols or files across bridges.
    Trace {
        from: String,
        to: String,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 8)]
        max_hops: u8,
        #[arg(long, default_value_t = 3)]
        max_paths: usize,
        #[arg(long)]
        include_tests: bool,
        #[arg(long, default_value_t = 800)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Find direct and transitive tests affected by changed files or `git:<ref>` (for CI test selection).
    Affected {
        /// Changed repo-relative file paths or `git:<ref>` (e.g. `git:HEAD`, `src/auth.ts`).
        targets: Vec<String>,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Read newline-separated changed file paths from stdin.
        #[arg(long)]
        stdin: bool,
        #[arg(long, default_value_t = 12)]
        max_hops: u8,
        #[arg(long, default_value_t = 1200)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Run reproducible indexing, disk-size, latency, and token-efficiency benchmarks on a repo.
    Bench {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Optional symbol name to benchmark `impact` and `find` against.
        #[arg(long, default_value = "withToolMeta")]
        symbol: String,
    },
    /// Start the pure-Rust MCP stdio server for coding agents (with live OS file watching).
    Mcp {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Expose only the unified `fcg_explore` tool (for minimal-tool A/B benchmarking).
        #[arg(long)]
        explore_only: bool,
        /// Opt-in flag to expose `fcg_edit_symbol` and `fcg_lsp_rename` (both default to preview-only).
        #[arg(long)]
        allow_edits: bool,
    },
    /// AST-bounded symbolic code editor (`replace`, `insert-before`, `insert-after`, `delete`; preview-only by default).
    Edit {
        #[command(subcommand)]
        action: edit::EditAction,
    },
    /// Hardened LSP client and persistent JSON-RPC stdio broker (`status`, `definition`, `references`, `hover`, `diagnostics`, `symbols`, `calls`, `rename`, `serve`).
    Lsp {
        #[command(subcommand)]
        action: lsp::LspAction,
    },
    /// Watch a repository with native OS file events and keep the index continuously fresh.
    Watch {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Export a self-contained interactive HTML5 Canvas graph explorer (`graph.html`).
    Ui {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Optional symbol name or repo-relative file path to center the ego-graph around.
        #[arg(long)]
        target: Option<String>,
        /// BFS hop depth when `--target` is provided (1..=4).
        #[arg(long, default_value_t = 2)]
        hops: u8,
        /// Maximum nodes to include in the interactive canvas (10..=1000).
        #[arg(long, default_value_t = 220)]
        max_nodes: usize,
        /// Output HTML path (defaults to `<worktree_index_dir>/graph.html`).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Emit a compact, injection-safe Mermaid flowchart to stdout (or `--out`).
        #[arg(long)]
        mermaid: bool,
        /// Collapse symbol nodes to containing file nodes when used with `--mermaid`.
        #[arg(long)]
        file_level: bool,
        /// Open the generated HTML explorer in your default browser.
        #[arg(long)]
        open: bool,
    },
    /// Check for or install `fcg` updates via Homebrew or Cargo.
    #[command(visible_alias = "upgrade")]
    Update {
        /// Check for updates without installing.
        #[arg(long)]
        check: bool,
        /// Package manager to use (`auto`, `brew`, or `cargo`).
        #[arg(long, default_value = "auto")]
        method: String,
    },
    /// Auto-configure `fcg` as an MCP server (plus prompting rules) for 14 coding agents.
    Install {
        /// Optional agent targets (e.g. `fcg install claude cursor gemini`). Omit to auto-detect.
        targets: Vec<String>,
        /// Configure all 14 supported AI coding agents.
        #[arg(long)]
        all: bool,
        /// List all 14 supported AI coding agents and their detection/configuration status.
        #[arg(long)]
        list: bool,
        /// Legacy single-target flag (`auto`, `all`, `claude`, `cursor`, `windsurf`, `gemini`, `codex`, `copilot`, `opencode`, `zed`, `cline`, `roo`, `continue`, `kiro`, `amp`).
        #[arg(long)]
        target: Option<String>,
        /// Write a repo-local project config (e.g. `.mcp.json`) instead of global user config.
        #[arg(long, conflicts_with = "local")]
        project: bool,
        /// Write a Claude local per-repo config in `~/.claude.json` (`projects.<repo>.mcpServers`) without modifying repo files.
        #[arg(long, conflicts_with = "project")]
        local: bool,
        /// Repository root used when `--project` or `--local` is set.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Override the `fcg` binary path written to agent configs.
        #[arg(long)]
        bin: Option<String>,
        /// Skip writing agent steering rules (`CLAUDE.md`, `GEMINI.md`, `AGENTS.md`, `.cursor/rules/fcg.mdc`, etc.).
        #[arg(long)]
        no_rules: bool,
        /// Show which configs would be modified without writing to disk.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove `fcg` MCP server entries, steering rules, and auto-allow permissions from configured coding agents.
    Uninstall {
        /// Optional agent targets (e.g. `fcg uninstall claude cursor`). Omit to auto-detect.
        targets: Vec<String>,
        /// Remove from all 14 supported AI coding agents.
        #[arg(long)]
        all: bool,
        /// Legacy single-target flag (`auto`, `all`, `claude`, `cursor`, ...).
        #[arg(long)]
        target: Option<String>,
        /// Remove from repo-local project config (e.g. `.mcp.json`) instead of global user config.
        #[arg(long, conflicts_with = "local")]
        project: bool,
        /// Remove Claude local per-repo config from `~/.claude.json` (`projects.<repo>.mcpServers`).
        #[arg(long, conflicts_with = "project")]
        local: bool,
        /// Repository root used when `--project` or `--local` is set.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Show which configs would be modified without writing to disk.
        #[arg(long)]
        dry_run: bool,
    },
    /// Detect unused non-test symbols with zero incoming graph references.
    Dead {
        /// Repository root path (defaults to current directory).
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Only report exported symbols.
        #[arg(long)]
        exported_only: bool,
        /// Glob patterns for files to exclude from dead-code reporting (repeatable).
        #[arg(long = "ignore")]
        ignore: Vec<String>,
        /// Maximum number of unused symbols to display.
        #[arg(long, default_value_t = 100)]
        limit: usize,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Detect circular file/module import dependencies.
    Cycles {
        /// Repository root path (defaults to current directory).
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Maximum number of cycles to display.
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Exit with non-zero status if any import cycle is detected (useful in CI).
        #[arg(long)]
        fail_on_cycle: bool,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check architectural layer boundaries configured via `[[boundaries]]` in `.fcg.toml`.
    Boundaries {
        /// Repository root path (defaults to current directory).
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Pre-flight check a planned `from:to` dependency edge (repeatable, max 64).
        #[arg(long = "check-edge")]
        check_edge: Vec<String>,
        /// Also check whether planned edges introduce a new circular import cycle.
        #[arg(long)]
        check_cycles: bool,
        /// Exit with non-zero status if any boundary violation is found (useful in CI).
        #[arg(long)]
        fail_on_violation: bool,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Build a compact, token-budgeted pre-edit design brief (signatures, boundaries, impact, tests).
    Plan {
        /// Target symbol name or repo-relative file path.
        target: String,
        /// Repository root path (defaults to current directory).
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Maximum impact traversal hops (1..=3).
        #[arg(long, default_value_t = 2)]
        hops: u8,
        /// Include test callers in impact results.
        #[arg(long)]
        include_tests: bool,
        /// Hard token ceiling (128..=8000).
        #[arg(long, default_value_t = 1200)]
        max_tokens: usize,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show added, removed, or changed exported/public signatures relative to a git ref.
    ApiDiff {
        /// Git ref or range to compare against (e.g. `HEAD`, `main`, `git:HEAD~1`).
        #[arg(default_value = "HEAD")]
        git_ref: String,
        /// Repository root path (defaults to current directory).
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Hard token ceiling (128..=6000).
        #[arg(long, default_value_t = 1200)]
        max_tokens: usize,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Cluster files into architectural communities using deterministic label propagation over imports.
    Communities {
        /// Repository root path (defaults to current directory).
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Minimum files per reported community.
        #[arg(long, default_value_t = 2)]
        min_size: usize,
        /// Maximum communities to return.
        #[arg(long, default_value_t = 20)]
        max_communities: usize,
        /// Hard token ceiling (128..=6000).
        #[arg(long, default_value_t = 1200)]
        max_tokens: usize,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rank files by git commit churn x graph fan-in (or summarize blame ownership for one file).
    Hotspots {
        /// Repository root path (defaults to current directory).
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Maximum git commits to scan (1..=500).
        #[arg(long, default_value_t = 200)]
        max_commits: usize,
        /// Optional repo-relative file path to show a compact blame ownership summary instead.
        #[arg(long)]
        blame: Option<String>,
        /// Maximum rows to return.
        #[arg(long, default_value_t = 25)]
        limit: usize,
        /// Hard token ceiling (128..=6000).
        #[arg(long, default_value_t = 1200)]
        max_tokens: usize,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Generate a PR / diff risk briefing (blast radius, changed exports/routes, untested symbols, affected tests).
    Review {
        /// Git ref or range to diff against (e.g. `HEAD`, `main..HEAD`, `git:main...HEAD`).
        #[arg(default_value = "HEAD")]
        git_ref: String,
        /// Repository root path (defaults to current directory).
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Maximum downstream impact traversal hops.
        #[arg(long, default_value_t = 3)]
        hops: u8,
        /// Format output as PR-comment-ready Markdown.
        #[arg(long)]
        markdown: bool,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Multi-repo / microservices workspace graph commands (`fcg.workspace.toml` or `.fcg.toml [workspace]`).
    Workspace {
        /// Explicit path to `fcg.workspace.toml` (auto-discovered from `--path` if omitted).
        #[arg(long)]
        file: Option<PathBuf>,
        /// Starting directory for discovering `fcg.workspace.toml` / `.fcg.toml`.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[command(subcommand)]
        action: WorkspaceAction,
    },
    /// Lazily resolve ambiguous heuristic call edges via LSP and cache them in `cas-sem`.
    Enrich(semantic_args::EnrichArgs),
    /// Speculatively verify a symbolic edit in-memory via LSP diagnostics before touching disk.
    VerifyEdit(semantic_args::VerifyEditArgs),
    /// Run hybrid AST + CSR graph (+ optional LSP) semantic bug, taint, and concurrency audit.
    Audit(semantic_args::AuditArgs),
    /// Find alpha-renamed AST structural clones and bug variants across the repository.
    Clones(semantic_args::ClonesArgs),
    /// Type-aware structural AST pattern search and syntax-gated atomic codemods.
    Query(semantic_args::QueryArgs),
}

#[derive(Subcommand, Debug)]
pub(crate) enum WorkspaceAction {
    /// Sync indexes for every repository in the workspace.
    Sync {
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show per-repo graph stats and discovered cross-repo route/RPC bridges.
    Status {
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Search symbols and files across all workspace repositories.
    Find {
        /// Search query.
        query: String,
        /// Result kind (`all`, `symbol`, `file`, `text`).
        #[arg(long, default_value = "all")]
        kind: String,
        /// Optional relative path prefix filter.
        #[arg(long)]
        prefix: Option<String>,
        /// Maximum number of merged hits.
        #[arg(long, default_value_t = 25)]
        limit: usize,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Compute blast radius across repo boundaries via shared route/RPC bridges.
    Impact {
        /// Target symbol, file, or `repo:target`.
        target: String,
        /// Traversal direction (`callers`, `callees`, `both`).
        #[arg(long, default_value = "callers")]
        direction: String,
        /// Maximum traversal hops.
        #[arg(long, default_value_t = 2)]
        hops: u8,
        /// Include test symbols in impact results.
        #[arg(long)]
        include_tests: bool,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Trace call/dependency paths within or across repositories via shared route bridges.
    Trace {
        /// Source symbol or `repo:symbol`.
        from: String,
        /// Destination symbol or `repo:symbol`.
        to: String,
        /// Maximum hops per repo leg.
        #[arg(long, default_value_t = 4)]
        max_hops: u8,
        /// Include test symbols.
        #[arg(long)]
        include_tests: bool,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Find affected tests across workspace repos (propagating through cross-repo bridges).
    Affected {
        /// Changed file, symbol, `git:<ref>`, or `repo:<target>`.
        target: String,
        /// Maximum traversal hops.
        #[arg(long, default_value_t = 4)]
        max_hops: u8,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
}
