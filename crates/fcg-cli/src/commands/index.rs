use crate::install;
use std::fs;
use std::path::Path;

use fcg_core::{Engine, FcgError};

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

pub(crate) fn run_index(
    path: &Path,
    scip_files: &[std::path::PathBuf],
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;
    let stats = engine.sync()?;
    let scip_stats = if scip_files.is_empty() {
        None
    } else {
        Some(fcg_core::scip::import_scip_files(&engine, scip_files)?)
    };
    if as_json {
        if let Some(scip) = scip_stats {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "index": stats,
                    "scip": scip,
                }))
                .unwrap_or_default()
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&stats).unwrap_or_default()
            );
        }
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
        if let Some(scip) = scip_stats {
            println!(
                "scip: {} file(s), {} docs, {} defs, {} edge(s) imported into {} file(s)",
                scip.scip_files,
                scip.documents_scanned,
                scip.definitions_indexed,
                scip.edges_imported,
                scip.files_updated,
            );
        }
        println!("worktree={} cas={}", stats.worktree_id, stats.cas_db_path);
    }
    Ok(())
}

pub(crate) fn run_init(path: &Path, force: bool, no_index: bool) -> Result<(), FcgError> {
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
        run_index(&root, &[], false)?;
    }
    Ok(())
}

pub(crate) fn run_clean(
    path: &Path,
    all_cas: bool,
    prune_worktrees: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;
    if prune_worktrees && !all_cas {
        let pruned_count = engine.prune_stale_worktrees()?;
        if as_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "pruned_worktrees": pruned_count,
                }))
                .unwrap_or_default()
            );
        } else if pruned_count == 0 {
            println!("fcg clean: no stale sibling worktree caches found");
        } else {
            println!("fcg clean: pruned {pruned_count} stale worktree cache(s)");
        }
        return Ok(());
    }
    let stats = engine.clean(all_cas)?;
    let pruned_count = if prune_worktrees {
        engine.prune_stale_worktrees()?
    } else {
        0
    };
    if as_json {
        if prune_worktrees {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "clean": stats,
                    "pruned_worktrees": pruned_count,
                }))
                .unwrap_or_default()
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&stats).unwrap_or_default()
            );
        }
    } else {
        println!(
            "fcg clean: removed {} worktree index file(s) in {}{}{}",
            stats.removed_files,
            stats.worktree_dir,
            if stats.removed_cas {
                " (+ shared CAS cleared)"
            } else {
                ""
            },
            if prune_worktrees {
                format!(" (+ {pruned_count} stale worktree(s) pruned)")
            } else {
                String::new()
            }
        );
    }
    Ok(())
}

pub(crate) fn run_doctor(path: &Path) -> Result<(), FcgError> {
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

pub(crate) fn run_status(path: &Path, as_json: bool) -> Result<(), FcgError> {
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

pub(crate) fn baseline_tokens_for_paths<'a>(
    engine: &Engine,
    rel_paths: impl IntoIterator<Item = &'a str>,
) -> usize {
    let mut seen = std::collections::HashSet::new();
    let mut bytes = 0u64;
    for rel in rel_paths {
        if seen.insert(rel) {
            if let Ok(meta) = fs::metadata(engine.paths().repo_root.join(rel)) {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    (bytes / 4) as usize
}

pub(crate) fn run_stats(path: &Path, reset: bool, as_json: bool) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;
    if reset {
        engine.reset_stats()?;
        if as_json {
            println!("{}", serde_json::json!({ "reset": true }));
        } else {
            println!("fcg stats: reset local telemetry");
        }
        return Ok(());
    }
    let stats = engine.read_stats()?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "total_calls": stats.total_calls,
                "emitted_tokens": stats.emitted_tokens,
                "baseline_tokens": stats.baseline_tokens,
                "saved_tokens": stats.saved_tokens(),
                "savings_pct": stats.savings_pct(),
                "per_op": stats.per_op,
            }))
            .unwrap_or_default()
        );
    } else {
        print!("{}", fcg_core::stats::format_usage_stats(&stats));
    }
    Ok(())
}

// 1:1 mapping from CLI explore subcommand flags.
