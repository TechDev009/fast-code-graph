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

/// Whether `name(..)` with no receiver can reach a method: not in these languages, which all
/// need `this.`, `self.` or a qualifier. Java, C++, Ruby and others resolve it implicitly.
pub(crate) fn bare_call_skips_methods(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::TypeScript
            | Lang::Tsx
            | Lang::JavaScript
            | Lang::Vue
            | Lang::Svelte
            | Lang::Python
            | Lang::Rust
            | Lang::Go
    )
}

/// An import specifier known to refer outside the repository: JS/TS package names, Rust
/// `std`/`core`/`alloc`, Go domain-qualified external modules, and JVM/.NET platform namespaces.
/// Python is intentionally omitted because stdlib and local top-level names are ambiguous without
/// a stdlib list.
pub(crate) fn is_package_specifier(lang: Lang, specifier: &str) -> bool {
    match lang {
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::Vue | Lang::Svelte => {
            !specifier.starts_with(['.', '/', '~', '#']) && !specifier.starts_with("@/")
        }
        Lang::Rust => {
            matches!(specifier.split("::").next(), Some("std" | "core" | "alloc"))
        }
        Lang::Go => {
            !specifier.starts_with('.')
                && specifier
                    .split('/')
                    .next()
                    .is_some_and(|host| host.contains('.'))
        }
        Lang::Java | Lang::Kotlin | Lang::CSharp => matches!(
            specifier.split('.').next(),
            Some(
                "java"
                    | "javax"
                    | "jakarta"
                    | "kotlin"
                    | "kotlinx"
                    | "android"
                    | "androidx"
                    | "System"
            )
        ),
        _ => false,
    }
}

/// Method names every collection, stream, emitter and promise has: on their own they say nothing
/// about which object a call is made on.
const UBIQUITOUS_METHODS: &[&str] = &[
    "add", "apply", "call", "catch", "clear", "close", "concat", "delete", "emit", "end",
    "entries", "every", "filter", "find", "flush", "forEach", "get", "has", "includes", "join",
    "keys", "map", "off", "on", "once", "open", "pop", "push", "read", "reduce", "remove", "run",
    "send", "set", "slice", "some", "sort", "split", "start", "stop", "test", "then", "toString",
    "update", "values", "write",
];

/// Calls that cannot land in this repository: builtins, package imports, and members of a type
/// nothing here declares.
pub(crate) fn calls_outside_repo(
    recv: Option<&str>,
    callee: &str,
    external: &HashSet<&str>,
    declared: &HashMap<String, Vec<SymbolId>>,
) -> bool {
    match recv {
        None => external.contains(callee),
        Some(recv) => {
            is_builtin_receiver(recv)
                || external.contains(recv)
                || (recv.starts_with(|c: char| c.is_ascii_uppercase())
                    && !declared.contains_key(recv))
        }
    }
}

/// Whether a variable's `callee` is distinctive enough to mean the repository's only method of
/// that name: long and of several words, unlike `get` or `unwrap`.
pub(crate) fn names_one_thing(recv: &str, callee: &str) -> bool {
    let words = callee.trim_matches('_');
    let several = words.contains('_')
        || words
            .as_bytes()
            .windows(2)
            .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
    words.len() >= 12 && several && !matches!(recv, "this" | "self" | "super" | "cls")
}

/// Whether `recv.callee()` may be a guess at `owner`'s method. A ubiquitous name needs more: the
/// caller importing `owner`, or a variable named after it, as `cache` is after `MemoryCache`.
pub(crate) fn may_guess_member(
    recv: &str,
    callee: &str,
    owner: Option<&str>,
    imports: &HashMap<String, SymbolId>,
) -> bool {
    if matches!(recv, "this" | "self" | "super" | "cls")
        || !UBIQUITOUS_METHODS.contains(&callee)
        || owner.is_some_and(|name| imports.contains_key(name))
    {
        return true;
    }
    let recv = recv.to_ascii_lowercase();
    let owner = owner.unwrap_or_default().to_ascii_lowercase();
    recv.len() >= 3 && owner.len() >= 3 && (owner.contains(&recv) || recv.contains(&owner))
}

/// What the calling file can plausibly name.
pub(crate) struct CallerScope<'a> {
    pub(crate) file_id: FileId,
    pub(crate) rel_path: &'a str,
    pub(crate) is_test: bool,
    pub(crate) imported: &'a HashSet<FileId>,
    pub(crate) files: &'a [String],
}

impl CallerScope<'_> {
    /// The same file, an imported one or a sibling.
    pub(crate) fn is_near(&self, target: FileId) -> bool {
        target == self.file_id
            || self.imported.contains(&target)
            || same_parent_dir(self.rel_path, &self.files[target.index()])
    }

    /// Production code does not call into tests.
    pub(crate) fn may_call(&self, target: FileId) -> bool {
        self.is_test || !Lang::is_test_path(&self.files[target.index()])
    }

    /// `recv.callee()` matched on the parent's name. A lowercase receiver is a variable, so it
    /// names nothing outside what is near.
    pub(crate) fn parent_scoped(
        &self,
        recv: &str,
        callee: &str,
        by_parent_name: &HashMap<(String, String), Vec<SymbolId>>,
        symbols: &[BuildSymbol],
    ) -> Vec<SymbolId> {
        let variable = recv.starts_with(|c: char| c.is_ascii_lowercase());
        by_parent_name
            .get(&(recv.to_owned(), callee.to_owned()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|target| {
                let fid = symbols[target.index()].file_id;
                (!variable || self.is_near(fid)) && self.may_call(fid)
            })
            .collect()
    }
}

/// Methods a call on a trait or interface name may reach, computed once per name pair: generated
/// code can give one trait thousands of implementors, called from thousands of places.
pub(crate) struct TraitDispatch<'a> {
    implementors: &'a HashMap<String, Vec<String>>,
    methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    cache: HashMap<(String, String), Vec<SymbolId>>,
}

impl<'a> TraitDispatch<'a> {
    pub(crate) fn new(
        implementors: &'a HashMap<String, Vec<String>>,
        methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    ) -> Self {
        Self {
            implementors,
            methods,
            cache: HashMap::new(),
        }
    }

    /// [`Self::methods`] without the caller itself.
    pub(crate) fn others(&mut self, base: &str, callee: &str, caller: SymbolId) -> Vec<SymbolId> {
        let found = self.methods(base, callee).iter().copied();
        found.filter(|&target| target != caller).collect()
    }

    /// Stops two past the edge cap, so dropping the caller still shows the set was too large.
    pub(crate) fn methods(&mut self, base: &str, callee: &str) -> &[SymbolId] {
        let Some(types) = self.implementors.get(base) else {
            return &[];
        };
        let methods = self.methods;
        self.cache
            .entry((base.to_owned(), callee.to_owned()))
            .or_insert_with(|| {
                let mut found = Vec::new();
                for implementor in types {
                    let key = (implementor.clone(), callee.to_owned());
                    for &target in methods.get(&key).into_iter().flatten() {
                        if !found.contains(&target) {
                            found.push(target);
                        }
                    }
                    if found.len() >= super::types::MAX_HEURISTIC_TARGETS + 2 {
                        break;
                    }
                }
                found
            })
    }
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

/// Edges to methods picked by the receiver's name or type, never back to the caller itself.
pub(crate) fn push_dispatch_edges(
    raw_edges: &mut Vec<(SymbolId, super::types::PackedEdge)>,
    caller: SymbolId,
    targets: &[SymbolId],
    line: u32,
    kind: super::types::EdgeKind,
    flags: u16,
) {
    for &target in targets.iter().filter(|&&target| target != caller) {
        raw_edges.push((
            caller,
            super::types::PackedEdge {
                target,
                line,
                kind,
                confidence: super::types::CONF_RESOLVED,
                flags,
            },
        ));
    }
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
