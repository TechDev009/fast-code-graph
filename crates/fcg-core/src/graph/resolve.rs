use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::graph::types::{BuildSymbol, ReexportMap};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile, RawCall};
use crate::resolve::WorkspaceResolver;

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

/// The `#[tauri::command]` functions an `invoke` or a tauri-specta `commands.x()` call names.
pub(crate) fn tauri_targets<'a>(
    call: &RawCall,
    commands: &'a HashMap<String, Vec<SymbolId>>,
) -> Option<&'a Vec<SymbolId>> {
    match call.receiver.as_deref() {
        Some("__tauri__") => commands.get(&call.callee),
        Some("commands") => commands.get(&camel_to_snake(&call.callee)),
        _ => None,
    }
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

/// Commands a script runs far more often than a function another folder happens to define.
const SHELL_COMMANDS: &[&str] = &[
    "awk", "cat", "cd", "chmod", "chown", "cp", "curl", "cut", "date", "echo", "env", "eval",
    "exec", "exit", "export", "false", "find", "git", "grep", "head", "kill", "local", "log", "ls",
    "make", "mkdir", "mv", "printf", "pwd", "read", "return", "rm", "sed", "set", "shift", "sleep",
    "sort", "source", "sudo", "tail", "tar", "test", "touch", "tr", "trap", "true", "unset",
    "wait", "wc", "wget", "xargs",
];

/// Shell scripts share one function namespace once sourced, often by a path built at run time, so
/// a name that only one of the repository's scripts defines is enough to link a call.
pub(crate) fn names_one_shell_function(
    callee: &str,
    cands: &[SymbolId],
    symbols: &[BuildSymbol],
    parsed_files: &[(String, ParsedFile)],
) -> bool {
    !SHELL_COMMANDS.contains(&callee)
        && cands
            .iter()
            .filter(|id| parsed_files[symbols[id.index()].file_id.index()].1.lang == Lang::Bash)
            .count()
            == 1
}

/// Languages whose references are keys and words rather than calls.
pub(crate) fn is_schema_or_text(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::GenericCode | Lang::Text | Lang::Css | Lang::Yaml | Lang::Json | Lang::Toml
    )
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
/// `std`/`core`/`alloc`, Go domain-qualified external modules, JVM/.NET platform namespaces, and
/// Python standard-library top-level modules (only checked after local resolution misses).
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
        Lang::Python => {
            !specifier.starts_with('.')
                && specifier.split('.').next().is_some_and(|top| {
                    super::python_stdlib::PYTHON_STDLIB
                        .binary_search(&top)
                        .is_ok()
                })
        }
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
            // `Config.default.f()` is inside when `Config` is declared here.
            let root = recv.split('.').next().unwrap_or(recv);
            is_builtin_receiver(recv)
                || external.contains(recv)
                || (root.starts_with(|c: char| c.is_ascii_uppercase())
                    && !declared.contains_key(recv)
                    && !declared.contains_key(root))
        }
    }
}

/// Whether a variable's `callee` is distinctive enough to mean the repository's only method of
/// that name: long and of several words, unlike `get` or `unwrap`.
pub(crate) fn names_one_thing(recv: &str, callee: &str) -> bool {
    callee.trim_matches('_').len() >= 12
        && super::ambient::several_words(callee)
        && !matches!(recv, "this" | "self" | "super" | "cls")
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

    /// Production code does not call into tests. Inside a crate's `src/`, though, Rust ships test
    /// helpers as ordinary library modules (`actix_web::test`), so a `test` name proves nothing.
    pub(crate) fn may_call(&self, target: FileId) -> bool {
        let path = &self.files[target.index()];
        let rust_library =
            path.ends_with(".rs") && (path.starts_with("src/") || path.contains("/src/"));
        self.is_test || rust_library || !Lang::is_test_path(path)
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

/// Resolves barrel re-exports (and same-file/imported `export { ... }` clauses) so callers land
/// directly on defining symbols.
pub(crate) fn build_reexport_edges(
    resolver: &WorkspaceResolver,
    parsed_files: &[(String, ParsedFile)],
) -> ReexportMap {
    let mut reexport_edges: ReexportMap = HashMap::new();
    for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
        if matches!(pf.lang, Lang::C | Lang::Cpp) {
            continue;
        }
        let file_id = FileId::from_index(fidx);
        for reexp in &pf.reexports {
            if reexp.specifier.is_empty() {
                for (exported, orig) in &reexp.names {
                    let imported = pf.imports.iter().find_map(|imp| {
                        let target_fid =
                            resolve_import_for_lang(resolver, pf.lang, rel_path, &imp.specifier)?;
                        if let Some((_, src_name)) =
                            imp.names.iter().find(|(local, _)| local == orig)
                        {
                            return Some((target_fid, src_name.clone()));
                        }
                        if imp.namespace.as_deref() == Some(orig.as_str()) {
                            return Some((target_fid, "*".to_owned()));
                        }
                        None
                    });
                    if let Some((tfid, src_name)) = imported {
                        reexport_edges.entry(file_id).or_default().push((
                            tfid,
                            vec![(exported.clone(), src_name)],
                            false,
                        ));
                    } else if exported != orig {
                        reexport_edges.entry(file_id).or_default().push((
                            file_id,
                            vec![(exported.clone(), orig.clone())],
                            false,
                        ));
                    }
                }
                continue;
            }
            if let Some(tfid) =
                resolve_import_for_lang(resolver, pf.lang, rel_path, &reexp.specifier)
            {
                reexport_edges.entry(file_id).or_default().push((
                    tfid,
                    reexp.names.clone(),
                    reexp.is_wildcard,
                ));
            }
        }
    }
    reexport_edges
}
