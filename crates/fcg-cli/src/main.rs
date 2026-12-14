use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand};
use fcg_core::budget::estimate_tokens;
use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FindKind};

#[derive(Debug, Parser)]
#[command(
    name = "fcg",
    version,
    about = "Fast, worktree-aware, token-budgeted code graph and full-text indexer."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Index or incrementally sync a repository into the shared CAS + worktree graph/trigram index.
    Index {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Show worktree ID, shared CAS path, indexed file count, and disk usage.
    Status {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Hybrid symbol, filename, and trigram full-text search across all indexed files.
    Find {
        query: String,
        #[arg(long, default_value = ".")]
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
        #[arg(long, default_value = ".")]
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
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value = "callers")]
        direction: String,
        #[arg(long, default_value_t = 2)]
        hops: u8,
        #[arg(long)]
        include_tests: bool,
        #[arg(long, default_value_t = 1000)]
        max_tokens: usize,
        #[arg(long)]
        json: bool,
    },
    /// Read exact line spans (`path:start-end`, `path:line`, `path#Symbol`, or `Symbol`) instead of full files.
    Slice {
        spans: Vec<String>,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = 2)]
        context: u32,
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
    /// Start the pure-Rust MCP stdio server for coding agents.
    Mcp {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let res = match cli.command {
        Command::Index { path, json } => run_index(&path, json),
        Command::Status { path, json } => run_status(&path, json),
        Command::Find {
            query,
            path,
            kind,
            path_prefix,
            max_tokens,
            json,
        } => run_find(
            &path,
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
        } => run_outline(&repo, &paths, depth, max_tokens, json),
        Command::Impact {
            target,
            path,
            direction,
            hops,
            include_tests,
            max_tokens,
            json,
        } => run_impact(
            &path,
            &target,
            &direction,
            hops,
            include_tests,
            max_tokens,
            json,
        ),
        Command::Slice {
            spans,
            repo,
            context,
            max_tokens,
            json,
        } => run_slice(&repo, &spans, context, max_tokens, json),
        Command::Bench { path, symbol } => run_bench(&path, &symbol),
        Command::Mcp { path } => fcg_mcp::serve_stdio(&path),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("fcg error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_index(path: &PathBuf, as_json: bool) -> Result<(), fcg_core::FcgError> {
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

fn run_status(path: &PathBuf, as_json: bool) -> Result<(), fcg_core::FcgError> {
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

fn run_find(
    path: &PathBuf,
    query: &str,
    kind_str: &str,
    path_prefix: Option<&str>,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), fcg_core::FcgError> {
    let engine = Engine::open(path)?;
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
    repo: &PathBuf,
    paths: &[String],
    depth: u8,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), fcg_core::FcgError> {
    let engine = Engine::open(repo)?;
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

fn run_impact(
    path: &PathBuf,
    target: &str,
    direction_str: &str,
    hops: u8,
    include_tests: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), fcg_core::FcgError> {
    let engine = Engine::open(path)?;
    let direction = match direction_str {
        "callees" => ImpactDirection::Callees,
        "both" => ImpactDirection::Both,
        _ => ImpactDirection::Callers,
    };
    let (hits, hidden_tests) = engine.impact(target, direction, hops, include_tests)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&hits).unwrap_or_default()
        );
    } else {
        print!(
            "{}",
            engine.format_impact(target, hops, &hits, hidden_tests, max_tokens)
        );
    }
    Ok(())
}

fn run_slice(
    repo: &PathBuf,
    spans: &[String],
    context: u32,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), fcg_core::FcgError> {
    let engine = Engine::open(repo)?;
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

fn run_bench(path: &PathBuf, symbol: &str) -> Result<(), fcg_core::FcgError> {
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
