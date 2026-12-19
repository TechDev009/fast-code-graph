mod codec;
mod export;
mod impact;
mod resolve;
mod trace;
mod types;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::cas::{
    fnv1a_64_lower, map_readonly, read_u16_le, read_u32_le, read_u64_le, IndexBacking,
};
use crate::ids::{FileId, SymbolId};
use crate::ir::{
    Lang, ParsedFile, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST, SYM_FLAG_TAURI_CMD,
};
use crate::resolve::WorkspaceResolver;
use crate::FcgError;

use self::codec::{build_csr, encode_fcgcsr03, parse_and_validate_header};
use self::resolve::{
    camel_to_snake, file_stem, is_builtin_receiver, langs_compatible_for_heuristic,
    resolve_exported_symbol, resolve_import_for_lang, same_parent_dir,
};

pub(crate) use self::resolve::importers_of_missing;
pub use self::types::{
    AffectedTest, AffectedTestsResult, EdgeKind, GraphExport, GraphExportEdge, GraphExportNode,
    ImpactDirection, ImpactHit, PackedEdge, SymbolView, TracePath, TraceResult, TraceStep,
    CONF_EXACT, CONF_HEURISTIC, CONF_RESOLVED, EDGE_FLAG_IS_TEST,
};
use self::types::{
    BuildSymbol, ReexportMap, SectionLayout, EDGE_REC_LEN, FILE_REC_LEN, MAX_HEURISTIC_CANDIDATES,
    MAX_HEURISTIC_TARGETS, NAME_IDX_LEN, SYM_REC_LEN,
};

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

    pub(crate) fn pool_str(&self, rel_off: u32, len: u32) -> Option<&str> {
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

    pub(crate) fn edge_range(&self, sym_id: SymbolId, use_rev: bool) -> (usize, usize) {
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

    pub(crate) fn read_edge(&self, edge_idx: usize, use_rev: bool) -> Option<PackedEdge> {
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

    pub fn save_atomic(&self, path: &Path) -> Result<(), FcgError> {
        crate::cas::write_atomic_bytes(path, &self.backing)
    }

    pub fn load(path: &Path) -> Result<Self, FcgError> {
        let backing = map_readonly(path)?;
        let layout = parse_and_validate_header(&backing)?;
        Ok(Self { backing, layout })
    }
}
