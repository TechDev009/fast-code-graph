use crate::graph::{CodeGraph, SymbolView};
use crate::ids::{FileId, SymbolId};
use crate::ir::{SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

pub(crate) fn file_seeds(graph: &CodeGraph, fid: FileId, include_tests: bool) -> Vec<SymbolId> {
    let mut ids = graph.file_symbol_ids(fid);
    if !include_tests {
        ids.retain(|&id| {
            graph
                .symbol(id)
                .is_some_and(|s| s.flags & SYM_FLAG_IS_TEST == 0)
        });
    }
    ids
}

pub(crate) fn resolve_graph_seeds(graph: &CodeGraph, target: &str) -> Vec<SymbolId> {
    resolve_graph_seeds_filtered(graph, target, true)
}

pub(crate) fn resolve_graph_seeds_filtered(
    graph: &CodeGraph,
    target: &str,
    include_tests: bool,
) -> Vec<SymbolId> {
    if target.is_empty() {
        return Vec::new();
    }
    if let Some((rel_path, sym_name)) = target.rsplit_once('#') {
        let norm_path = rel_path.trim_start_matches("./");
        return resolve_seed_symbols(graph, Some(norm_path), sym_name, include_tests);
    }
    let norm = target.trim_start_matches("./");
    for (fid, path) in graph.files_iter() {
        if path == norm {
            return file_seeds(graph, fid, include_tests);
        }
    }
    resolve_seed_symbols(graph, None, target, include_tests)
}

pub(crate) fn resolve_seed_symbols(
    graph: &CodeGraph,
    path_filter: Option<&str>,
    sym_name: &str,
    include_tests: bool,
) -> Vec<SymbolId> {
    let direct = collect_seed_candidates(graph, path_filter, None, sym_name, include_tests);
    if !direct.is_empty() {
        return direct;
    }
    if let Some((parent, member)) = sym_name
        .rsplit_once("::")
        .or_else(|| sym_name.rsplit_once('.'))
    {
        if !parent.is_empty() && !member.is_empty() {
            return collect_seed_candidates(
                graph,
                path_filter,
                Some(parent),
                member,
                include_tests,
            );
        }
    }
    Vec::new()
}

pub(crate) fn collect_seed_candidates(
    graph: &CodeGraph,
    path_filter: Option<&str>,
    parent_filter: Option<&str>,
    sym_name: &str,
    include_tests: bool,
) -> Vec<SymbolId> {
    let mut matches: Vec<SymbolView<'_>> = graph
        .lookup_symbols_by_name_ci(sym_name)
        .into_iter()
        .filter(|s| {
            if let Some(wanted_path) = path_filter {
                if graph.file_path(s.file_id) != Some(wanted_path) {
                    return false;
                }
            }
            if let Some(wanted_parent) = parent_filter {
                if s.parent != Some(wanted_parent) {
                    return false;
                }
            }
            !(path_filter.is_none() && matches!(s.kind, SymbolKind::File | SymbolKind::Heading))
        })
        .collect();

    if matches.is_empty() {
        return Vec::new();
    }

    if !include_tests {
        matches.retain(|s| (s.flags & SYM_FLAG_IS_TEST) == 0);
    }

    let exact: Vec<_> = matches
        .iter()
        .copied()
        .filter(|s| s.name == sym_name)
        .collect();
    let pool = if !exact.is_empty() { exact } else { matches };

    if path_filter.is_none() && parent_filter.is_none() && pool.len() > 1 {
        let exported: Vec<SymbolId> = pool
            .iter()
            .filter(|s| (s.flags & SYM_FLAG_EXPORTED) != 0)
            .map(|s| s.id)
            .collect();
        if !exported.is_empty() {
            return exported;
        }
    }

    pool.into_iter().map(|s| s.id).collect()
}

pub(crate) fn resolve_slice_symbols<'a>(
    graph: &'a CodeGraph,
    path_filter: Option<&str>,
    sym_name: &str,
    limit: usize,
) -> Vec<SymbolView<'a>> {
    let mut candidates = graph.lookup_symbols_by_name_ci(sym_name);
    let mut sym_name = sym_name;
    if candidates.is_empty() {
        if let Some((parent, member)) = sym_name
            .rsplit_once("::")
            .or_else(|| sym_name.rsplit_once('.'))
        {
            candidates = graph.lookup_symbols_by_name_ci(member);
            candidates.retain(|s| s.parent == Some(parent));
            sym_name = member;
        }
    }
    let mut exact: Vec<SymbolView<'a>> = Vec::new();
    let mut ci: Vec<SymbolView<'a>> = Vec::new();

    for sym in candidates {
        if let Some(wanted_path) = path_filter {
            let Some(path) = graph.file_path(sym.file_id) else {
                continue;
            };
            if path != wanted_path {
                continue;
            }
        }
        if sym.name == sym_name {
            exact.push(sym);
        } else {
            ci.push(sym);
        }
    }

    let mut matches = if !exact.is_empty() { exact } else { ci };
    matches.sort_by(|a, b| {
        let a_exp = u8::from((a.flags & SYM_FLAG_EXPORTED) != 0);
        let b_exp = u8::from((b.flags & SYM_FLAG_EXPORTED) != 0);
        b_exp
            .cmp(&a_exp)
            .then_with(|| a.file_id.cmp(&b.file_id))
            .then_with(|| a.line_start.cmp(&b.line_start))
    });
    matches.truncate(limit);
    matches
}
