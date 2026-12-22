use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::graph::types::{BuildSymbol, ReexportMap};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile};
use crate::resolve::WorkspaceResolver;
use crate::sem_cas::SemanticEdgeRecord;

pub(crate) fn langs_compatible_for_heuristic(a: Lang, b: Lang) -> bool {
    if a == b {
        return true;
    }
    let is_web = |l: Lang| {
        matches!(
            l,
            Lang::TypeScript
                | Lang::Tsx
                | Lang::JavaScript
                | Lang::Vue
                | Lang::Svelte
                | Lang::Html
                | Lang::Css
        )
    };
    (is_web(a) && is_web(b))
        || (matches!(a, Lang::C | Lang::Cpp) && matches!(b, Lang::C | Lang::Cpp))
        || (matches!(a, Lang::Java | Lang::Kotlin) && matches!(b, Lang::Java | Lang::Kotlin))
}

pub(crate) fn same_parent_dir(a: &str, b: &str) -> bool {
    let dir_a = a.rsplit_once('/').map_or("", |(d, _)| d);
    let dir_b = b.rsplit_once('/').map_or("", |(d, _)| d);
    dir_a == dir_b
}

pub(crate) fn file_stem(rel_path: &str) -> Option<&str> {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    name.split('.').next().filter(|s| !s.is_empty())
}

pub(crate) fn is_builtin_receiver(recv: &str) -> bool {
    matches!(
        recv,
        "console"
            | "Math"
            | "JSON"
            | "Object"
            | "Array"
            | "String"
            | "Number"
            | "Boolean"
            | "Promise"
            | "Date"
            | "RegExp"
            | "Error"
            | "Map"
            | "Set"
            | "WeakMap"
            | "WeakSet"
            | "Symbol"
            | "Reflect"
            | "Proxy"
            | "Intl"
            | "process"
            | "Buffer"
            | "window"
            | "document"
            | "navigator"
            | "localStorage"
            | "sessionStorage"
            | "history"
            | "location"
            | "std"
            | "fmt"
            | "os"
            | "io"
            | "sys"
            | "json"
            | "math"
            | "time"
            | "re"
            | "pathlib"
            | "logging"
            | "collections"
            | "itertools"
            | "functools"
            | "typing"
            | "Vec"
            | "Option"
            | "Result"
            | "Box"
            | "Arc"
            | "Rc"
            | "Cell"
            | "RefCell"
            | "Mutex"
            | "RwLock"
            | "HashMap"
            | "HashSet"
            | "BTreeMap"
            | "BTreeSet"
            | "VecDeque"
            | "Path"
            | "PathBuf"
            | "File"
            | "fs"
            | "http"
            | "https"
            | "url"
            | "crypto"
            | "path"
            | "util"
            | "events"
            | "stream"
            | "child_process"
            | "assert"
            | "expect"
    )
}

/// Files with an import that resolves to one of `missing`, i.e. dependents of deleted files.
pub(crate) fn importers_of_missing(
    repo_root: &Path,
    parsed_files: &[(String, ParsedFile)],
    missing: &[String],
) -> HashSet<String> {
    let mut files: Vec<String> = parsed_files.iter().map(|(p, _)| p.clone()).collect();
    let first_missing = files.len();
    files.extend_from_slice(missing);
    let resolver = WorkspaceResolver::build(repo_root, &files);
    parsed_files
        .iter()
        .filter(|(path, pf)| {
            pf.imports
                .iter()
                .map(|i| &i.specifier)
                .chain(pf.reexports.iter().map(|r| &r.specifier))
                .any(|spec| {
                    resolve_import_for_lang(&resolver, pf.lang, path, spec)
                        .is_some_and(|id| id.index() >= first_missing)
                })
        })
        .map(|(path, _)| path.clone())
        .collect()
}

pub(crate) fn resolve_import_for_lang(
    resolver: &WorkspaceResolver,
    lang: Lang,
    from_file: &str,
    specifier: &str,
) -> Option<FileId> {
    match lang {
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::Svelte | Lang::Vue => {
            resolver.resolve_ts_import(from_file, specifier)
        }
        Lang::Rust => resolver.resolve_rust_import(from_file, specifier),
        l if l.is_polyglot_ast() || matches!(l, Lang::GenericCode | Lang::Yaml | Lang::Text) => {
            resolver.resolve_polyglot_import(l, from_file, specifier)
        }
        _ => None,
    }
}

pub(crate) fn resolve_exported_symbol(
    file_id: FileId,
    name: &str,
    file_exports: &HashMap<(FileId, String), SymbolId>,
    reexports: &ReexportMap,
    depth: u8,
) -> Option<SymbolId> {
    let mut visited = HashMap::new();
    search_exports(file_id, name, file_exports, reexports, depth, &mut visited)
}

/// `visited` holds the shallowest depth each failed `(file, name)` was searched from; without it
/// wildcard re-exports revisit the same files exponentially often.
fn search_exports<'a>(
    file_id: FileId,
    name: &'a str,
    file_exports: &HashMap<(FileId, String), SymbolId>,
    reexports: &'a ReexportMap,
    depth: u8,
    visited: &mut HashMap<(FileId, &'a str), u8>,
) -> Option<SymbolId> {
    if depth > 8 {
        return None;
    }
    if let Some(&sym_id) = file_exports.get(&(file_id, name.to_owned())) {
        return Some(sym_id);
    }
    let list = reexports.get(&file_id)?;
    if visited.get(&(file_id, name)).is_some_and(|&d| d <= depth) {
        return None;
    }
    visited.insert((file_id, name), depth);
    for (target_fid, named_list, is_wildcard) in list {
        for (exported, orig) in named_list {
            if exported == name {
                if let Some(found) = search_exports(
                    *target_fid,
                    orig,
                    file_exports,
                    reexports,
                    depth + 1,
                    visited,
                ) {
                    return Some(found);
                }
            }
        }
        if *is_wildcard {
            if let Some(found) = search_exports(
                *target_fid,
                name,
                file_exports,
                reexports,
                depth + 1,
                visited,
            ) {
                return Some(found);
            }
        }
    }
    None
}

pub(crate) fn camel_to_snake(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for (i, ch) in s.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn resolve_overlay_target(
    records: &[SemanticEdgeRecord],
    call_line: u32,
    callee: &str,
    file_id_by_rel: &HashMap<&str, FileId>,
    local_to_global: &[Vec<SymbolId>],
    symbols: &[BuildSymbol],
) -> Option<SymbolId> {
    let rec = records
        .iter()
        .find(|r| r.line == call_line && r.callee == callee)?;
    let target_fid = *file_id_by_rel.get(rec.target_rel_path.as_str())?;
    let syms = local_to_global.get(target_fid.index())?;
    let mut best_line_match: Option<(u32, SymbolId)> = None;
    for &sid in syms {
        let s = &symbols[sid.index()];
        if s.line_start <= rec.target_line && rec.target_line <= s.line_end {
            let span = s.line_end.saturating_sub(s.line_start);
            if best_line_match.is_none_or(|(best, _)| span < best) {
                best_line_match = Some((span, sid));
            }
        }
    }
    if let Some((_, sid)) = best_line_match {
        return Some(sid);
    }
    syms.iter()
        .copied()
        .find(|&sid| symbols[sid.index()].name == rec.callee)
}

/// Maps normalized HTTP route paths (e.g. `/api/users/:*`) to their `SymbolKind::Route` IDs
/// so frontend `fetch("/api/users/${id}")` calls link across languages to `:id` / `{id}` / `<int:id>` routes.
pub(crate) fn build_canonical_route_map(symbols: &[BuildSymbol]) -> HashMap<String, Vec<SymbolId>> {
    let mut map: HashMap<String, Vec<SymbolId>> = HashMap::new();
    for sym in symbols {
        if sym.kind == crate::ir::SymbolKind::Route && sym.name.starts_with('/') {
            if let Some(norm) = crate::extract::framework::normalize_http_route(&sym.name) {
                map.entry(norm).or_default().push(sym.id);
            }
        }
    }
    map
}

pub(crate) fn resolve_canonical_route_targets<'a>(
    callee: &str,
    canonical_routes: &'a HashMap<String, Vec<SymbolId>>,
) -> Option<&'a [SymbolId]> {
    if !callee.starts_with('/') {
        return None;
    }
    let norm = crate::extract::framework::normalize_http_route(callee)?;
    canonical_routes
        .get(&norm)
        .filter(|v| !v.is_empty() && v.len() <= super::types::MAX_HEURISTIC_TARGETS)
        .map(Vec::as_slice)
}

pub(crate) fn push_resolved_edges(
    raw_edges: &mut Vec<(SymbolId, super::types::PackedEdge)>,
    caller: SymbolId,
    targets: &[SymbolId],
    line: u32,
    kind: super::types::EdgeKind,
    flags: u16,
) {
    // A call site carries no HTTP method, so several routes sharing one path (GET/POST/...) are a
    // guess, not a resolution.
    let confidence = if targets.len() == 1 {
        super::types::CONF_RESOLVED
    } else {
        super::types::CONF_HEURISTIC
    };
    for &target in targets {
        if target != caller {
            raw_edges.push((
                caller,
                super::types::PackedEdge {
                    target,
                    line,
                    kind,
                    confidence,
                    flags,
                },
            ));
        }
    }
}

#[cfg(test)]
mod export_search_tests {
    use super::*;

    #[test]
    fn dense_wildcard_reexports_finish() {
        // Every file re-exports every other: unmemoized this is 39^8 visits.
        let ids: Vec<FileId> = (0..40).map(FileId::from_index).collect();
        let reexports: ReexportMap = ids
            .iter()
            .map(|&from| {
                let to = ids.iter().filter(|&&t| t != from);
                (from, to.map(|&t| (t, Vec::new(), true)).collect())
            })
            .collect();
        assert!(
            resolve_exported_symbol(ids[0], "missing", &HashMap::new(), &reexports, 0).is_none()
        );
    }
}
