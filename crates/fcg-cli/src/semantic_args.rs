use std::path::PathBuf;

use clap::Args;

/// Arguments for `fcg enrich` (Phase 1: lazy LSP verification of heuristic call edges).
#[derive(Debug, Args)]
pub(crate) struct EnrichArgs {
    /// Repository root path (defaults to current directory).
    #[arg(default_value = ".")]
    pub(crate) path: PathBuf,
    /// Optional file path substring or symbol name filter.
    #[arg(long)]
    pub(crate) target: Option<String>,
    /// Maximum heuristic call sites to resolve via LSP (1..=1024).
    #[arg(long, default_value_t = 32)]
    pub(crate) max_queries: usize,
    /// Re-query call sites previously cached as unresolved/external in `cas-sem`.
    #[arg(long)]
    pub(crate) retry_misses: bool,
    /// Also queue zero-edge (unresolved) call sites from indexed files.
    #[arg(long)]
    pub(crate) include_unresolved: bool,
    /// Also verify statically resolved (`CONF_RESOLVED`) call sites and record LSP overrides.
    #[arg(long)]
    pub(crate) verify_resolved: bool,
    /// Dry-run: list candidate call sites without launching LSP servers.
    #[arg(long)]
    pub(crate) dry_run: bool,
    /// Output JSON.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Arguments for `fcg verify-edit` (Phase 2: speculative in-memory LSP diagnostic oracle).
#[derive(Debug, Args)]
pub(crate) struct VerifyEditArgs {
    /// Target in `path#SymbolName` format.
    pub(crate) target: String,
    /// Edit operation (`replace`, `insert-before`, `insert-after`, `delete`).
    #[arg(long, default_value = "replace")]
    pub(crate) op: String,
    /// Replacement or inserted body text.
    #[arg(long)]
    pub(crate) body: Option<String>,
    /// File containing the replacement or inserted body text.
    #[arg(long)]
    pub(crate) body_file: Option<PathBuf>,
    /// Repository root path (defaults to current directory).
    #[arg(long, alias = "repo", default_value = ".")]
    pub(crate) path: PathBuf,
    /// Apply the edit to disk only if speculative LSP verification introduces zero new errors.
    #[arg(long)]
    pub(crate) apply: bool,
    /// Output JSON.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Arguments for `fcg audit` (Phase 3: hybrid AST + CSR graph + optional LSP bug & taint scan).
#[derive(Debug, Args)]
pub(crate) struct AuditArgs {
    /// Repository root path (defaults to current directory).
    #[arg(default_value = ".")]
    pub(crate) path: PathBuf,
    /// Optional repo-relative path prefix filter.
    #[arg(long)]
    pub(crate) path_prefix: Option<String>,
    /// Include test files in audit scan.
    #[arg(long)]
    pub(crate) include_tests: bool,
    /// Lazily verify surviving findings with `fcg-lsp` hover type info (capped at `--max-lsp`).
    #[arg(long)]
    pub(crate) verify_lsp: bool,
    /// Maximum LSP hover queries when `--verify-lsp` is set (1..=64).
    #[arg(long, default_value_t = 32)]
    pub(crate) max_lsp: usize,
    /// Maximum findings to return (1..=512).
    #[arg(long, default_value_t = 100)]
    pub(crate) limit: usize,
    /// Exit non-zero if any HIGH severity finding is reported (useful in CI).
    #[arg(long)]
    pub(crate) fail_on_high: bool,
    /// Exit non-zero if any finding meets or exceeds this severity (`none`, `high`, `medium`).
    #[arg(long, value_parser = ["none", "high", "medium"])]
    pub(crate) fail_on: Option<String>,
    /// Token ceiling for compact text output.
    #[arg(long, default_value_t = 1600)]
    pub(crate) max_tokens: usize,
    /// Output JSON.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Arguments for `fcg clones` (Phase 4: normalized AST clone & bug-variant sweep).
#[derive(Debug, Args)]
pub(crate) struct ClonesArgs {
    /// Repository root path (defaults to current directory).
    #[arg(default_value = ".")]
    pub(crate) path: PathBuf,
    /// Optional repo-relative path prefix filter.
    #[arg(long)]
    pub(crate) path_prefix: Option<String>,
    /// Optional `path#Symbol` to find all structural copies/variants of a specific function.
    #[arg(long)]
    pub(crate) variant_of: Option<String>,
    /// Minimum AST node count per function body (filters out trivial wrappers).
    #[arg(long, default_value_t = 20)]
    pub(crate) min_nodes: u32,
    /// Include test files in clone scan.
    #[arg(long)]
    pub(crate) include_tests: bool,
    /// Maximum clone groups to return (1..=200).
    #[arg(long, default_value_t = 50)]
    pub(crate) limit: usize,
    /// Token ceiling for compact text output.
    #[arg(long, default_value_t = 1600)]
    pub(crate) max_tokens: usize,
    /// Output JSON.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Arguments for `fcg query` (Phase 5: type-aware structural AST search & atomic codemods).
#[derive(Debug, Args)]
pub(crate) struct QueryArgs {
    /// Metavariable pattern (`$OBJ.query($SQL)`) or Tree-sitter S-expression (`(...)`).
    pub(crate) pattern: String,
    /// Repository root path (defaults to current directory).
    #[arg(long, alias = "repo", default_value = ".")]
    pub(crate) path: PathBuf,
    /// Optional repo-relative path prefix filter.
    #[arg(long)]
    pub(crate) path_prefix: Option<String>,
    /// Optional LSP type filter in `$VAR: TypeSubstring` format (checked via `fcg-lsp` hover).
    #[arg(long)]
    pub(crate) where_type: Option<String>,
    /// Optional rewrite template (e.g. `$OBJ.safeQuery($SQL)`); preview-only unless `--apply`.
    #[arg(long)]
    pub(crate) rewrite: Option<String>,
    /// Apply `--rewrite` atomically to disk with Tree-sitter syntax gating.
    #[arg(long)]
    pub(crate) apply: bool,
    /// Maximum LSP hover queries when `--where-type` is set (1..=64).
    #[arg(long, default_value_t = 32)]
    pub(crate) max_lsp: usize,
    /// Include test files in query scan.
    #[arg(long)]
    pub(crate) include_tests: bool,
    /// Maximum matches to return (1..=256).
    #[arg(long, default_value_t = 100)]
    pub(crate) limit: usize,
    /// Token ceiling for compact text output.
    #[arg(long, default_value_t = 1600)]
    pub(crate) max_tokens: usize,
    /// Output JSON.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Arguments for `fcg review` (PR / diff risk briefing).
#[derive(Debug, Args)]
pub(crate) struct ReviewArgs {
    /// Git ref or range to diff against (e.g. `HEAD`, `main..HEAD`, `git:main...HEAD`).
    #[arg(default_value = "HEAD")]
    pub(crate) git_ref: String,
    /// Repository root path (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub(crate) path: PathBuf,
    /// Maximum downstream impact traversal hops.
    #[arg(long, default_value_t = 3)]
    pub(crate) hops: u8,
    /// Format output as PR-comment-ready Markdown.
    #[arg(long)]
    pub(crate) markdown: bool,
    /// Exit non-zero if the computed PR risk meets or exceeds this level (`none`, `high`, `medium`).
    #[arg(long, value_parser = ["none", "high", "medium"])]
    pub(crate) fail_on_risk: Option<String>,
    /// Output JSON.
    #[arg(long)]
    pub(crate) json: bool,
}
