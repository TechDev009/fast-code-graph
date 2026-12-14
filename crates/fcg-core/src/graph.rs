use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ir::{Lang, ParsedFile, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};
use crate::resolve::WorkspaceResolver;
use crate::FcgError;

const GRAPH_MAGIC: &[u8; 8] = b"FCGCSR02";
const MAX_HEURISTIC_TARGETS: usize = 8;

type ReexportTarget = (u32, Vec<(String, String)>, bool);
type ReexportMap = HashMap<u32, Vec<ReexportTarget>>;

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
    pub target: u32,
    pub line: u32,
    pub kind: EdgeKind,
    pub confidence: u8,
    pub flags: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolNode {
    pub id: u32,
    pub file_id: u32,
    pub name: String,
    pub parent: Option<String>,
    pub kind: SymbolKind,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
    pub flags: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeGraph {
    pub files: Vec<String>,
    pub file_langs: Vec<Lang>,
    /// Index of the synthetic `SymbolKind::File` node for each `FileId`.
    pub file_root_sym: Vec<u32>,
    pub symbols: Vec<SymbolNode>,
    /// Forward CSR: `fwd_offsets[sym_id]..fwd_offsets[sym_id + 1]` indexes into `fwd_edges`.
    pub fwd_offsets: Vec<u32>,
    pub fwd_edges: Vec<PackedEdge>,
    /// Reverse CSR: `rev_offsets[sym_id]..rev_offsets[sym_id + 1]` indexes into `rev_edges`.
    pub rev_offsets: Vec<u32>,
    pub rev_edges: Vec<PackedEdge>,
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

impl CodeGraph {
    pub fn build(repo_root: &Path, parsed_files: &[(String, ParsedFile)]) -> Self {
        let files: Vec<String> = parsed_files.iter().map(|(p, _)| p.clone()).collect();
        let file_langs: Vec<Lang> = parsed_files.iter().map(|(_, pf)| pf.lang).collect();
        let resolver = WorkspaceResolver::build(repo_root, &files);

        let mut symbols: Vec<SymbolNode> = Vec::new();
        let mut file_root_sym: Vec<u32> = Vec::with_capacity(files.len());
        // Map (file_id, local_sym_idx) -> global SymbolId.
        let mut local_to_global: Vec<Vec<u32>> = Vec::with_capacity(files.len());
        // Map (file_id, sym_name) -> global SymbolId (preferring exported symbols).
        let mut file_exports: HashMap<(u32, String), u32> = HashMap::new();
        let mut global_by_name: HashMap<String, Vec<u32>> = HashMap::new();

        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = u32::try_from(fidx).unwrap_or(u32::MAX);
            let file_is_test = Lang::is_test_path(rel_path);
            let root_id = u32::try_from(symbols.len()).unwrap_or(u32::MAX);
            file_root_sym.push(root_id);
            symbols.push(SymbolNode {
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
                let sym_id = u32::try_from(symbols.len()).unwrap_or(u32::MAX);
                let flags = raw.flags | if file_is_test { SYM_FLAG_IS_TEST } else { 0 };
                symbols.push(SymbolNode {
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
            }
            local_to_global.push(local_map);
        }

        // Resolve barrel re-exports (depth <= 8) so callers land directly on defining symbols.
        let mut reexport_edges: ReexportMap = HashMap::new();
        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = u32::try_from(fidx).unwrap_or(u32::MAX);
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

        let mut raw_edges: Vec<(u32, PackedEdge)> = Vec::new();

        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = u32::try_from(fidx).unwrap_or(u32::MAX);
            let file_sym = file_root_sym[fidx];
            let file_is_test = Lang::is_test_path(rel_path);
            let mut imported_bindings: HashMap<String, u32> = HashMap::new();
            let mut namespace_bindings: HashMap<String, u32> = HashMap::new();

            // 1. Imports
            for imp in &pf.imports {
                let Some(target_fid) =
                    resolve_import_for_lang(&resolver, pf.lang, rel_path, &imp.specifier)
                else {
                    continue;
                };
                let target_file_sym = file_root_sym[target_fid as usize];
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
                let is_test = (symbols[caller_sym as usize].flags & SYM_FLAG_IS_TEST) != 0;
                let edge_flags = if is_test { EDGE_FLAG_IS_TEST } else { 0 };
                let edge_kind = if is_test {
                    EdgeKind::TestedBy
                } else {
                    EdgeKind::Calls
                };

                // Tier 0: explicit import binding or same-file definition.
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

                // Tier 1: namespace import (`ns.foo()`).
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
                }

                // Tier 2: heuristic fallback, capped at <= MAX_HEURISTIC_TARGETS to stop fan-out noise.
                if let Some(cands) = global_by_name.get(&call.callee) {
                    if cands.len() <= MAX_HEURISTIC_TARGETS {
                        for &target_sym in cands {
                            if target_sym != caller_sym {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: target_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence: CONF_HEURISTIC,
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
                    if cands.len() <= 4 {
                        for &target_sym in cands {
                            if target_sym != src_sym {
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
        }

        let num_syms = symbols.len();
        let (fwd_offsets, fwd_edges) = build_csr(num_syms, &raw_edges, false);
        let (rev_offsets, rev_edges) = build_csr(num_syms, &raw_edges, true);

        Self {
            files,
            file_langs,
            file_root_sym,
            symbols,
            fwd_offsets,
            fwd_edges,
            rev_offsets,
            rev_edges,
        }
    }

    pub fn edge_count(&self) -> usize {
        self.fwd_edges.len()
    }

    /// Hub-dampened BFS blast-radius query from a symbol name, repo-relative file path, or seed IDs.
    pub fn impact(
        &self,
        seed_ids: &[u32],
        direction: ImpactDirection,
        max_hops: u8,
        include_tests: bool,
    ) -> (Vec<ImpactHit>, usize) {
        let mut visited: HashSet<u32> = seed_ids.iter().copied().collect();
        let mut queue: VecDeque<(u32, u8, f32)> =
            seed_ids.iter().map(|&id| (id, 0u8, 1.0f32)).collect();
        let mut hits: Vec<ImpactHit> = Vec::new();
        let mut hidden_tests = 0usize;

        while let Some((cur, hop, cur_score)) = queue.pop_front() {
            if hop >= max_hops {
                continue;
            }
            let next_hop = hop + 1;
            let iter_edges = |use_rev: bool| -> &[PackedEdge] {
                let (offsets, edges) = if use_rev {
                    (&self.rev_offsets, &self.rev_edges)
                } else {
                    (&self.fwd_offsets, &self.fwd_edges)
                };
                let idx = cur as usize;
                if idx + 1 >= offsets.len() {
                    return &[];
                }
                let start = offsets[idx] as usize;
                let end = offsets[idx + 1] as usize;
                &edges[start..end]
            };

            let slices: [&[PackedEdge]; 2] = match direction {
                ImpactDirection::Callers => [iter_edges(true), &[]],
                ImpactDirection::Callees => [iter_edges(false), &[]],
                ImpactDirection::Both => [iter_edges(true), iter_edges(false)],
            };

            for slice in slices {
                let degree_penalty = 1.0 / (1.0 + (slice.len() as f32).ln_1p() * 0.15);
                for edge in slice {
                    let is_test = (edge.flags & EDGE_FLAG_IS_TEST) != 0
                        || edge.kind == EdgeKind::TestedBy
                        || self
                            .symbols
                            .get(edge.target as usize)
                            .is_some_and(|s| (s.flags & SYM_FLAG_IS_TEST) != 0);
                    if is_test && !include_tests {
                        hidden_tests += 1;
                        continue;
                    }
                    if !visited.insert(edge.target) {
                        continue;
                    }
                    let conf_w = match edge.confidence {
                        CONF_EXACT => 1.0,
                        CONF_RESOLVED => 0.75,
                        _ => 0.35,
                    };
                    let hop_decay = 0.78f32.powi(i32::from(next_hop - 1));
                    let score = (cur_score * conf_w * hop_decay * degree_penalty).clamp(0.01, 1.0);
                    if let Some(sym) = self.symbols.get(edge.target as usize) {
                        let file_path = self
                            .files
                            .get(sym.file_id as usize)
                            .cloned()
                            .unwrap_or_default();
                        hits.push(ImpactHit {
                            hop: next_hop,
                            score,
                            edge_kind: edge.kind.as_str().to_owned(),
                            file_path,
                            line_start: sym.line_start,
                            line_end: sym.line_end,
                            symbol: sym.name.clone(),
                            signature: sym.signature.clone(),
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

    pub fn save_atomic(&self, path: &Path) -> Result<(), FcgError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = postcard::to_allocvec(self)
            .map_err(|e| FcgError::CorruptIndex(format!("graph serialize failed: {e}")))?;
        let tmp_path = crate::cas::unique_tmp_path(path);
        {
            let file = File::create(&tmp_path)?;
            let mut w = BufWriter::new(file);
            w.write_all(GRAPH_MAGIC)?;
            w.write_all(&encoded)?;
            w.flush()?;
        }
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, FcgError> {
        let bytes = crate::cas::read_bounded(path)?;
        if bytes.len() < GRAPH_MAGIC.len() || &bytes[..8] != GRAPH_MAGIC {
            return Err(FcgError::CorruptIndex("invalid graph.csr magic".into()));
        }
        postcard::from_bytes(&bytes[8..])
            .map_err(|e| FcgError::CorruptIndex(format!("graph deserialize failed: {e}")))
    }
}

fn resolve_import_for_lang(
    resolver: &WorkspaceResolver,
    lang: Lang,
    from_file: &str,
    specifier: &str,
) -> Option<u32> {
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
        | Lang::GenericCode => resolver.resolve_polyglot_import(lang, from_file, specifier),
        _ => None,
    }
}

fn resolve_exported_symbol(
    file_id: u32,
    name: &str,
    file_exports: &HashMap<(u32, String), u32>,
    reexports: &ReexportMap,
    depth: u8,
) -> Option<u32> {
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
    raw_edges: &[(u32, PackedEdge)],
    reverse: bool,
) -> (Vec<u32>, Vec<PackedEdge>) {
    let mut buckets: Vec<Vec<PackedEdge>> = vec![Vec::new(); num_nodes];
    for &(src, edge) in raw_edges {
        if reverse {
            if let Some(b) = buckets.get_mut(edge.target as usize) {
                b.push(PackedEdge {
                    target: src,
                    line: edge.line,
                    kind: edge.kind,
                    confidence: edge.confidence,
                    flags: edge.flags,
                });
            }
        } else if let Some(b) = buckets.get_mut(src as usize) {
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
