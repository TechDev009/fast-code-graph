mod install;
mod ui;
mod update;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand};
use fcg_core::budget::estimate_tokens;
use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FcgError, FindKind};

const STARTER_FCG_TOML: &str = "\
# fast-code-graph project configuration
# Placing `.fcg.toml` in a monorepo sub-package scopes `fcg` to that package.

[exclude]
# Additive globs appended to built-in defaults (node_modules, target, dist, etc.)
extra_global_exclude = []
extra_ast_exclude = [\"**/*.min.js\", \"**/*.d.ts\"]

[include]
# Force-include hidden or gitignored paths (e.g. \".github/**\")
force_include = [\".github/**\"]
";

const STARTER_FCGIGNORE: &str = "\
# fast-code-graph ignore rules (gitignore syntax)
# Use `!path/` to force-index a directory that is excluded by `.gitignore`.
";

#[derive(Debug, Parser)]
#[command(
    name = "fcg",
    version,
    about = "Fast, worktree-aware, token-budgeted code graph and full-text indexer."
)]
struct Cli {
    /// Skip the filesystem freshness walk when an index already exists on disk (also via `FCG_NO_SYNC=1`).
    #[arg(long, global = true)]
    no_sync: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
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
    /// Remove cached index files for this worktree (and optionally the shared CAS store).
    Clean {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Also delete the shared `cas/` content-addressed store across worktrees.
        #[arg(long)]
        all_cas: bool,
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
        #[arg(long, default_value_t = 600)]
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
    /// Auto-configure `fcg` as an MCP server (plus prompting rules & auto-allow) for 14 coding agents.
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
        /// Skip writing agent steering rules (`CLAUDE.md`, `GEMINI.md`, `AGENTS.md`, `.cursor/rules/fcg.mdc`, etc.) and auto-allow permissions.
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
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let res = match cli.command {
        Command::Index { path, json } => run_index(&path, json),
        Command::Init {
            path,
            force,
            no_index,
        } => run_init(&path, force, no_index),
        Command::Status { path, json } => run_status(&path, json),
        Command::Clean {
            path,
            all_cas,
            json,
        } => run_clean(&path, all_cas, json),
        Command::Doctor { path } => run_doctor(&path),
        Command::Explore {
            query,
            path,
            path_prefix,
            max_entries,
            hops,
            include_tests,
            max_tokens,
            json,
        } => run_explore(
            &path,
            cli.no_sync,
            &query,
            path_prefix.as_deref(),
            max_entries,
            hops,
            include_tests,
            max_tokens,
            json,
        ),
        Command::Find {
            query,
            path,
            kind,
            path_prefix,
            max_tokens,
            json,
        } => run_find(
            &path,
            cli.no_sync,
            &query,
            &kind,
            path_prefix.as_deref(),
            max_tokens,
            json,
        ),
        Command::Outline {
            paths,
            repo,
            depth,
            max_tokens,
            json,
        } => run_outline(&repo, cli.no_sync, &paths, depth, max_tokens, json),
        Command::Impact {
            target,
            path,
            direction,
            hops,
            include_tests,
            bundle,
            max_tokens,
            json,
        } => run_impact(ImpactOpts {
            path: &path,
            no_sync: cli.no_sync,
            target: &target,
            direction_str: &direction,
            hops,
            include_tests,
            bundle,
            max_tokens,
            as_json: json,
        }),
        Command::Slice {
            spans,
            repo,
            context,
            max_tokens,
            json,
        } => run_slice(&repo, cli.no_sync, &spans, context, max_tokens, json),
        Command::Trace {
            from,
            to,
            path,
            max_hops,
            max_paths,
            include_tests,
            max_tokens,
            json,
        } => run_trace(
            &path,
            cli.no_sync,
            &from,
            &to,
            max_hops,
            max_paths,
            include_tests,
            max_tokens,
            json,
        ),
        Command::Affected {
            targets,
            path,
            stdin,
            max_hops,
            max_tokens,
            json,
        } => run_affected(
            &path,
            cli.no_sync,
            &targets,
            stdin,
            max_hops,
            max_tokens,
            json,
        ),
        Command::Bench { path, symbol } => run_bench(&path, &symbol),
        Command::Mcp { path, explore_only } => {
            if explore_only {
                fcg_mcp::serve_stdio_with_options(&path, true)
            } else {
                fcg_mcp::serve_stdio(&path)
            }
        }
        Command::Watch { path } => fcg_mcp::watch_repo(&path),
        Command::Ui {
            path,
            target,
            hops,
            max_nodes,
            out,
            open,
        } => ui::run_ui(
            &path,
            target.as_deref(),
            hops,
            max_nodes,
            out.as_deref(),
            open,
        ),
        Command::Update { check, method } => update::run_update(check, &method),
        Command::Install {
            targets,
            all,
            list,
            target,
            project,
            local,
            path,
            bin,
            no_rules,
            dry_run,
        } => {
            if list {
                install::print_agent_status()
            } else {
                install::InstallScope::from_flags(project, local).and_then(|scope| {
                    install::run_install(
                        &targets,
                        all,
                        target.as_deref(),
                        scope,
                        &path,
                        bin.as_deref(),
                        no_rules,
                        dry_run,
                    )
                })
            }
        }
        Command::Uninstall {
            targets,
            all,
            target,
            project,
            local,
            path,
            dry_run,
        } => install::InstallScope::from_flags(project, local).and_then(|scope| {
            install::run_uninstall(&targets, all, target.as_deref(), scope, &path, dry_run)
        }),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("fcg error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_index(path: &Path, as_json: bool) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;
    let stats = engine.sync()?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&stats).unwrap_or_default()
        );
    } else {
        let hit_pct = if stats.files_hashed > 0 {
            (stats.cas_hits as f64 / stats.files_hashed as f64) * 100.0
        } else {
            100.0
        };
        println!(
            "fcg index: {} files, {} symbols, {} edges, {} trigrams ({} unchanged, {} hashed, {:.1}% CAS hit) in {} ms",
            stats.files_indexed,
            stats.symbols_indexed,
            stats.edges_indexed,
            stats.trigrams_indexed,
            stats.files_unchanged_stat,
            stats.files_hashed,
            hit_pct,
            stats.elapsed_ms,
        );
        println!("worktree={} cas={}", stats.worktree_id, stats.cas_db_path);
    }
    Ok(())
}

fn run_init(path: &Path, force: bool, no_index: bool) -> Result<(), FcgError> {
    let root = fcg_core::git_worktree::detect_repo_root(path)?;
    let toml_path = root.join(".fcg.toml");
    let ignore_path = root.join(".fcgignore");

    if force || !toml_path.exists() {
        fs::write(&toml_path, STARTER_FCG_TOML)?;
        println!("created {}", toml_path.display());
    } else {
        println!(
            "kept existing {} (pass --force to overwrite)",
            toml_path.display()
        );
    }

    if force || !ignore_path.exists() {
        fs::write(&ignore_path, STARTER_FCGIGNORE)?;
        println!("created {}", ignore_path.display());
    } else {
        println!(
            "kept existing {} (pass --force to overwrite)",
            ignore_path.display()
        );
    }

    if !no_index {
        run_index(&root, false)?;
    }
    Ok(())
}

fn run_clean(path: &Path, all_cas: bool, as_json: bool) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;
    let stats = engine.clean(all_cas)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&stats).unwrap_or_default()
        );
    } else {
        println!(
            "fcg clean: removed {} worktree index file(s) in {}{}",
            stats.removed_files,
            stats.worktree_dir,
            if stats.removed_cas {
                " (+ shared CAS cleared)"
            } else {
                ""
            }
        );
    }
    Ok(())
}

fn run_doctor(path: &Path) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;
    let status = engine.status()?;
    let root = &engine.paths().repo_root;
    let total_mb = (status.cas_db_bytes
        + status.manifest_db_bytes
        + status.graph_csr_bytes
        + status.trigram_idx_bytes
        + status.bm25_idx_bytes) as f64
        / 1_048_576.0;

    println!("=== fcg doctor ===");
    println!("version:     {}", env!("CARGO_PKG_VERSION"));
    println!("repo_root:   {}", root.display());
    println!(
        "git_repo:    {} (worktree={})",
        status.is_git_repo, status.worktree_id
    );
    println!(
        "config:      .fcg.toml={}  .fcgignore={}",
        root.join(".fcg.toml").is_file(),
        root.join(".fcgignore").is_file()
    );
    println!(
        "index:       ready={}  files={}  cas_blobs={}  disk={:.2} MB",
        engine.is_indexed(),
        status.indexed_files,
        status.cas_blobs,
        total_mb
    );
    println!();
    install::print_agent_status()?;
    Ok(())
}

fn run_status(path: &Path, as_json: bool) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;
    let status = engine.status()?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&status).unwrap_or_default()
        );
    } else {
        let total_mb = (status.cas_db_bytes
            + status.manifest_db_bytes
            + status.graph_csr_bytes
            + status.trigram_idx_bytes
            + status.bm25_idx_bytes) as f64
            / 1_048_576.0;
        println!(
            "worktree={} git={} files={} cas_blobs={} total={:.2} MB (cas={:.2} MB, graph={:.2} MB, trigram={:.2} MB, bm25={:.2} MB)",
            status.worktree_id,
            status.is_git_repo,
            status.indexed_files,
            status.cas_blobs,
            total_mb,
            status.cas_db_bytes as f64 / 1_048_576.0,
            status.graph_csr_bytes as f64 / 1_048_576.0,
            status.trigram_idx_bytes as f64 / 1_048_576.0,
            status.bm25_idx_bytes as f64 / 1_048_576.0,
        );
        println!("cas={}", status.cas_db_path);
    }
    Ok(())
}

// 1:1 mapping from CLI explore subcommand flags.
#[allow(clippy::too_many_arguments)]
fn run_explore(
    path: &Path,
    no_sync: bool,
    query: &str,
    path_prefix: Option<&str>,
    max_entries: usize,
    hops: u8,
    include_tests: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let result = engine.explore(query, path_prefix, max_entries, hops, include_tests)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_explore(&result, max_tokens));
    }
    Ok(())
}

fn run_find(
    path: &Path,
    no_sync: bool,
    query: &str,
    kind_str: &str,
    path_prefix: Option<&str>,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let kind = match kind_str {
        "symbol" => FindKind::Symbol,
        "file" => FindKind::File,
        "text" => FindKind::Text,
        _ => FindKind::All,
    };
    let hits = engine.find(query, kind, path_prefix)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&hits).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_find(query, &hits, max_tokens));
    }
    Ok(())
}

fn run_outline(
    repo: &Path,
    no_sync: bool,
    paths: &[String],
    depth: u8,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let entries = engine.outline(paths, depth)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&entries).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_outline(&entries, max_tokens));
    }
    Ok(())
}

struct ImpactOpts<'a> {
    path: &'a Path,
    no_sync: bool,
    target: &'a str,
    direction_str: &'a str,
    hops: u8,
    include_tests: bool,
    bundle: bool,
    max_tokens: usize,
    as_json: bool,
}

fn run_impact(opts: ImpactOpts<'_>) -> Result<(), FcgError> {
    let engine = Engine::open(opts.path)?.with_no_sync(opts.no_sync);
    let direction = match opts.direction_str {
        "callees" => ImpactDirection::Callees,
        "both" => ImpactDirection::Both,
        _ => ImpactDirection::Callers,
    };
    let (hits, hidden_tests) =
        engine.impact(opts.target, direction, opts.hops, opts.include_tests)?;
    if opts.bundle {
        let slices = if opts.target.starts_with("git:") {
            Vec::new()
        } else {
            engine
                .slice(&[opts.target.to_owned()], 2)
                .unwrap_or_default()
        };
        if opts.as_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "target": opts.target,
                    "slices": slices,
                    "hits": hits,
                    "hidden_tests": hidden_tests,
                }))
                .unwrap_or_default()
            );
        } else if slices.is_empty() {
            print!(
                "{}",
                engine.format_impact(opts.target, opts.hops, &hits, hidden_tests, opts.max_tokens)
            );
        } else {
            let slice_budget = (opts.max_tokens * 55 / 100).max(128);
            let slice_txt = engine.format_slice(&slices, slice_budget);
            let impact_budget = opts
                .max_tokens
                .saturating_sub(estimate_tokens(&slice_txt))
                .max(128);
            let impact_txt =
                engine.format_impact(opts.target, opts.hops, &hits, hidden_tests, impact_budget);
            print!("{slice_txt}\n{impact_txt}");
        }
    } else if opts.as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&hits).unwrap_or_default()
        );
    } else {
        print!(
            "{}",
            engine.format_impact(opts.target, opts.hops, &hits, hidden_tests, opts.max_tokens)
        );
    }
    Ok(())
}

fn run_slice(
    repo: &Path,
    no_sync: bool,
    spans: &[String],
    context: u32,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let slices = engine.slice(spans, context)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&slices).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_slice(&slices, max_tokens));
    }
    Ok(())
}

// 1:1 mapping from CLI trace subcommand flags.
#[allow(clippy::too_many_arguments)]
fn run_trace(
    path: &Path,
    no_sync: bool,
    from: &str,
    to: &str,
    max_hops: u8,
    max_paths: usize,
    include_tests: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let result = engine.trace(from, to, max_hops, max_paths, include_tests)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_trace(&result, max_tokens));
    }
    Ok(())
}

fn run_affected(
    path: &Path,
    no_sync: bool,
    cli_targets: &[String],
    read_stdin: bool,
    max_hops: u8,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    const MAX_STDIN_BYTES: u64 = 1024 * 1024;
    const MAX_STDIN_TARGETS: usize = 4_096;

    let mut targets: Vec<String> = cli_targets.to_vec();
    let mut stdin_reasons: Vec<String> = Vec::new();
    if read_stdin {
        let stdin = io::stdin();
        let mut buf = Vec::new();
        stdin
            .lock()
            .take(MAX_STDIN_BYTES + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_STDIN_BYTES {
            buf.truncate(MAX_STDIN_BYTES as usize);
            stdin_reasons.push(format!(
                "stdin byte limit exceeded (> {MAX_STDIN_BYTES} bytes)"
            ));
        }
        let text = String::from_utf8_lossy(&buf);
        let mut dropped_targets = 0usize;
        for raw in text.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if targets.len() >= MAX_STDIN_TARGETS {
                dropped_targets += 1;
                continue;
            }
            targets.push(trimmed.to_owned());
        }
        if dropped_targets > 0 {
            stdin_reasons.push(format!(
                "stdin target limit exceeded ({dropped_targets} additional target(s) ignored; max {MAX_STDIN_TARGETS})"
            ));
        }
    }
    if targets.is_empty() {
        return Err(FcgError::InvalidInput(
            "fcg affected requires at least one file path, `git:<ref>`, or `--stdin`".into(),
        ));
    }
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let mut result = engine.affected(&targets, max_hops)?;
    if !stdin_reasons.is_empty() {
        result.input_truncated = true;
        result.truncated = true;
        let joined = stdin_reasons.join("; ");
        result.truncation_reason = Some(match result.truncation_reason.take() {
            Some(existing) => format!("{joined}; {existing}"),
            None => joined,
        });
    }
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_affected(&result, max_tokens));
    }
    Ok(())
}

fn run_bench(path: &Path, symbol: &str) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;

    let sync1 = engine.sync()?;
    let sync2 = engine.sync()?;
    let status = engine.status()?;

    let t_find = Instant::now();
    let find_hits = engine.find(symbol, FindKind::All, None)?;
    let find_ms = t_find.elapsed().as_secs_f64() * 1000.0;
    let find_out = engine.format_find(symbol, &find_hits, 600);

    let t_imp = Instant::now();
    let (imp_hits, hidden_tests) = engine.impact(symbol, ImpactDirection::Callers, 2, false)?;
    let imp_ms = t_imp.elapsed().as_secs_f64() * 1000.0;
    let imp_out = engine.format_impact(symbol, 2, &imp_hits, hidden_tests, 1000);

    let total_mb = (status.cas_db_bytes
        + status.manifest_db_bytes
        + status.graph_csr_bytes
        + status.trigram_idx_bytes
        + status.bm25_idx_bytes) as f64
        / 1_048_576.0;

    println!("=== fcg benchmark: {} ===", status.repo_root);
    println!(
        "sync (pass 1): {} ms | files={} symbols={} edges={} trigrams={}",
        sync1.elapsed_ms,
        sync1.files_indexed,
        sync1.symbols_indexed,
        sync1.edges_indexed,
        sync1.trigrams_indexed
    );
    println!(
        "sync (warm):   {} ms | unchanged_stat={}",
        sync2.elapsed_ms, sync2.files_unchanged_stat
    );
    println!(
        "disk total:    {:.2} MB (cas={:.2} MB, graph={:.2} MB, trigram={:.2} MB, bm25={:.2} MB)",
        total_mb,
        status.cas_db_bytes as f64 / 1_048_576.0,
        status.graph_csr_bytes as f64 / 1_048_576.0,
        status.trigram_idx_bytes as f64 / 1_048_576.0,
        status.bm25_idx_bytes as f64 / 1_048_576.0
    );
    println!(
        "find({symbol}):   {find_ms:.2} ms | hits={} | output={} tok",
        find_hits.len(),
        estimate_tokens(&find_out)
    );
    println!(
        "impact({symbol}): {imp_ms:.2} ms | hits={} (tests_hidden={hidden_tests}) | output={} tok",
        imp_hits.len(),
        estimate_tokens(&imp_out)
    );
    Ok(())
}
