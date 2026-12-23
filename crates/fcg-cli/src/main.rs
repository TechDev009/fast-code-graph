mod edit;
mod edit_lsp;
mod enrich;
mod install;
mod lsp;
mod memory;
mod semantic;
mod semantic_args;
mod semantic_output;
#[cfg(test)]
mod semantic_tests;
mod ui;
mod update;

use std::process::ExitCode;

use clap::Parser;

mod args;
mod commands;

use crate::args::{Cli, Command};
use crate::commands::*;

fn main() -> ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == fcg_core::isolate::WORKER_ARG)
    {
        return fcg_core::isolate::run_worker(memory::footprint_bytes);
    }
    if let Ok(exe) = std::env::current_exe() {
        fcg_core::isolate::enable(exe);
    }
    // Windows defaults to a 1 MiB main-thread stack, which debug builds of `clap` + `Engine::sync`
    // can overflow; run on an 8 MiB stack consistently across platforms.
    match std::thread::Builder::new()
        .name("fcg-main".to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(run_cli)
    {
        Ok(handle) => handle.join().unwrap_or(ExitCode::FAILURE),
        Err(_) => run_cli(),
    }
}

fn run_cli() -> ExitCode {
    let cli = Cli::parse();
    let res = match cli.command {
        Command::Index { path, scip, json } => run_index(&path, &scip, json),
        Command::Init {
            path,
            force,
            no_index,
        } => run_init(&path, force, no_index),
        Command::Status { path, json } => run_status(&path, json),
        Command::Stats { path, reset, json } => run_stats(&path, reset, json),
        Command::Clean {
            path,
            all_cas,
            prune_worktrees,
            json,
        } => run_clean(&path, all_cas, prune_worktrees, json),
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
            limit,
            exact,
            compact,
            max_tokens,
            json,
        } => run_find(FindCliOpts {
            path: &path,
            no_sync: cli.no_sync,
            query: &query,
            kind_str: &kind,
            path_prefix: path_prefix.as_deref(),
            limit,
            exact,
            compact,
            max_tokens,
            as_json: json,
        }),
        Command::Refs {
            target,
            path,
            prefix,
            access,
            limit,
            max_tokens,
            json,
        } => run_refs(RefsCliOpts {
            path: &path,
            no_sync: cli.no_sync,
            target: &target,
            prefix: prefix.as_deref(),
            access_str: &access,
            limit,
            max_tokens,
            as_json: json,
        }),
        Command::Conflicts {
            paths,
            path,
            context,
            max_tokens,
            json,
        } => run_conflicts(&path, cli.no_sync, &paths, context, max_tokens, json),
        Command::Diff {
            paths,
            git_ref,
            path,
            context,
            summary,
            max_tokens,
            json,
        } => run_diff(
            &path,
            cli.no_sync,
            git_ref.as_deref(),
            &paths,
            context,
            summary,
            max_tokens,
            json,
        ),
        Command::Overlap {
            peer,
            path,
            include_tests,
            max_tokens,
            json,
        } => run_overlap(
            &path,
            cli.no_sync,
            peer.as_deref(),
            include_tests,
            max_tokens,
            json,
        ),
        Command::Outline {
            paths,
            repo,
            depth,
            compact,
            max_tokens,
            json,
        } => run_outline(&repo, cli.no_sync, &paths, depth, compact, max_tokens, json),
        Command::Impact {
            target,
            path,
            direction,
            hops,
            include_tests,
            bundle,
            max_tokens,
            limit,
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
            limit,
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
        Command::Dead {
            path,
            exported_only,
            ignore,
            limit,
            json,
        } => run_dead(&path, cli.no_sync, &ignore, exported_only, limit, json),
        Command::Cycles {
            path,
            limit,
            fail_on_cycle,
            json,
        } => run_cycles(&path, cli.no_sync, limit, fail_on_cycle, json),
        Command::Boundaries {
            path,
            check_edge,
            check_cycles,
            fail_on_violation,
            json,
        } => run_boundaries(
            &path,
            cli.no_sync,
            &check_edge,
            check_cycles,
            fail_on_violation,
            json,
        ),
        Command::Plan {
            target,
            path,
            hops,
            include_tests,
            max_tokens,
            json,
        } => run_plan(
            &path,
            cli.no_sync,
            &target,
            hops,
            include_tests,
            max_tokens,
            json,
        ),
        Command::Communities {
            path,
            min_size,
            max_communities,
            max_tokens,
            json,
        } => run_communities(
            &path,
            cli.no_sync,
            min_size,
            max_communities,
            max_tokens,
            json,
        ),
        Command::Hotspots {
            path,
            max_commits,
            blame,
            limit,
            max_tokens,
            json,
        } => run_hotspots(
            &path,
            cli.no_sync,
            max_commits,
            blame.as_deref(),
            limit,
            max_tokens,
            json,
        ),
        Command::ApiDiff {
            git_ref,
            path,
            max_tokens,
            json,
        } => run_api_diff(&path, cli.no_sync, &git_ref, max_tokens, json),
        Command::Review(args) => run_review(
            &args.path,
            cli.no_sync,
            &args.git_ref,
            args.hops,
            args.markdown,
            args.fail_on_risk.as_deref(),
            args.json,
        ),
        Command::Workspace { file, path, action } => run_workspace(file.as_deref(), &path, action),
        Command::Enrich(args) => enrich::run_enrich(args, cli.no_sync),
        Command::VerifyEdit(args) => semantic::run_verify_edit(args, cli.no_sync),
        Command::Audit(args) => semantic::run_audit_cmd(args, cli.no_sync),
        Command::Clones(args) => semantic::run_clones_cmd(args, cli.no_sync),
        Command::Query(args) => semantic::run_query_cmd(args, cli.no_sync),
        Command::Mcp {
            path,
            explore_only,
            allow_edits,
            allow_analysis,
        } => {
            if explore_only || allow_edits || allow_analysis {
                fcg_mcp::serve_stdio_with_config(
                    &path,
                    fcg_mcp::McpServeOptions {
                        explore_only,
                        allow_edits,
                        allow_analysis,
                    },
                )
            } else {
                fcg_mcp::serve_stdio(&path)
            }
        }
        Command::Edit { action } => edit::run_edit(action, cli.no_sync),
        Command::Lsp { action } => lsp::run_lsp(action),
        Command::Watch { path } => fcg_mcp::watch_repo(&path),
        Command::Ui {
            path,
            target,
            hops,
            max_nodes,
            out,
            mermaid,
            file_level,
            open,
        } => ui::run_ui(
            &path,
            target.as_deref(),
            hops,
            max_nodes,
            out.as_deref(),
            mermaid,
            file_level,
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
