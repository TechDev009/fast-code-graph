use std::collections::{HashMap, HashSet};

use crate::ir::SymbolKind;
use crate::{Engine, FcgError};

use super::RepoMember;

pub(super) fn split_repo_prefix<'a>(
    target: &'a str,
    members: &[RepoMember],
) -> (Option<&'a str>, &'a str) {
    if let Some((prefix, rest)) = target.split_once(':') {
        if members.iter().any(|m| m.name == prefix) && !rest.is_empty() {
            return (Some(prefix), rest);
        }
    }
    (None, target)
}

pub(super) fn collect_touched_route_contracts(
    engine: &Engine,
    hit_paths: &HashSet<String>,
    route_index: &HashMap<String, Vec<(usize, String)>>,
    out: &mut HashSet<String>,
) -> Result<(), FcgError> {
    let g = engine.load_graph()?;
    for (fid, rel_path) in g.files_iter() {
        if !hit_paths.contains(rel_path) {
            continue;
        }
        for sym_id in g.file_symbol_ids(fid) {
            if let Some(sym) = g.symbol(sym_id) {
                if sym.kind == SymbolKind::Route {
                    let norm = normalize_route_contract(sym.name);
                    if route_index.contains_key(&norm) {
                        out.insert(norm);
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn collect_affected_test_files(
    engine: &Engine,
    targets: &[String],
    max_hops: u8,
) -> Result<Vec<String>, FcgError> {
    let aff = engine.affected(targets, max_hops)?;
    let mut tests: Vec<String> = aff
        .direct
        .into_iter()
        .chain(aff.transitive)
        .map(|t| t.file_path)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    tests.sort();
    Ok(tests)
}

/// Normalizes route symbol names across repos (e.g. `GET /api/orders` and `/api/orders`
/// both normalize to `/api/orders`, while `grpc:Orders/Create` normalizes lowercase).
pub(super) fn normalize_route_contract(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let trimmed = trimmed.strip_prefix("route:").unwrap_or(trimmed).trim();
    for prefix in [
        "GET ", "POST ", "PUT ", "PATCH ", "DELETE ", "HEAD ", "OPTIONS ", "ALL ",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim().trim_end_matches('/').to_ascii_lowercase();
        }
    }
    trimmed.trim_end_matches('/').to_ascii_lowercase()
}
