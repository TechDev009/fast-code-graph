use std::collections::HashSet;

use crate::graph::{CodeGraph, EdgeKind};
use crate::ids::SymbolId;
use crate::{is_safe_rel_path, resolve_slice_symbols, FcgError};

use super::fs::is_sensitive_edit_path;
use super::{BatchEditOp, ResolvedTarget, SymbolEditOp};

pub(crate) fn validate_op_body(op: SymbolEditOp, body: Option<&str>) -> Result<&str, FcgError> {
    match op {
        SymbolEditOp::Delete => Ok(""),
        SymbolEditOp::Replace | SymbolEditOp::InsertBefore | SymbolEditOp::InsertAfter => body
            .ok_or_else(|| {
                FcgError::InvalidInput(format!(
                    "`body` is required for `{}` operation",
                    op.as_str()
                ))
            }),
    }
}

pub(crate) fn resolve_edit_target(
    graph: &CodeGraph,
    raw_target: &str,
) -> Result<ResolvedTarget, FcgError> {
    let (rel_raw, sym_raw) = raw_target.rsplit_once('#').ok_or_else(|| {
        FcgError::InvalidInput(
            "target must be in `path#SymbolName` (or `path#Parent::method`) format".into(),
        )
    })?;
    let rel_path = rel_raw.trim().trim_start_matches("./").replace('\\', "/");
    let sym_name = sym_raw.trim();
    if sym_name.is_empty() || !is_safe_rel_path(&rel_path) {
        return Err(FcgError::InvalidInput(format!(
            "invalid edit target: {raw_target}"
        )));
    }
    if is_sensitive_edit_path(&rel_path) {
        return Err(FcgError::InvalidInput(format!(
            "refusing to edit sensitive path: {rel_path}"
        )));
    }
    if graph.file_id_by_path(&rel_path).is_none() {
        return Err(FcgError::InvalidInput(format!(
            "file is not indexed: {rel_path}"
        )));
    }
    let matches = resolve_slice_symbols(graph, Some(&rel_path), sym_name, 8);
    let sym = match matches.as_slice() {
        [] => {
            return Err(FcgError::InvalidInput(format!(
                "symbol `{sym_name}` not found in `{rel_path}`"
            )));
        }
        [single] => *single,
        many => {
            let locs: Vec<String> = many
                .iter()
                .map(|s| match s.parent {
                    Some(p) => format!("{p}::{} (L{}-{})", s.name, s.line_start, s.line_end),
                    None => format!("{} (L{}-{})", s.name, s.line_start, s.line_end),
                })
                .collect();
            return Err(FcgError::InvalidInput(format!(
                "ambiguous symbol `{sym_name}` in `{rel_path}` ({}); qualify with Parent::name",
                locs.join(", ")
            )));
        }
    };
    Ok(ResolvedTarget {
        rel_path,
        sym_name: sym_name.to_owned(),
        sym_id: sym.id,
        line_start: sym.line_start,
        line_end: sym.line_end,
    })
}

pub(crate) fn check_expected_hash(
    rel_path: &str,
    expected: Option<&str>,
    actual: &str,
) -> Result<(), FcgError> {
    if let Some(exp) = expected {
        if !exp.trim().eq_ignore_ascii_case(actual) {
            return Err(FcgError::InvalidInput(format!(
                "stale file hash for `{rel_path}`: expected {}, found {actual}",
                exp.trim()
            )));
        }
    }
    Ok(())
}

pub(crate) fn check_safe_delete(
    graph: &CodeGraph,
    sym_id: SymbolId,
    rel_path: &str,
    sym_name: &str,
) -> Result<(), FcgError> {
    const MAX_LISTED: usize = 10;
    let mut total = 0usize;
    let mut callers: Vec<String> = Vec::new();
    for edge in graph.incoming_edges(sym_id) {
        if edge.target == sym_id || edge.kind == EdgeKind::Contains {
            continue;
        }
        total += 1;
        if callers.len() < MAX_LISTED {
            if let Some(caller) = graph.symbol(edge.target) {
                let caller_file = graph.file_path(caller.file_id).unwrap_or("?");
                let line = if edge.line > 0 {
                    edge.line
                } else {
                    caller.line_start
                };
                callers.push(format!("{caller_file}:{line} ({})", caller.name));
            }
        }
    }
    if total == 0 {
        return Ok(());
    }
    let extra = total.saturating_sub(callers.len());
    let mut list = callers.join(", ");
    if extra > 0 {
        list.push_str(&format!(", ... +{extra} more"));
    }
    Err(FcgError::InvalidInput(format!(
        "safe-delete blocked for `{rel_path}#{sym_name}`: {total} incoming reference(s) ({list}); pass --force to delete anyway"
    )))
}

pub(crate) fn check_non_overlapping_ops(
    rel_path: &str,
    ops: &[(ResolvedTarget, &BatchEditOp, &str)],
) -> Result<(), FcgError> {
    for pair in ops.windows(2) {
        let (a, _, _) = &pair[0];
        let (b, _, _) = &pair[1];
        if a.line_end >= b.line_start {
            return Err(FcgError::InvalidInput(format!(
                "overlapping batch edit spans in `{rel_path}`: {} (L{}-{}) and {} (L{}-{})",
                a.sym_name, a.line_start, a.line_end, b.sym_name, b.line_start, b.line_end
            )));
        }
    }
    Ok(())
}

pub(crate) fn collect_caller_files(
    graph: &CodeGraph,
    sym_ids: &[SymbolId],
    excluded: &HashSet<&str>,
) -> Vec<String> {
    let (callers, _) = graph.impact(sym_ids, crate::graph::ImpactDirection::Callers, 1, false);
    let mut files: Vec<String> = callers
        .into_iter()
        .filter(|c| !excluded.contains(c.file_path.as_str()))
        .map(|c| c.file_path)
        .collect();
    files.sort();
    files.dedup();
    files.truncate(16);
    files
}
