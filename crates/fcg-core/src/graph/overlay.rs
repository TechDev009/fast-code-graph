use std::collections::HashMap;

use crate::graph::types::{
    BuildSymbol, EdgeKind, PackedEdge, CONF_RESOLVED, EDGE_FLAG_LSP_VERIFIED, MAX_HEURISTIC_TARGETS,
};
use crate::ids::{FileId, SymbolId};
use crate::ir::SymbolKind;
use crate::sem_cas::{EdgeOverlayMap, SemanticEdgeRecord};

/// The kinds a call can name. A file or heading also starts on a line, and is never a callee.
fn declares_callable(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Class | SymbolKind::Struct
    )
}

/// Resolves LSP-verified overlay records for `(call_line, callee)`.
///
/// A symbol named `rec.callee` spanning `rec.target_line` always wins. Otherwise, when the target
/// file is unchanged since the server answered, only a function or type *starting* on that line
/// counts, which follows an alias to its declared name. A line inside something else is a local,
/// a parameter or a field, which the graph does not hold. When the file has changed, a unique
/// exact name lets the edge survive line shifts.
pub(crate) fn resolve_overlay_targets(
    records: &[SemanticEdgeRecord],
    call_line: u32,
    callee: &str,
    file_id_by_rel: &HashMap<&str, FileId>,
    local_to_global: &[Vec<SymbolId>],
    symbols: &[BuildSymbol],
    file_hashes: &HashMap<&str, [u8; 32]>,
) -> Vec<SymbolId> {
    let mut out = Vec::new();
    for rec in records
        .iter()
        .filter(|r| r.line == call_line && r.callee == callee)
    {
        let Some(&target_fid) = file_id_by_rel.get(rec.target_rel_path.as_str()) else {
            continue;
        };
        let Some(syms) = local_to_global.get(target_fid.index()) else {
            continue;
        };
        let hash_matches = file_hashes
            .get(rec.target_rel_path.as_str())
            .is_some_and(|h| *h == rec.target_hash);
        let spanning = syms
            .iter()
            .copied()
            .filter(|&sid| {
                let s = &symbols[sid.index()];
                s.name == rec.callee
                    && s.line_start <= rec.target_line
                    && rec.target_line <= s.line_end
            })
            .min_by_key(|&sid| {
                let s = &symbols[sid.index()];
                s.line_end.saturating_sub(s.line_start)
            });
        let matched = spanning.or_else(|| {
            let mut found = syms.iter().copied().filter(|&sid| {
                let s = &symbols[sid.index()];
                if hash_matches {
                    s.line_start == rec.target_line && declares_callable(s.kind)
                } else {
                    s.name == rec.callee
                }
            });
            let first = found.next()?;
            found.next().is_none().then_some(first)
        });
        if let Some(sid) = matched {
            if !out.contains(&sid) {
                out.push(sid);
            }
        }
    }
    out
}

/// Applies matching overlay records for a call site, returning `true` when at least one valid
/// target resolved and was pushed into `raw_edges`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_overlay_edges(
    overlays: &EdgeOverlayMap,
    rel_path: &str,
    caller_sym: SymbolId,
    call_line: u32,
    callee: &str,
    edge_kind: EdgeKind,
    edge_flags: u16,
    file_id_by_rel: &HashMap<&str, FileId>,
    local_to_global: &[Vec<SymbolId>],
    symbols: &[BuildSymbol],
    file_hashes: &HashMap<&str, [u8; 32]>,
    raw_edges: &mut Vec<(SymbolId, PackedEdge)>,
) -> bool {
    let Some(records) = overlays.get(rel_path) else {
        return false;
    };
    let targets = resolve_overlay_targets(
        records,
        call_line,
        callee,
        file_id_by_rel,
        local_to_global,
        symbols,
        file_hashes,
    );
    if targets.is_empty() || targets.len() > MAX_HEURISTIC_TARGETS {
        return false;
    }
    for target_sym in targets {
        if target_sym != caller_sym {
            raw_edges.push((
                caller_sym,
                PackedEdge {
                    target: target_sym,
                    line: call_line,
                    kind: edge_kind,
                    confidence: CONF_RESOLVED,
                    flags: edge_flags | EDGE_FLAG_LSP_VERIFIED,
                },
            ));
        }
    }
    true
}
