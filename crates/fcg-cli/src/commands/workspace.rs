use std::path::Path;

use fcg_core::graph::ImpactDirection;
use fcg_core::{FcgError, FindKind};

use crate::args::WorkspaceAction;

pub(crate) fn run_workspace(
    file: Option<&Path>,
    path: &Path,
    action: WorkspaceAction,
) -> Result<(), FcgError> {
    let ws = if let Some(f) = file {
        fcg_core::workspace::WorkspaceEngine::open_from_file(f)?
    } else {
        fcg_core::workspace::WorkspaceEngine::discover(path)?
    };
    match action {
        WorkspaceAction::Sync { json } => {
            let report = ws.sync()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                println!(
                    "WORKSPACE SYNC ({} repos, {} bridges)",
                    report.repos.len(),
                    report.total_bridges
                );
                for r in &report.repos {
                    println!(
                        "  [{}] files={} symbols={} edges={} ({} ms)",
                        r.name, r.files_indexed, r.symbols_indexed, r.edges_indexed, r.elapsed_ms
                    );
                }
            }
        }
        WorkspaceAction::Status { json } => {
            let st = ws.status()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&st).unwrap_or_default());
            } else {
                print!("{}", fcg_core::workspace::format_workspace_status_text(&st));
            }
        }
        WorkspaceAction::Find {
            query,
            kind,
            prefix,
            limit,
            json,
        } => {
            let find_kind = match kind.as_str() {
                "symbol" => FindKind::Symbol,
                "file" => FindKind::File,
                "text" => FindKind::Text,
                _ => FindKind::All,
            };
            let hits = ws.find(&query, find_kind, prefix.as_deref(), limit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&hits).unwrap_or_default()
                );
            } else {
                print!(
                    "{}",
                    fcg_core::workspace::format_workspace_find_text(&query, &hits)
                );
            }
        }
        WorkspaceAction::Impact {
            target,
            direction,
            hops,
            include_tests,
            json,
        } => {
            let dir = match direction.as_str() {
                "callees" => ImpactDirection::Callees,
                "both" => ImpactDirection::Both,
                _ => ImpactDirection::Callers,
            };
            let res = ws.impact(&target, dir, hops, include_tests)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                print!(
                    "{}",
                    fcg_core::workspace::format_workspace_impact_text(&res)
                );
            }
        }
        WorkspaceAction::Trace {
            from,
            to,
            max_hops,
            include_tests,
            json,
        } => {
            let res = ws.trace(&from, &to, max_hops, include_tests)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                print!("{}", fcg_core::workspace::format_workspace_trace_text(&res));
            }
        }
        WorkspaceAction::Affected {
            target,
            max_hops,
            json,
        } => {
            let res = ws.affected(&target, max_hops)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                print!(
                    "{}",
                    fcg_core::workspace::format_workspace_affected_text(&res)
                );
            }
        }
    }
    Ok(())
}
