use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::cas::{
    fnv1a_64_lower, map_readonly, read_u16_le, read_u32_le, read_u64_le, IndexBacking,
};
use crate::ids::{FileId, SymbolId};
use crate::ir::{
    Lang, ParsedFile, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST, SYM_FLAG_TAURI_CMD,
};
use crate::resolve::WorkspaceResolver;
use crate::FcgError;

const GRAPH_MAGIC: &[u8; 8] = b"FCGCSR03";
const HEADER_LEN: usize = 96;
const FILE_REC_LEN: usize = 16;
const SYM_REC_LEN: usize = 44;
const NAME_IDX_LEN: usize = 12;
const EDGE_REC_LEN: usize = 12;
const MAX_HEURISTIC_TARGETS: usize = 8;
const MAX_HEURISTIC_CANDIDATES: usize = 128;
const MAX_IMPACT_VISITED: usize = 4_096;
const MAX_TRACE_VISITED: usize = 16_384;
const MAX_AFFECTED_VISITED: usize = 32_768;

type ReexportTarget = (FileId, Vec<(String, String)>, bool);
type ReexportMap = HashMap<FileId, Vec<ReexportTarget>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum EdgeKind {
    Contains = 0,
    Imports = 1,
    ImportsType = 2,
    Calls = 3,
    Inherits = 4,
    Implements = 5,
    References = 6,
    TestedBy = 7,
}

impl EdgeKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Contains,
            1 => Self::Imports,
            2 => Self::ImportsType,
            3 => Self::Calls,
            4 => Self::Inherits,
            5 => Self::Implements,
            6 => Self::References,
            7 => Self::TestedBy,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Contains => "CONTAINS",
            Self::Imports => "IMPORTS",
            Self::ImportsType => "IMPORTS_TYPE",
            Self::Calls => "CALLS",
            Self::Inherits => "INHERITS",
            Self::Implements => "IMPLEMENTS",
            Self::References => "REFERENCES",
            Self::TestedBy => "TESTED_BY",
        }
    }
}

pub const CONF_EXACT: u8 = 0;
pub const CONF_RESOLVED: u8 = 1;
pub const CONF_HEURISTIC: u8 = 2;

pub const EDGE_FLAG_IS_TEST: u16 = 1 << 0;

/// Compact 12-byte packed graph edge stored in CSR arrays.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PackedEdge {
    pub target: SymbolId,
    pub line: u32,
    pub kind: EdgeKind,
    pub confidence: u8,
    pub flags: u16,
}

#[derive(Debug, Clone, Copy)]
pub struct SymbolView<'a> {
    pub id: SymbolId,
    pub file_id: FileId,
    pub name: &'a str,
    pub parent: Option<&'a str>,
    pub kind: SymbolKind,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: &'a str,
    pub flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactDirection {
    Callers,
    Callees,
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactHit {
    pub hop: u8,
    pub score: f32,
    pub edge_kind: String,
    pub file_path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub symbol: String,
    pub signature: String,
    pub is_test: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphExportNode {
    pub id: SymbolId,
    pub name: String,
    pub parent: Option<String>,
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub signature: String,
    pub degree: usize,
    pub is_seed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphExportEdge {
    pub source: SymbolId,
    pub target: SymbolId,
    pub kind: String,
    pub confidence: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphExport {
    pub total_files: usize,
    pub total_symbols: usize,
    pub total_edges: usize,
    pub nodes: Vec<GraphExportNode>,
    pub edges: Vec<GraphExportEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceStep {
    pub sym_id: SymbolId,
    pub symbol: String,
    pub kind: String,
    pub file_path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
    pub edge_kind: Option<String>,
    pub confidence: Option<String>,
    pub call_line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TracePath {
    pub hops: usize,
    pub cost: u32,
    pub steps: Vec<TraceStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceResult {
    pub from: String,
    pub to: String,
    pub paths: Vec<TracePath>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AffectedTest {
    pub file_path: String,
    pub hop: u8,
    pub direct: bool,
    pub edge_kind: String,
    pub test_symbol: String,
    pub via_symbol: String,
    pub line_start: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AffectedTestsResult {
    pub changed_files: Vec<String>,
    pub direct: Vec<AffectedTest>,
    pub transitive: Vec<AffectedTest>,
    pub max_hops: u8,
    pub truncated: bool,
    pub input_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
}

struct BuildSymbol {
    id: SymbolId,
    file_id: FileId,
    name: String,
    parent: Option<String>,
    kind: SymbolKind,
    line_start: u32,
    line_end: u32,
    signature: String,
    flags: u8,
}

#[derive(Debug, Clone, Copy)]
struct SectionLayout {
    num_files: u32,
    num_symbols: u32,
    num_fwd_edges: u32,
    num_rev_edges: u32,
    string_pool_off: usize,
    string_pool_len: usize,
    files_off: usize,
    symbols_off: usize,
    name_index_off: usize,
    fwd_offsets_off: usize,
    fwd_edges_off: usize,
    rev_offsets_off: usize,
    rev_edges_off: usize,
}

/// Zero-copy `mmap`-backed Compressed Sparse Row (CSR) code graph (`FCGCSR03`).
/// Opening validates only the 96-byte header and section bounds (<0.1 ms, zero heap allocations).
#[derive(Debug)]
pub struct CodeGraph {
    backing: IndexBacking,
    layout: SectionLayout,
}

impl CodeGraph {
    pub fn build(repo_root: &Path, parsed_files: &[(String, ParsedFile)]) -> Self {
        let files: Vec<String> = parsed_files.iter().map(|(p, _)| p.clone()).collect();
        let file_langs: Vec<Lang> = parsed_files.iter().map(|(_, pf)| pf.lang).collect();
        let resolver = WorkspaceResolver::build(repo_root, &files);

        let mut symbols: Vec<BuildSymbol> = Vec::new();
        let mut file_root_sym: Vec<SymbolId> = Vec::with_capacity(files.len());
        let mut local_to_global: Vec<Vec<SymbolId>> = Vec::with_capacity(files.len());
        let mut file_exports: HashMap<(FileId, String), SymbolId> = HashMap::new();
        let mut global_by_name: HashMap<String, Vec<SymbolId>> = HashMap::new();
        let mut by_parent_name: HashMap<(String, String), Vec<SymbolId>> = HashMap::new();
        let mut tauri_commands: HashMap<String, Vec<SymbolId>> = HashMap::new();

        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = FileId::from_index(fidx);
            let file_is_test = Lang::is_test_path(rel_path);
            let root_id = SymbolId::from_index(symbols.len());
            file_root_sym.push(root_id);
            symbols.push(BuildSymbol {
                id: root_id,
                file_id,
                name: rel_path.clone(),
                parent: None,
                kind: SymbolKind::File,
                line_start: 1,
                line_end: pf.line_count.max(1),
                signature: rel_path.clone(),
                flags: if file_is_test { SYM_FLAG_IS_TEST } else { 0 },
            });

            let mut local_map = Vec::with_capacity(pf.symbols.len());
            for raw in &pf.symbols {
                let sym_id = SymbolId::from_index(symbols.len());
                let flags = raw.flags | if file_is_test { SYM_FLAG_IS_TEST } else { 0 };
                symbols.push(BuildSymbol {
                    id: sym_id,
                    file_id,
                    name: raw.name.clone(),
                    parent: raw.parent.clone(),
                    kind: raw.kind,
                    line_start: raw.line_start,
                    line_end: raw.line_end,
                    signature: raw.signature.clone(),
                    flags,
                });
                local_map.push(sym_id);

                if (flags & SYM_FLAG_EXPORTED) != 0
                    || !file_exports.contains_key(&(file_id, raw.name.clone()))
                {
                    file_exports.insert((file_id, raw.name.clone()), sym_id);
                }
                global_by_name
                    .entry(raw.name.clone())
                    .or_default()
                    .push(sym_id);
                if let Some(parent) = &raw.parent {
                    by_parent_name
                        .entry((parent.clone(), raw.name.clone()))
                        .or_default()
                        .push(sym_id);
                }
                if (flags & SYM_FLAG_TAURI_CMD) != 0 {
                    tauri_commands
                        .entry(raw.name.clone())
                        .or_default()
                        .push(sym_id);
                }
            }
            local_to_global.push(local_map);
        }

        // Index trait/interface -> concrete implementor type names for static polymorphic dispatch.
        let mut implementors_by_base: HashMap<String, Vec<String>> = HashMap::new();
        for (fidx, (_, pf)) in parsed_files.iter().enumerate() {
            for tref in &pf.type_refs {
                if let Some((impl_ty, trait_ty)) = tref.target_name.split_once("::") {
                    if !impl_ty.is_empty() && !trait_ty.is_empty() {
                        implementors_by_base
                            .entry(trait_ty.to_owned())
                            .or_default()
                            .push(impl_ty.to_owned());
                    }
                } else if let Some(src_idx) = tref.source_sym_idx {
                    if let Some(&global_id) = local_to_global[fidx].get(src_idx as usize) {
                        let impl_name = symbols[global_id.index()].name.clone();
                        implementors_by_base
                            .entry(tref.target_name.clone())
                            .or_default()
                            .push(impl_name);
                    }
                }
            }
        }

        for list in implementors_by_base.values_mut() {
            list.sort_unstable();
            list.dedup();
        }

        // Resolve barrel re-exports (depth <= 8) so callers land directly on defining symbols.
        let mut reexport_edges: ReexportMap = HashMap::new();
        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = FileId::from_index(fidx);
            for reexp in &pf.reexports {
                let target_fid =
                    resolve_import_for_lang(&resolver, pf.lang, rel_path, &reexp.specifier);
                if let Some(tfid) = target_fid {
                    reexport_edges.entry(file_id).or_default().push((
                        tfid,
                        reexp.names.clone(),
                        reexp.is_wildcard,
                    ));
                }
            }
        }

        let mut raw_edges: Vec<(SymbolId, PackedEdge)> = Vec::new();

        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = FileId::from_index(fidx);
            let file_sym = file_root_sym[fidx];
            let file_is_test = Lang::is_test_path(rel_path);
            let mut imported_bindings: HashMap<String, SymbolId> = HashMap::new();
            let mut namespace_bindings: HashMap<String, FileId> = HashMap::new();
            let mut imported_fids: HashSet<FileId> = HashSet::new();

            // 1. Imports
            for imp in &pf.imports {
                let Some(target_fid) =
                    resolve_import_for_lang(&resolver, pf.lang, rel_path, &imp.specifier)
                else {
                    continue;
                };
                imported_fids.insert(target_fid);
                let target_file_sym = file_root_sym[target_fid.index()];
                let edge_flags = if file_is_test { EDGE_FLAG_IS_TEST } else { 0 };
                raw_edges.push((
                    file_sym,
                    PackedEdge {
                        target: target_file_sym,
                        line: imp.line,
                        kind: if imp.is_type_only {
                            EdgeKind::ImportsType
                        } else {
                            EdgeKind::Imports
                        },
                        confidence: CONF_EXACT,
                        flags: edge_flags,
                    },
                ));

                if let Some(ns) = &imp.namespace {
                    namespace_bindings.insert(ns.clone(), target_fid);
                }
                for (local_name, exported_name) in &imp.names {
                    if let Some(target_sym) = resolve_exported_symbol(
                        target_fid,
                        exported_name,
                        &file_exports,
                        &reexport_edges,
                        0,
                    ) {
                        imported_bindings.insert(local_name.clone(), target_sym);
                        raw_edges.push((
                            file_sym,
                            PackedEdge {
                                target: target_sym,
                                line: imp.line,
                                kind: if imp.is_type_only {
                                    EdgeKind::ImportsType
                                } else {
                                    EdgeKind::Imports
                                },
                                confidence: CONF_EXACT,
                                flags: edge_flags,
                            },
                        ));
                    }
                }
            }

            // 2. Calls (Tier 0 Exact -> Tier 1 Resolved -> Tier 2 Heuristic capped at <= 8)
            for call in &pf.calls {
                let caller_sym = call
                    .caller_sym_idx
                    .and_then(|idx| local_to_global[fidx].get(idx as usize).copied())
                    .unwrap_or(file_sym);
                let is_test = (symbols[caller_sym.index()].flags & SYM_FLAG_IS_TEST) != 0;
                let edge_flags = if is_test { EDGE_FLAG_IS_TEST } else { 0 };
                let edge_kind = if is_test {
                    EdgeKind::TestedBy
                } else {
                    EdgeKind::Calls
                };

                if call.receiver.is_none() {
                    if let Some(&target_sym) = imported_bindings.get(&call.callee) {
                        raw_edges.push((
                            caller_sym,
                            PackedEdge {
                                target: target_sym,
                                line: call.line,
                                kind: edge_kind,
                                confidence: CONF_EXACT,
                                flags: edge_flags,
                            },
                        ));
                        continue;
                    }
                    if let Some(&local_sym) = file_exports.get(&(file_id, call.callee.clone())) {
                        if symbols[local_sym.index()].kind != SymbolKind::Route {
                            if local_sym != caller_sym {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: local_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence: CONF_EXACT,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                            continue;
                        }
                    }
                }

                if call.receiver.as_deref() == Some("__tauri__") {
                    if let Some(targets) = tauri_commands.get(&call.callee) {
                        for &target_sym in targets {
                            if target_sym != caller_sym {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: target_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence: CONF_RESOLVED,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                        }
                        continue;
                    }
                }

                // tauri-specta typed commands: `commands.getSystemMetrics()` -> `#[tauri::command] fn get_system_metrics`
                if call.receiver.as_deref() == Some("commands") {
                    let snake = camel_to_snake(&call.callee);
                    if let Some(targets) = tauri_commands.get(&snake) {
                        for &target_sym in targets {
                            if target_sym != caller_sym {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: target_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence: CONF_RESOLVED,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                        }
                        continue;
                    }
                }

                if let Some(recv) = &call.receiver {
                    if let Some(&ns_fid) = namespace_bindings.get(recv) {
                        if let Some(target_sym) = resolve_exported_symbol(
                            ns_fid,
                            &call.callee,
                            &file_exports,
                            &reexport_edges,
                            0,
                        ) {
                            raw_edges.push((
                                caller_sym,
                                PackedEdge {
                                    target: target_sym,
                                    line: call.line,
                                    kind: edge_kind,
                                    confidence: CONF_RESOLVED,
                                    flags: edge_flags,
                                },
                            ));
                            continue;
                        }
                    }

                    // Tier 1b: Type-aware parent-scoped method dispatch (`svc.run()` where `svc: BillingService`)
                    if let Some(targets) = by_parent_name.get(&(recv.clone(), call.callee.clone()))
                    {
                        for &target_sym in targets {
                            if target_sym != caller_sym {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: target_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence: CONF_RESOLVED,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                        }
                        continue;
                    }

                    // Tier 1c: Interface / trait polymorphic dispatch (`runner.run()` -> concrete implementors)
                    if let Some(impl_types) = implementors_by_base.get(recv) {
                        let mut resolved_impls: Vec<SymbolId> = Vec::new();
                        for impl_ty in impl_types {
                            if let Some(targets) =
                                by_parent_name.get(&(impl_ty.clone(), call.callee.clone()))
                            {
                                for &target_sym in targets {
                                    if target_sym != caller_sym
                                        && !resolved_impls.contains(&target_sym)
                                    {
                                        resolved_impls.push(target_sym);
                                    }
                                }
                            }
                        }
                        if !resolved_impls.is_empty()
                            && resolved_impls.len() <= MAX_HEURISTIC_TARGETS
                        {
                            for target_sym in resolved_impls {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: target_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence: CONF_RESOLVED,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                            continue;
                        }
                    }
                }

                if let Some(cands) = global_by_name.get(&call.callee) {
                    // Skip ambiguous buckets entirely so results never depend on insertion order.
                    if cands.len() > MAX_HEURISTIC_CANDIDATES {
                        continue;
                    }
                    let caller_parent = symbols[caller_sym.index()].parent.as_deref();
                    if caller_parent.is_some() && call.receiver.as_deref() == caller_parent {
                        continue;
                    }
                    let caller_is_route = symbols[caller_sym.index()].kind == SymbolKind::Route;
                    let is_schema_or_text = matches!(
                        pf.lang,
                        Lang::GenericCode
                            | Lang::Text
                            | Lang::Css
                            | Lang::Yaml
                            | Lang::Json
                            | Lang::Toml
                    );
                    let skip_builtin = call.receiver.as_deref().is_some_and(is_builtin_receiver);
                    if !skip_builtin {
                        let mut filtered: Vec<(SymbolId, u8)> = Vec::new();
                        for &target_sym in cands {
                            if filtered.len() > MAX_HEURISTIC_TARGETS {
                                break;
                            }
                            if target_sym == caller_sym {
                                continue;
                            }
                            let target = &symbols[target_sym.index()];
                            if target.kind == SymbolKind::Route {
                                filtered.push((target_sym, CONF_RESOLVED));
                                continue;
                            }
                            if matches!(target.kind, SymbolKind::File | SymbolKind::Heading) {
                                continue;
                            }
                            let target_lang = parsed_files[target.file_id.index()].1.lang;
                            if !langs_compatible_for_heuristic(pf.lang, target_lang) {
                                continue;
                            }
                            if is_schema_or_text || caller_is_route {
                                filtered.push((target_sym, CONF_HEURISTIC));
                                continue;
                            }
                            let target_path = &files[target.file_id.index()];
                            let is_local_or_imported = target.file_id == file_id
                                || imported_fids.contains(&target.file_id)
                                || same_parent_dir(rel_path, target_path);

                            if let Some(recv) = call.receiver.as_deref() {
                                if !is_local_or_imported {
                                    continue;
                                }
                                if target.parent.is_none() {
                                    // Allow module-qualified calls like `views.list_users` -> `views.py`,
                                    // but block arbitrary `obj.foo()` from matching free functions.
                                    let stem_matches = target.file_id != file_id
                                        && file_stem(target_path).is_some_and(|stem| stem == recv);
                                    if !stem_matches {
                                        continue;
                                    }
                                } else if matches!(recv, "this" | "self" | "super" | "cls")
                                    && target.parent.as_deref() != caller_parent
                                {
                                    continue;
                                }
                            } else if !is_local_or_imported {
                                continue;
                            }
                            filtered.push((target_sym, CONF_HEURISTIC));
                        }
                        if filtered.len() <= MAX_HEURISTIC_TARGETS {
                            for (target_sym, confidence) in filtered {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: target_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                        }
                    }
                }
            }

            // 3. Type refs (extends / implements / impl Trait for Type)
            for tref in &pf.type_refs {
                let src_sym = tref
                    .source_sym_idx
                    .and_then(|idx| local_to_global[fidx].get(idx as usize).copied())
                    .unwrap_or(file_sym);
                let target_lookup = tref
                    .target_name
                    .rsplit("::")
                    .next()
                    .unwrap_or(&tref.target_name);
                let edge_kind = if tref.is_implements {
                    EdgeKind::Implements
                } else {
                    EdgeKind::Inherits
                };
                if let Some(&target_sym) = imported_bindings.get(target_lookup) {
                    raw_edges.push((
                        src_sym,
                        PackedEdge {
                            target: target_sym,
                            line: tref.line,
                            kind: edge_kind,
                            confidence: CONF_EXACT,
                            flags: 0,
                        },
                    ));
                } else if let Some(cands) = global_by_name.get(target_lookup) {
                    if cands.len() > MAX_HEURISTIC_CANDIDATES {
                        continue;
                    }
                    let compat: Vec<SymbolId> = cands
                        .iter()
                        .copied()
                        .filter(|&target_sym| {
                            if target_sym == src_sym {
                                return false;
                            }
                            let target_lang = parsed_files
                                [symbols[target_sym.index()].file_id.index()]
                            .1
                            .lang;
                            langs_compatible_for_heuristic(pf.lang, target_lang)
                        })
                        .collect();
                    if compat.len() <= 4 {
                        for target_sym in compat {
                            raw_edges.push((
                                src_sym,
                                PackedEdge {
                                    target: target_sym,
                                    line: tref.line,
                                    kind: edge_kind,
                                    confidence: CONF_HEURISTIC,
                                    flags: 0,
                                },
                            ));
                        }
                    }
                }
            }
        }

        let num_syms = symbols.len();
        let (fwd_offsets, fwd_edges) = build_csr(num_syms, &raw_edges, false);
        let (rev_offsets, rev_edges) = build_csr(num_syms, &raw_edges, true);

        encode_fcgcsr03(
            &files,
            &file_langs,
            &file_root_sym,
            &symbols,
            &fwd_offsets,
            &fwd_edges,
            &rev_offsets,
            &rev_edges,
        )
    }

    pub fn file_count(&self) -> usize {
        self.layout.num_files as usize
    }

    pub fn symbol_count(&self) -> usize {
        self.layout.num_symbols as usize
    }

    pub fn edge_count(&self) -> usize {
        self.layout.num_fwd_edges as usize
    }

    pub fn file_path(&self, file_id: FileId) -> Option<&str> {
        if file_id.0 >= self.layout.num_files {
            return None;
        }
        let rec_off = self.layout.files_off + file_id.index() * FILE_REC_LEN;
        let path_off = read_u32_le(&self.backing, rec_off)?;
        let path_len = read_u32_le(&self.backing, rec_off + 4)?;
        self.pool_str(path_off, path_len)
    }

    /// Zero-allocation O(log N) lookup of a `FileId` by its repo-relative path.
    pub fn file_id_by_path(&self, target: &str) -> Option<FileId> {
        let mut lo = 0u32;
        let mut hi = self.layout.num_files;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let Some(p) = self.file_path(FileId(mid)) else {
                break;
            };
            match p.cmp(target) {
                std::cmp::Ordering::Equal => return Some(FileId(mid)),
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        // Defensive fallback for small synthetic test graphs built with unsorted paths.
        if self.layout.num_files <= 64 {
            for id in 0..self.layout.num_files {
                if self.file_path(FileId(id)) == Some(target) {
                    return Some(FileId(id));
                }
            }
        }
        None
    }

    pub fn file_root_sym(&self, file_id: FileId) -> Option<SymbolId> {
        if file_id.0 >= self.layout.num_files {
            return None;
        }
        let rec_off = self.layout.files_off + file_id.index() * FILE_REC_LEN;
        read_u32_le(&self.backing, rec_off + 8).map(SymbolId)
    }

    /// O(symbols_in_file) lookup using the contiguous per-file symbol layout in `FCGCSR03`.
    pub fn file_symbol_ids(&self, file_id: FileId) -> Vec<SymbolId> {
        let Some(SymbolId(start)) = self.file_root_sym(file_id) else {
            return Vec::new();
        };
        let end = if file_id.0.saturating_add(1) < self.layout.num_files {
            self.file_root_sym(FileId(file_id.0 + 1))
                .map_or(self.layout.num_symbols, |next| next.0)
        } else {
            self.layout.num_symbols
        }
        .min(self.layout.num_symbols);
        if start > end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity((end - start) as usize);
        for sym_id in (start..end).map(SymbolId) {
            if self.symbol(sym_id).is_some_and(|s| s.file_id == file_id) {
                out.push(sym_id);
            }
        }
        out
    }

    pub fn files_iter(&self) -> impl Iterator<Item = (FileId, &str)> + '_ {
        (0..self.layout.num_files)
            .map(FileId)
            .filter_map(|fid| Some((fid, self.file_path(fid)?)))
    }

    pub fn symbol(&self, sym_id: SymbolId) -> Option<SymbolView<'_>> {
        if sym_id.0 >= self.layout.num_symbols {
            return None;
        }
        let bytes: &[u8] = &self.backing;
        let off = self.layout.symbols_off + sym_id.index() * SYM_REC_LEN;
        let id = SymbolId(read_u32_le(bytes, off)?);
        let file_id = FileId(read_u32_le(bytes, off + 4)?);
        let line_start = read_u32_le(bytes, off + 8)?;
        let line_end = read_u32_le(bytes, off + 12)?;
        let name_off = read_u32_le(bytes, off + 16)?;
        let name_len = read_u32_le(bytes, off + 20)?;
        let parent_off = read_u32_le(bytes, off + 24)?;
        let parent_len = read_u32_le(bytes, off + 28)?;
        let sig_off = read_u32_le(bytes, off + 32)?;
        let sig_len = read_u32_le(bytes, off + 36)?;
        let kind = SymbolKind::from_u8(*bytes.get(off + 40)?)?;
        let flags = *bytes.get(off + 41)?;

        let name = self.pool_str(name_off, name_len)?;
        let parent = if parent_len > 0 {
            self.pool_str(parent_off, parent_len)
        } else {
            None
        };
        let signature = self.pool_str(sig_off, sig_len)?;

        Some(SymbolView {
            id,
            file_id,
            name,
            parent,
            kind,
            line_start,
            line_end,
            signature,
            flags,
        })
    }

    pub fn symbols_iter(&self) -> impl Iterator<Item = SymbolView<'_>> + '_ {
        (0..self.layout.num_symbols).filter_map(|id| self.symbol(SymbolId(id)))
    }

    /// O(log N) exact/case-insensitive symbol lookup using the sorted `name_index`.
    pub fn lookup_symbols_by_name_ci(&self, query: &str) -> Vec<SymbolView<'_>> {
        let count = self.layout.num_symbols as usize;
        if count == 0 || query.is_empty() {
            return Vec::new();
        }
        let target_hash = fnv1a_64_lower(query);
        let bytes: &[u8] = &self.backing;
        let base = self.layout.name_index_off;

        // Lower-bound binary search for `target_hash`.
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let h = read_u64_le(bytes, base + mid * NAME_IDX_LEN).unwrap_or(u64::MAX);
            if h < target_hash {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        let mut out = Vec::new();
        let mut idx = lo;
        while idx < count {
            let entry_off = base + idx * NAME_IDX_LEN;
            let Some(h) = read_u64_le(bytes, entry_off) else {
                break;
            };
            if h != target_hash {
                break;
            }
            if let Some(sym_id) = read_u32_le(bytes, entry_off + 8) {
                if let Some(sym) = self.symbol(SymbolId(sym_id)) {
                    if sym.kind != SymbolKind::File && sym.name.eq_ignore_ascii_case(query) {
                        out.push(sym);
                    }
                }
            }
            idx += 1;
        }
        out
    }

    fn pool_str(&self, rel_off: u32, len: u32) -> Option<&str> {
        let start = self.layout.string_pool_off.checked_add(rel_off as usize)?;
        let end = start.checked_add(len as usize)?;
        let pool_end = self
            .layout
            .string_pool_off
            .checked_add(self.layout.string_pool_len)?;
        if end > pool_end {
            return None;
        }
        std::str::from_utf8(self.backing.get(start..end)?).ok()
    }

    fn edge_range(&self, sym_id: SymbolId, use_rev: bool) -> (usize, usize) {
        if sym_id.0 >= self.layout.num_symbols {
            return (0, 0);
        }
        let offsets_base = if use_rev {
            self.layout.rev_offsets_off
        } else {
            self.layout.fwd_offsets_off
        };
        let max_edges = if use_rev {
            self.layout.num_rev_edges as usize
        } else {
            self.layout.num_fwd_edges as usize
        };
        let idx = sym_id.index();
        let start = read_u32_le(&self.backing, offsets_base + idx * 4).unwrap_or(0) as usize;
        let end = read_u32_le(&self.backing, offsets_base + (idx + 1) * 4).unwrap_or(0) as usize;
        if start <= end && end <= max_edges {
            (start, end)
        } else {
            (0, 0)
        }
    }

    fn read_edge(&self, edge_idx: usize, use_rev: bool) -> Option<PackedEdge> {
        let edges_base = if use_rev {
            self.layout.rev_edges_off
        } else {
            self.layout.fwd_edges_off
        };
        let off = edges_base + edge_idx * EDGE_REC_LEN;
        let bytes: &[u8] = &self.backing;
        let target = SymbolId(read_u32_le(bytes, off)?);
        let line = read_u32_le(bytes, off + 4)?;
        let kind = EdgeKind::from_u8(*bytes.get(off + 8)?)?;
        let confidence = *bytes.get(off + 9)?;
        let flags = read_u16_le(bytes, off + 10)?;
        Some(PackedEdge {
            target,
            line,
            kind,
            confidence,
            flags,
        })
    }

    /// Iterates over all outgoing forward edges from `sym_id` without allocating.
    pub fn outgoing_edges(&self, sym_id: SymbolId) -> impl Iterator<Item = PackedEdge> + '_ {
        let (start, end) = self.edge_range(sym_id, false);
        (start..end).filter_map(|idx| self.read_edge(idx, false))
    }

    /// Iterates over all incoming reverse edges into `sym_id` without allocating.
    pub fn incoming_edges(&self, sym_id: SymbolId) -> impl Iterator<Item = PackedEdge> + '_ {
        let (start, end) = self.edge_range(sym_id, true);
        (start..end).filter_map(|idx| self.read_edge(idx, true))
    }

    /// Hub-dampened BFS blast-radius query from seed symbol IDs.
    pub fn impact(
        &self,
        seed_ids: &[SymbolId],
        direction: ImpactDirection,
        max_hops: u8,
        include_tests: bool,
    ) -> (Vec<ImpactHit>, usize) {
        let mut visited: HashSet<SymbolId> = seed_ids.iter().copied().collect();
        let mut queue: VecDeque<(SymbolId, u8, f32)> =
            seed_ids.iter().map(|&id| (id, 0u8, 1.0f32)).collect();
        let mut hits: Vec<ImpactHit> = Vec::new();
        let mut hidden_tests = 0usize;

        while let Some((cur, hop, cur_score)) = queue.pop_front() {
            if hop >= max_hops {
                continue;
            }
            let next_hop = hop + 1;
            let dirs: &[bool] = match direction {
                ImpactDirection::Callers => &[true],
                ImpactDirection::Callees => &[false],
                ImpactDirection::Both => &[true, false],
            };

            for &use_rev in dirs {
                let (start, end) = self.edge_range(cur, use_rev);
                let deg = end.saturating_sub(start);
                let degree_penalty = 1.0 / (1.0 + (deg as f32).ln_1p() * 0.15);
                for edge_idx in start..end {
                    let Some(edge) = self.read_edge(edge_idx, use_rev) else {
                        continue;
                    };
                    let target_sym = self.symbol(edge.target);
                    let is_test = (edge.flags & EDGE_FLAG_IS_TEST) != 0
                        || edge.kind == EdgeKind::TestedBy
                        || target_sym.is_some_and(|s| (s.flags & SYM_FLAG_IS_TEST) != 0);
                    if is_test && !include_tests {
                        hidden_tests += 1;
                        continue;
                    }
                    if visited.len() >= MAX_IMPACT_VISITED || !visited.insert(edge.target) {
                        continue;
                    }
                    let conf_w = match edge.confidence {
                        CONF_EXACT => 1.0,
                        CONF_RESOLVED => 0.75,
                        _ => 0.35,
                    };
                    let hop_decay = 0.78f32.powi(i32::from(next_hop - 1));
                    let score = (cur_score * conf_w * hop_decay * degree_penalty).clamp(0.01, 1.0);
                    if let Some(sym) = target_sym {
                        let file_path = self.file_path(sym.file_id).unwrap_or_default().to_owned();
                        hits.push(ImpactHit {
                            hop: next_hop,
                            score,
                            edge_kind: edge.kind.as_str().to_owned(),
                            file_path,
                            line_start: sym.line_start,
                            line_end: sym.line_end,
                            symbol: sym.name.to_owned(),
                            signature: sym.signature.to_owned(),
                            is_test,
                        });
                        queue.push_back((edge.target, next_hop, score));
                    }
                }
            }
        }

        hits.sort_by(|a, b| {
            a.hop
                .cmp(&b.hop)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.file_path.cmp(&b.file_path))
        });

        (hits, hidden_tests)
    }

    /// Confidence-weighted Dijkstra path search from `from_ids` to `to_ids`, returning the
    /// shortest execution path plus up to `max_paths - 1` distinct alternative paths.
    pub fn trace_paths(
        &self,
        from_ids: &[SymbolId],
        to_ids: &[SymbolId],
        max_hops: u8,
        max_paths: usize,
        include_tests: bool,
    ) -> Vec<TracePath> {
        if from_ids.is_empty() || to_ids.is_empty() {
            return Vec::new();
        }
        let hop_cap = max_hops.clamp(1, 12);
        let path_cap = max_paths.clamp(1, 5);
        let to_set: HashSet<SymbolId> = to_ids.iter().copied().collect();

        let mut results: Vec<TracePath> = Vec::new();
        let mut seen_node_seqs: HashSet<Vec<SymbolId>> = HashSet::new();
        let mut blocked_edges: HashSet<(SymbolId, SymbolId)> = HashSet::new();
        let mut penalized_nodes: HashSet<SymbolId> = HashSet::new();

        for attempt in 0..(path_cap * 3) {
            if results.len() >= path_cap {
                break;
            }
            let Some(path_nodes) = self.dijkstra_shortest(
                from_ids,
                &to_set,
                hop_cap,
                include_tests,
                &blocked_edges,
                &penalized_nodes,
            ) else {
                break;
            };

            let seq: Vec<SymbolId> = path_nodes.iter().map(|(id, _)| *id).collect();
            if seen_node_seqs.insert(seq.clone()) {
                if let Some(trace_path) = self.materialize_trace_path(&path_nodes) {
                    results.push(trace_path);
                }
            }

            if seq.len() >= 2 {
                let block_idx = if seq.len() > 2 {
                    (attempt % (seq.len() - 1)).min(seq.len() - 2)
                } else {
                    0
                };
                blocked_edges.insert((seq[block_idx], seq[block_idx + 1]));
                for &mid in &seq[1..seq.len() - 1] {
                    penalized_nodes.insert(mid);
                }
            } else {
                break;
            }
        }

        results.sort_by(|a, b| a.cost.cmp(&b.cost).then_with(|| a.hops.cmp(&b.hops)));
        results
    }

    fn dijkstra_shortest(
        &self,
        from_ids: &[SymbolId],
        to_set: &HashSet<SymbolId>,
        max_hops: u8,
        include_tests: bool,
        blocked_edges: &HashSet<(SymbolId, SymbolId)>,
        penalized_nodes: &HashSet<SymbolId>,
    ) -> Option<Vec<(SymbolId, Option<PackedEdge>)>> {
        let mut heap: BinaryHeap<Reverse<(u32, u8, SymbolId)>> = BinaryHeap::new();
        let mut best_cost: HashMap<SymbolId, u32> = HashMap::new();
        let mut parent: HashMap<SymbolId, (SymbolId, PackedEdge)> = HashMap::new();
        let mut expanded = 0usize;

        for &sid in from_ids {
            if best_cost.insert(sid, 0).is_none() {
                heap.push(Reverse((0, 0, sid)));
            }
        }

        let mut found_target: Option<SymbolId> = None;
        while let Some(Reverse((cost, hops, cur))) = heap.pop() {
            if cost > best_cost.get(&cur).copied().unwrap_or(u32::MAX) {
                continue;
            }
            if hops > 0 && to_set.contains(&cur) {
                found_target = Some(cur);
                break;
            }
            if hops >= max_hops {
                continue;
            }
            expanded += 1;
            if expanded > MAX_TRACE_VISITED {
                break;
            }

            let (start, end) = self.edge_range(cur, false);
            for edge_idx in start..end {
                let Some(edge) = self.read_edge(edge_idx, false) else {
                    continue;
                };
                if edge.target == cur || blocked_edges.contains(&(cur, edge.target)) {
                    continue;
                }
                let target_sym = self.symbol(edge.target);
                let is_test = (edge.flags & EDGE_FLAG_IS_TEST) != 0
                    || edge.kind == EdgeKind::TestedBy
                    || target_sym.is_some_and(|s| (s.flags & SYM_FLAG_IS_TEST) != 0);
                if is_test && !include_tests && !to_set.contains(&edge.target) {
                    continue;
                }

                let weight = edge_trace_weight(edge);
                let pen_w: u32 =
                    if penalized_nodes.contains(&edge.target) && !to_set.contains(&edge.target) {
                        12
                    } else {
                        0
                    };
                let next_cost = cost.saturating_add(weight).saturating_add(pen_w);
                let prev_best = best_cost.get(&edge.target).copied().unwrap_or(u32::MAX);
                if next_cost < prev_best {
                    best_cost.insert(edge.target, next_cost);
                    parent.insert(edge.target, (cur, edge));
                    heap.push(Reverse((next_cost, hops + 1, edge.target)));
                }
            }
        }

        let target = found_target?;
        let mut rev_path: Vec<(SymbolId, Option<PackedEdge>)> = Vec::new();
        let mut cur = target;
        let mut guard = 0usize;
        while guard <= usize::from(max_hops) + 1 {
            guard += 1;
            if let Some(&(prev, edge)) = parent.get(&cur) {
                rev_path.push((cur, Some(edge)));
                cur = prev;
            } else {
                rev_path.push((cur, None));
                break;
            }
        }
        rev_path.reverse();
        Some(rev_path)
    }

    fn materialize_trace_path(&self, raw: &[(SymbolId, Option<PackedEdge>)]) -> Option<TracePath> {
        if raw.len() < 2 {
            return None;
        }
        let mut steps = Vec::with_capacity(raw.len());
        let mut total_cost = 0u32;
        for &(sym_id, edge_opt) in raw {
            let sym = self.symbol(sym_id)?;
            let file_path = self.file_path(sym.file_id).unwrap_or_default().to_owned();
            let (edge_kind, confidence, call_line) = if let Some(edge) = edge_opt {
                total_cost = total_cost.saturating_add(edge_trace_weight(edge));
                let conf_str = match edge.confidence {
                    CONF_EXACT => "exact",
                    CONF_RESOLVED => "resolved",
                    _ => "heuristic",
                };
                (
                    Some(edge.kind.as_str().to_owned()),
                    Some(conf_str.to_owned()),
                    (edge.line > 0).then_some(edge.line),
                )
            } else {
                (None, None, None)
            };
            steps.push(TraceStep {
                sym_id,
                symbol: sym.name.to_owned(),
                kind: sym.kind.as_str().to_owned(),
                file_path,
                line_start: sym.line_start,
                line_end: sym.line_end,
                signature: sym.signature.to_owned(),
                edge_kind,
                confidence,
                call_line,
            });
        }
        Some(TracePath {
            hops: steps.len().saturating_sub(1),
            cost: total_cost,
            steps,
        })
    }

    /// Transitive affected test selection beyond `impact`'s 4-hop cap (up to 16 hops).
    /// Walks reverse graph edges from all symbols in `changed_file_ids` and partitions discovered
    /// test files into `direct` (changed test files or 1-hop callers/importers) vs `transitive`.
    pub fn affected_tests(&self, changed_file_ids: &[FileId], max_hops: u8) -> AffectedTestsResult {
        self.walk_tests(changed_file_ids, &[], max_hops)
    }

    /// Whether any test reaches this symbol itself, not merely the file that declares it.
    pub fn symbol_has_tests(&self, sym_id: SymbolId, max_hops: u8) -> bool {
        let found = self.walk_tests(&[], &[sym_id], max_hops);
        !found.direct.is_empty() || !found.transitive.is_empty()
    }

    fn walk_tests(
        &self,
        changed_file_ids: &[FileId],
        seed_symbol_ids: &[SymbolId],
        max_hops: u8,
    ) -> AffectedTestsResult {
        let hop_cap = max_hops.clamp(1, 16);
        let changed_set: HashSet<FileId> = changed_file_ids.iter().copied().collect();
        let mut changed_files: Vec<String> = Vec::with_capacity(changed_set.len());
        let mut by_test_file: HashMap<String, AffectedTest> = HashMap::new();
        let mut visited: HashSet<SymbolId> = HashSet::new();
        let mut queue: VecDeque<(SymbolId, u8)> = VecDeque::new();
        let mut truncated = false;

        for &fid in &changed_set {
            if let Some(path) = self.file_path(fid) {
                let path_str = path.to_owned();
                changed_files.push(path_str.clone());
                if Lang::is_test_path(path) {
                    by_test_file
                        .entry(path_str.clone())
                        .or_insert(AffectedTest {
                            file_path: path_str.clone(),
                            hop: 0,
                            direct: true,
                            edge_kind: "CHANGED".to_owned(),
                            test_symbol: path_str.clone(),
                            via_symbol: path_str,
                            line_start: 1,
                        });
                }
            }
            for sym_id in self.file_symbol_ids(fid) {
                if visited.insert(sym_id) {
                    queue.push_back((sym_id, 0));
                }
            }
        }

        for &sym_id in seed_symbol_ids {
            if visited.insert(sym_id) {
                queue.push_back((sym_id, 0));
            }
        }

        while let Some((cur, hop)) = queue.pop_front() {
            if hop >= hop_cap {
                continue;
            }
            let cur_sym = self.symbol(cur);
            let via_name = cur_sym.map_or_else(String::new, |s| s.name.to_owned());

            // 0-1 BFS bridge: push enclosing file root to the front at the same hop so
            // shortest-hop monotonicity (`direct` vs `transitive`) is preserved.
            if let Some(sym) = cur_sym {
                let is_seed = hop == 0 && seed_symbol_ids.contains(&cur);
                if sym.kind != SymbolKind::File && !is_seed {
                    if let Some(root) = self.file_root_sym(sym.file_id) {
                        if visited.len() < MAX_AFFECTED_VISITED && visited.insert(root) {
                            queue.push_front((root, hop));
                        }
                    }
                }
            }

            let next_hop = hop + 1;
            let (start, end) = self.edge_range(cur, true);
            for edge_idx in start..end {
                let Some(edge) = self.read_edge(edge_idx, true) else {
                    continue;
                };
                let Some(target_sym) = self.symbol(edge.target) else {
                    continue;
                };
                let Some(target_path) = self.file_path(target_sym.file_id) else {
                    continue;
                };
                let is_test = (edge.flags & EDGE_FLAG_IS_TEST) != 0
                    || edge.kind == EdgeKind::TestedBy
                    || (target_sym.flags & SYM_FLAG_IS_TEST) != 0
                    || Lang::is_test_path(target_path);

                if is_test {
                    let cand = AffectedTest {
                        file_path: target_path.to_owned(),
                        hop: next_hop,
                        direct: next_hop <= 1,
                        edge_kind: edge.kind.as_str().to_owned(),
                        test_symbol: target_sym.name.to_owned(),
                        via_symbol: via_name.clone(),
                        line_start: target_sym.line_start,
                    };
                    by_test_file
                        .entry(target_path.to_owned())
                        .and_modify(|existing| {
                            let prefer_new = cand.hop < existing.hop
                                || (cand.hop == existing.hop
                                    && existing.test_symbol == existing.file_path
                                    && cand.test_symbol != cand.file_path);
                            if prefer_new {
                                *existing = cand.clone();
                            }
                        })
                        .or_insert(cand);
                }

                if visited.len() >= MAX_AFFECTED_VISITED {
                    truncated = true;
                    continue;
                }
                if visited.insert(edge.target) {
                    queue.push_back((edge.target, next_hop));
                }
            }
        }

        changed_files.sort_unstable();
        let mut direct: Vec<AffectedTest> = Vec::new();
        let mut transitive: Vec<AffectedTest> = Vec::new();
        for test in by_test_file.into_values() {
            if test.direct {
                direct.push(test);
            } else {
                transitive.push(test);
            }
        }
        direct.sort_by(|a, b| {
            a.hop
                .cmp(&b.hop)
                .then_with(|| a.file_path.cmp(&b.file_path))
        });
        transitive.sort_by(|a, b| {
            a.hop
                .cmp(&b.hop)
                .then_with(|| a.file_path.cmp(&b.file_path))
        });

        AffectedTestsResult {
            changed_files,
            direct,
            transitive,
            max_hops: hop_cap,
            truncated,
            input_truncated: false,
            truncation_reason: truncated.then(|| {
                format!("graph traversal cap ({MAX_AFFECTED_VISITED} visited symbols) reached")
            }),
        }
    }

    /// Exports a bounded subgraph for visual exploration (`fcg ui`).
    /// When `seed_ids` is non-empty, runs a bidirectional BFS up to `max_hops`.
    /// Otherwise selects the top `max_nodes` highest-degree symbols in the repository.
    pub fn export_subgraph(
        &self,
        seed_ids: &[SymbolId],
        max_hops: u8,
        max_nodes: usize,
    ) -> GraphExport {
        let cap = max_nodes.clamp(10, 1_000);
        let seed_set: HashSet<SymbolId> = seed_ids.iter().copied().collect();
        let mut selected: Vec<SymbolId> = Vec::new();
        let mut selected_set: HashSet<SymbolId> = HashSet::new();

        if !seed_ids.is_empty() {
            let mut queue: VecDeque<(SymbolId, u8)> = VecDeque::new();
            for &sid in seed_ids {
                if selected.len() >= cap {
                    break;
                }
                if selected_set.insert(sid) {
                    selected.push(sid);
                    queue.push_back((sid, 0));
                }
            }
            while let Some((cur, hop)) = queue.pop_front() {
                if hop >= max_hops || selected.len() >= cap {
                    continue;
                }
                for use_rev in [true, false] {
                    let (start, end) = self.edge_range(cur, use_rev);
                    for edge_idx in start..end {
                        if selected.len() >= cap {
                            break;
                        }
                        if let Some(edge) = self.read_edge(edge_idx, use_rev) {
                            if selected_set.insert(edge.target) {
                                selected.push(edge.target);
                                queue.push_back((edge.target, hop + 1));
                            }
                        }
                    }
                }
            }
        } else {
            let mut ranked: Vec<(usize, SymbolId)> = Vec::new();
            for sym in self.symbols_iter() {
                if sym.kind == SymbolKind::File {
                    continue;
                }
                let (fs, fe) = self.edge_range(sym.id, false);
                let (rs, re) = self.edge_range(sym.id, true);
                let deg = fe.saturating_sub(fs) + re.saturating_sub(rs);
                if deg > 0 {
                    ranked.push((deg, sym.id));
                }
            }
            ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for (_, id) in ranked.into_iter().take(cap) {
                if selected_set.insert(id) {
                    selected.push(id);
                }
            }
            // Fallback for tiny repos with zero edges: include top symbols anyway.
            if selected.is_empty() {
                for sym in self.symbols_iter().take(cap) {
                    if selected_set.insert(sym.id) {
                        selected.push(sym.id);
                    }
                }
            }
        }

        let mut nodes = Vec::with_capacity(selected.len());
        let mut edges = Vec::new();

        for &id in &selected {
            let Some(sym) = self.symbol(id) else {
                continue;
            };
            let (fs, fe) = self.edge_range(id, false);
            let (rs, re) = self.edge_range(id, true);
            let degree = fe.saturating_sub(fs) + re.saturating_sub(rs);
            nodes.push(GraphExportNode {
                id: sym.id,
                name: sym.name.to_owned(),
                parent: sym.parent.map(str::to_owned),
                kind: sym.kind.as_str().to_owned(),
                file: self.file_path(sym.file_id).unwrap_or_default().to_owned(),
                line: sym.line_start,
                signature: sym.signature.to_owned(),
                degree,
                is_seed: seed_set.contains(&sym.id),
            });

            for edge_idx in fs..fe {
                if let Some(edge) = self.read_edge(edge_idx, false) {
                    if selected_set.contains(&edge.target) && edge.target != id {
                        edges.push(GraphExportEdge {
                            source: id,
                            target: edge.target,
                            kind: edge.kind.as_str().to_owned(),
                            confidence: edge.confidence,
                        });
                    }
                }
            }
        }

        GraphExport {
            total_files: self.file_count(),
            total_symbols: self.symbol_count(),
            total_edges: self.edge_count(),
            nodes,
            edges,
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), FcgError> {
        crate::cas::write_atomic_bytes(path, &self.backing)
    }

    pub fn load(path: &Path) -> Result<Self, FcgError> {
        let backing = map_readonly(path)?;
        let layout = parse_and_validate_header(&backing)?;
        Ok(Self { backing, layout })
    }
}

fn edge_trace_weight(edge: PackedEdge) -> u32 {
    let base_w: u32 = match edge.confidence {
        CONF_EXACT => 10,
        CONF_RESOLVED => 14,
        _ => 24,
    };
    let kind_w: u32 = match edge.kind {
        EdgeKind::Calls | EdgeKind::TestedBy => 0,
        EdgeKind::Implements | EdgeKind::Inherits => 2,
        EdgeKind::Imports | EdgeKind::References => 4,
        EdgeKind::ImportsType | EdgeKind::Contains => 8,
    };
    base_w.saturating_add(kind_w)
}

// Internal CSR binary encoder taking pre-built graph slices directly without extra wrapper allocation.
#[allow(clippy::too_many_arguments)]
fn encode_fcgcsr03(
    files: &[String],
    file_langs: &[Lang],
    file_root_sym: &[SymbolId],
    symbols: &[BuildSymbol],
    fwd_offsets: &[u32],
    fwd_edges: &[PackedEdge],
    rev_offsets: &[u32],
    rev_edges: &[PackedEdge],
) -> CodeGraph {
    let mut string_pool: Vec<u8> = Vec::new();
    let mut intern = |s: &str| -> (u32, u32) {
        let off = u32::try_from(string_pool.len()).unwrap_or(u32::MAX);
        let len = u32::try_from(s.len()).unwrap_or(0);
        string_pool.extend_from_slice(s.as_bytes());
        (off, len)
    };

    let mut file_recs: Vec<(u32, u32, u32, u8)> = Vec::with_capacity(files.len());
    for (idx, path) in files.iter().enumerate() {
        let (poff, plen) = intern(path);
        let root_sym = file_root_sym.get(idx).map_or(0, |root| root.0);
        let lang = file_langs.get(idx).copied().unwrap_or(Lang::Text) as u8;
        file_recs.push((poff, plen, root_sym, lang));
    }

    struct EncSym {
        id: u32,
        file_id: u32,
        line_start: u32,
        line_end: u32,
        name_off: u32,
        name_len: u32,
        parent_off: u32,
        parent_len: u32,
        sig_off: u32,
        sig_len: u32,
        kind: u8,
        flags: u8,
    }

    let mut sym_recs: Vec<EncSym> = Vec::with_capacity(symbols.len());
    let mut name_index: Vec<(u64, SymbolId)> = Vec::with_capacity(symbols.len());

    for sym in symbols {
        let (name_off, name_len) = intern(&sym.name);
        let (parent_off, parent_len) = match sym.parent.as_deref() {
            Some(p) if !p.is_empty() => intern(p),
            _ => (0, 0),
        };
        let (sig_off, sig_len) = if sym.signature == sym.name {
            (name_off, name_len)
        } else {
            intern(&sym.signature)
        };
        sym_recs.push(EncSym {
            id: sym.id.0,
            file_id: sym.file_id.0,
            line_start: sym.line_start,
            line_end: sym.line_end,
            name_off,
            name_len,
            parent_off,
            parent_len,
            sig_off,
            sig_len,
            kind: sym.kind as u8,
            flags: sym.flags,
        });
        name_index.push((fnv1a_64_lower(&sym.name), sym.id));
    }
    name_index.sort_unstable();

    let num_files = u32::try_from(file_recs.len()).unwrap_or(u32::MAX);
    let num_symbols = u32::try_from(sym_recs.len()).unwrap_or(u32::MAX);
    let num_fwd_edges = u32::try_from(fwd_edges.len()).unwrap_or(u32::MAX);
    let num_rev_edges = u32::try_from(rev_edges.len()).unwrap_or(u32::MAX);

    let align8 = |n: usize| (n + 7) & !7;
    let string_pool_off = HEADER_LEN;
    let string_pool_len = string_pool.len();
    let files_off = align8(string_pool_off + string_pool_len);
    let symbols_off = align8(files_off + file_recs.len() * FILE_REC_LEN);
    let name_index_off = align8(symbols_off + sym_recs.len() * SYM_REC_LEN);
    let fwd_offsets_off = align8(name_index_off + name_index.len() * NAME_IDX_LEN);
    let fwd_edges_off = align8(fwd_offsets_off + (sym_recs.len() + 1) * 4);
    let rev_offsets_off = align8(fwd_edges_off + fwd_edges.len() * EDGE_REC_LEN);
    let rev_edges_off = align8(rev_offsets_off + (sym_recs.len() + 1) * 4);
    let total_len = rev_edges_off + rev_edges.len() * EDGE_REC_LEN;

    let mut buf = Vec::with_capacity(total_len);
    buf.extend_from_slice(GRAPH_MAGIC);
    buf.extend_from_slice(&num_files.to_le_bytes());
    buf.extend_from_slice(&num_symbols.to_le_bytes());
    buf.extend_from_slice(&num_fwd_edges.to_le_bytes());
    buf.extend_from_slice(&num_rev_edges.to_le_bytes());
    buf.extend_from_slice(&(string_pool_off as u64).to_le_bytes());
    buf.extend_from_slice(&(string_pool_len as u64).to_le_bytes());
    buf.extend_from_slice(&(files_off as u64).to_le_bytes());
    buf.extend_from_slice(&(symbols_off as u64).to_le_bytes());
    buf.extend_from_slice(&(name_index_off as u64).to_le_bytes());
    buf.extend_from_slice(&(fwd_offsets_off as u64).to_le_bytes());
    buf.extend_from_slice(&(fwd_edges_off as u64).to_le_bytes());
    buf.extend_from_slice(&(rev_offsets_off as u64).to_le_bytes());
    buf.extend_from_slice(&(rev_edges_off as u64).to_le_bytes());
    debug_assert_eq!(buf.len(), HEADER_LEN);

    buf.extend_from_slice(&string_pool);
    buf.resize(files_off, 0);
    for (poff, plen, root_sym, lang) in file_recs {
        buf.extend_from_slice(&poff.to_le_bytes());
        buf.extend_from_slice(&plen.to_le_bytes());
        buf.extend_from_slice(&root_sym.to_le_bytes());
        buf.push(lang);
        buf.extend_from_slice(&[0u8; 3]);
    }
    buf.resize(symbols_off, 0);
    for s in sym_recs {
        buf.extend_from_slice(&s.id.to_le_bytes());
        buf.extend_from_slice(&s.file_id.to_le_bytes());
        buf.extend_from_slice(&s.line_start.to_le_bytes());
        buf.extend_from_slice(&s.line_end.to_le_bytes());
        buf.extend_from_slice(&s.name_off.to_le_bytes());
        buf.extend_from_slice(&s.name_len.to_le_bytes());
        buf.extend_from_slice(&s.parent_off.to_le_bytes());
        buf.extend_from_slice(&s.parent_len.to_le_bytes());
        buf.extend_from_slice(&s.sig_off.to_le_bytes());
        buf.extend_from_slice(&s.sig_len.to_le_bytes());
        buf.push(s.kind);
        buf.push(s.flags);
        buf.extend_from_slice(&[0u8; 2]);
    }
    buf.resize(name_index_off, 0);
    for (h, sym_id) in name_index {
        buf.extend_from_slice(&h.to_le_bytes());
        buf.extend_from_slice(&sym_id.0.to_le_bytes());
    }
    buf.resize(fwd_offsets_off, 0);
    let encode_edges = |buf: &mut Vec<u8>, edges: &[PackedEdge]| {
        for e in edges {
            buf.extend_from_slice(&e.target.0.to_le_bytes());
            buf.extend_from_slice(&e.line.to_le_bytes());
            buf.push(e.kind as u8);
            buf.push(e.confidence);
            buf.extend_from_slice(&e.flags.to_le_bytes());
        }
    };
    for &o in fwd_offsets {
        buf.extend_from_slice(&o.to_le_bytes());
    }
    buf.resize(fwd_edges_off, 0);
    encode_edges(&mut buf, fwd_edges);
    buf.resize(rev_offsets_off, 0);
    for &o in rev_offsets {
        buf.extend_from_slice(&o.to_le_bytes());
    }
    buf.resize(rev_edges_off, 0);
    encode_edges(&mut buf, rev_edges);

    let layout = SectionLayout {
        num_files,
        num_symbols,
        num_fwd_edges,
        num_rev_edges,
        string_pool_off,
        string_pool_len,
        files_off,
        symbols_off,
        name_index_off,
        fwd_offsets_off,
        fwd_edges_off,
        rev_offsets_off,
        rev_edges_off,
    };

    CodeGraph {
        backing: IndexBacking::Owned(buf),
        layout,
    }
}

fn parse_and_validate_header(bytes: &[u8]) -> Result<SectionLayout, FcgError> {
    if bytes.len() < HEADER_LEN || &bytes[..8] != GRAPH_MAGIC {
        return Err(FcgError::CorruptIndex("invalid graph.csr magic".into()));
    }
    let u32_at = |off: usize| -> Result<u32, FcgError> {
        read_u32_le(bytes, off)
            .ok_or_else(|| FcgError::CorruptIndex("truncated graph header".into()))
    };
    let usize_at = |off: usize| -> Result<usize, FcgError> {
        let v = read_u64_le(bytes, off)
            .ok_or_else(|| FcgError::CorruptIndex("truncated graph header".into()))?;
        usize::try_from(v).map_err(|_| FcgError::CorruptIndex("graph offset overflow".into()))
    };

    let num_files = u32_at(8)?;
    let num_symbols = u32_at(12)?;
    let num_fwd_edges = u32_at(16)?;
    let num_rev_edges = u32_at(20)?;

    let string_pool_off = usize_at(24)?;
    let string_pool_len = usize_at(32)?;
    let files_off = usize_at(40)?;
    let symbols_off = usize_at(48)?;
    let name_index_off = usize_at(56)?;
    let fwd_offsets_off = usize_at(64)?;
    let fwd_edges_off = usize_at(72)?;
    let rev_offsets_off = usize_at(80)?;
    let rev_edges_off = usize_at(88)?;

    let check_section = |off: usize, count: usize, stride: usize| -> Result<(), FcgError> {
        let size = count
            .checked_mul(stride)
            .ok_or_else(|| FcgError::CorruptIndex("graph section size overflow".into()))?;
        let end = off
            .checked_add(size)
            .ok_or_else(|| FcgError::CorruptIndex("graph section end overflow".into()))?;
        if off < HEADER_LEN || end > bytes.len() {
            return Err(FcgError::CorruptIndex(
                "graph section exceeds file length".into(),
            ));
        }
        Ok(())
    };

    check_section(string_pool_off, string_pool_len, 1)?;
    check_section(files_off, num_files as usize, FILE_REC_LEN)?;
    check_section(symbols_off, num_symbols as usize, SYM_REC_LEN)?;
    check_section(name_index_off, num_symbols as usize, NAME_IDX_LEN)?;
    let off_count = (num_symbols as usize)
        .checked_add(1)
        .ok_or_else(|| FcgError::CorruptIndex("symbol count overflow".into()))?;
    check_section(fwd_offsets_off, off_count, 4)?;
    check_section(fwd_edges_off, num_fwd_edges as usize, EDGE_REC_LEN)?;
    check_section(rev_offsets_off, off_count, 4)?;
    check_section(rev_edges_off, num_rev_edges as usize, EDGE_REC_LEN)?;

    Ok(SectionLayout {
        num_files,
        num_symbols,
        num_fwd_edges,
        num_rev_edges,
        string_pool_off,
        string_pool_len,
        files_off,
        symbols_off,
        name_index_off,
        fwd_offsets_off,
        fwd_edges_off,
        rev_offsets_off,
        rev_edges_off,
    })
}

fn langs_compatible_for_heuristic(a: Lang, b: Lang) -> bool {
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

fn same_parent_dir(a: &str, b: &str) -> bool {
    let dir_a = a.rsplit_once('/').map_or("", |(d, _)| d);
    let dir_b = b.rsplit_once('/').map_or("", |(d, _)| d);
    dir_a == dir_b
}

fn file_stem(rel_path: &str) -> Option<&str> {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    name.split('.').next().filter(|s| !s.is_empty())
}

fn is_builtin_receiver(recv: &str) -> bool {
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

fn resolve_import_for_lang(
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
        Lang::Python
        | Lang::Go
        | Lang::Java
        | Lang::C
        | Lang::Cpp
        | Lang::CSharp
        | Lang::Ruby
        | Lang::Php
        | Lang::Bash
        | Lang::Kotlin
        | Lang::Swift
        | Lang::Zig
        | Lang::Html
        | Lang::Css
        | Lang::GenericCode
        | Lang::Yaml
        | Lang::Text => resolver.resolve_polyglot_import(lang, from_file, specifier),
        _ => None,
    }
}

fn resolve_exported_symbol(
    file_id: FileId,
    name: &str,
    file_exports: &HashMap<(FileId, String), SymbolId>,
    reexports: &ReexportMap,
    depth: u8,
) -> Option<SymbolId> {
    if depth > 8 {
        return None;
    }
    if let Some(&sym_id) = file_exports.get(&(file_id, name.to_owned())) {
        return Some(sym_id);
    }
    let list = reexports.get(&file_id)?;
    for (target_fid, named_list, is_wildcard) in list {
        for (exported, orig) in named_list {
            if exported == name {
                if let Some(found) =
                    resolve_exported_symbol(*target_fid, orig, file_exports, reexports, depth + 1)
                {
                    return Some(found);
                }
            }
        }
        if *is_wildcard {
            if let Some(found) =
                resolve_exported_symbol(*target_fid, name, file_exports, reexports, depth + 1)
            {
                return Some(found);
            }
        }
    }
    None
}

fn build_csr(
    num_nodes: usize,
    raw_edges: &[(SymbolId, PackedEdge)],
    reverse: bool,
) -> (Vec<u32>, Vec<PackedEdge>) {
    let mut buckets: Vec<Vec<PackedEdge>> = vec![Vec::new(); num_nodes];
    for &(src, edge) in raw_edges {
        if reverse {
            if let Some(b) = buckets.get_mut(edge.target.index()) {
                b.push(PackedEdge {
                    target: src,
                    line: edge.line,
                    kind: edge.kind,
                    confidence: edge.confidence,
                    flags: edge.flags,
                });
            }
        } else if let Some(b) = buckets.get_mut(src.index()) {
            b.push(edge);
        }
    }

    let mut offsets = Vec::with_capacity(num_nodes + 1);
    let mut flat = Vec::with_capacity(raw_edges.len());
    offsets.push(0u32);
    for mut bucket in buckets {
        bucket.sort_unstable_by_key(|e| (e.target, e.kind as u8, e.line));
        bucket.dedup_by_key(|e| (e.target, e.kind as u8));
        flat.extend(bucket);
        offsets.push(u32::try_from(flat.len()).unwrap_or(u32::MAX));
    }
    (offsets, flat)
}

fn camel_to_snake(s: &str) -> String {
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
