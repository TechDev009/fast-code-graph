pub mod budget;
pub mod cas;
pub mod config;
pub mod extract;
pub mod git_worktree;
pub mod graph;
pub mod ir;
pub mod resolve;
pub mod trigram;
pub mod walker;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path};
use std::process::Command;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::budget::{estimate_tokens, BudgetedWriter};
use crate::cas::{
    CasStore, ManifestData, ManifestEntry, NewCasBlob, WorktreeManifest, FLAG_AST_ELIGIBLE,
    FLAG_BINARY,
};
use crate::config::{CompiledRules, FcgConfig};
use crate::extract::extract_file;
use crate::git_worktree::{read_git_head, resolve_storage_paths, StoragePaths};
use crate::graph::{CodeGraph, ImpactDirection, ImpactHit};
use crate::ir::{ParsedFile, SymbolKind};
use crate::trigram::{extract_trigrams, TrigramIndex};
use crate::walker::{is_likely_binary, walk_repository, WalkedFile};

const MAX_SLICE_SPANS: usize = 16;
const MAX_SLICE_LINES_PER_SPAN: u32 = 400;
const FRESHNESS_TTL: Duration = Duration::from_secs(2);

#[derive(Debug, Error)]
pub enum FcgError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Config parse error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("Glob pattern error: {0}")]
    Glob(#[from] globset::Error),
    #[error("Corrupt index: {0}")]
    CorruptIndex(String),
    #[error("Invalid input: {0}")]
    InvalidInput(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStats {
    pub worktree_id: String,
    pub cas_db_path: String,
    pub files_indexed: usize,
    pub files_unchanged_stat: usize,
    pub files_hashed: usize,
    pub cas_hits: usize,
    pub cas_misses: usize,
    pub symbols_indexed: usize,
    pub edges_indexed: usize,
    pub trigrams_indexed: usize,
    pub skipped_binary: usize,
    pub skipped_size: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexStatus {
    pub repo_root: String,
    pub worktree_id: String,
    pub is_git_repo: bool,
    pub cas_db_path: String,
    pub manifest_db_path: String,
    pub indexed_files: u64,
    pub cas_blobs: u64,
    pub cas_db_bytes: u64,
    pub manifest_db_bytes: u64,
    pub graph_csr_bytes: u64,
    pub trigram_idx_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindKind {
    All,
    Symbol,
    File,
    Text,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindHit {
    pub score: f32,
    pub kind: String,
    pub path: String,
    pub line: u32,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutlineEntry {
    pub path: String,
    pub kind: String,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SliceEntry {
    pub span: String,
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub content: String,
}

struct LoadedSnapshot {
    graph_stamp: (u64, u64),
    trigram_stamp: (u64, u64),
    graph: Arc<CodeGraph>,
    trigrams: Arc<TrigramIndex>,
}

pub struct Engine {
    config: FcgConfig,
    rules: CompiledRules,
    paths: StoragePaths,
    cas: CasStore,
    manifest: WorktreeManifest,
    cache: RwLock<Option<LoadedSnapshot>>,
    last_verified: RwLock<Option<(Instant, Option<String>)>>,
}

enum ProcessOutcome {
    Binary {
        rel_path: String,
        entry: ManifestEntry,
    },
    SkipError,
    Processed {
        rel_path: String,
        entry: ManifestEntry,
        new_blob: Option<NewCasBlob>,
    },
}

impl Engine {
    pub fn open(repo_root: impl AsRef<Path>) -> Result<Self, FcgError> {
        let root = repo_root.as_ref();
        let config = FcgConfig::load(root)?;
        let rules = config.compile_rules()?;
        let paths = resolve_storage_paths(root, &config.worktree)?;
        let cas = CasStore::open(&paths.cas_dir)?;
        let manifest = WorktreeManifest::open(&paths.manifest_path)?;
        Ok(Self {
            config,
            rules,
            paths,
            cas,
            manifest,
            cache: RwLock::new(None),
            last_verified: RwLock::new(None),
        })
    }

    pub fn config(&self) -> &FcgConfig {
        &self.config
    }

    pub fn paths(&self) -> &StoragePaths {
        &self.paths
    }

    /// Ensures the worktree index (`graph.csr` + `trigram.idx`) exists and reflects
    /// any modified/new/deleted files or git branch (`HEAD`) switches on disk.
    pub fn ensure_fresh(&self) -> Result<Option<SyncStats>, FcgError> {
        if !self.paths.graph_csr_path.is_file() || !self.paths.trigram_idx_path.is_file() {
            return Ok(Some(self.sync()?));
        }
        let cur_head = read_git_head(&self.paths);
        if let Ok(guard) = self.last_verified.read() {
            if let Some((checked_at, ref prev_head)) = *guard {
                if checked_at.elapsed() < FRESHNESS_TTL && *prev_head == cur_head {
                    return Ok(None);
                }
            }
        }

        let prev = self.manifest.load()?;
        if prev.git_head != cur_head {
            return Ok(Some(self.sync()?));
        }

        let walk = walk_repository(&self.paths.repo_root, &self.config, &self.rules)?;
        let prev_map: HashMap<&str, ManifestEntry> =
            prev.entries.iter().map(|(k, v)| (k.as_str(), *v)).collect();

        if walk.files.len() != prev_map.len() {
            return Ok(Some(self.sync()?));
        }
        for f in &walk.files {
            let ast_flag = if f.ast_eligible { FLAG_AST_ELIGIBLE } else { 0 };
            let Some(entry) = prev_map.get(f.rel_path.as_str()) else {
                return Ok(Some(self.sync()?));
            };
            if entry.mtime_ns != f.mtime_ns
                || entry.size != f.size
                || (entry.flags & FLAG_AST_ELIGIBLE) != ast_flag
            {
                return Ok(Some(self.sync()?));
            }
        }
        if let Ok(mut guard) = self.last_verified.write() {
            *guard = Some((Instant::now(), cur_head));
        }
        Ok(None)
    }

    /// Full or incremental lock-free sync:
    /// 1. Stat-check manifest + git HEAD -> skip unchanged files
    /// 2. Parallel `blake3` hash -> check shared lock-free `cas/` directory
    /// 3. Parse + extract trigrams ONLY for CAS misses
    /// 4. Atomically swap worktree `manifest.bin`, `graph.csr`, and `trigram.idx`
    pub fn sync(&self) -> Result<SyncStats, FcgError> {
        let start = Instant::now();
        let cur_head = read_git_head(&self.paths);
        let walk = walk_repository(&self.paths.repo_root, &self.config, &self.rules)?;
        let prev_data = self.manifest.load()?;
        let prev_map: HashMap<String, ManifestEntry> = prev_data.entries.into_iter().collect();

        let mut unchanged_entries: Vec<(String, ManifestEntry)> = Vec::new();
        let mut to_process: Vec<WalkedFile> = Vec::new();

        for file in walk.files {
            let ast_flag = if file.ast_eligible {
                FLAG_AST_ELIGIBLE
            } else {
                0
            };
            if let Some(prev) = prev_map.get(&file.rel_path) {
                let is_bin = (prev.flags & FLAG_BINARY) != 0;
                if prev.mtime_ns == file.mtime_ns
                    && prev.size == file.size
                    && (prev.flags & FLAG_AST_ELIGIBLE) == ast_flag
                    && (is_bin || self.cas.contains(&prev.hash))
                {
                    unchanged_entries.push((file.rel_path, *prev));
                    continue;
                }
            }
            to_process.push(file);
        }

        let files_unchanged_stat = unchanged_entries
            .iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .count();
        let mut skipped_binary = walk.skipped_binary
            + unchanged_entries
                .iter()
                .filter(|(_, e)| (e.flags & FLAG_BINARY) != 0)
                .count();

        let outcomes: Vec<ProcessOutcome> = to_process
            .par_iter()
            .map(|file| {
                let ast_flag = if file.ast_eligible {
                    FLAG_AST_ELIGIBLE
                } else {
                    0
                };
                match is_likely_binary(&file.abs_path) {
                    Ok(true) => {
                        return ProcessOutcome::Binary {
                            rel_path: file.rel_path.clone(),
                            entry: ManifestEntry {
                                mtime_ns: file.mtime_ns,
                                size: file.size,
                                hash: [0u8; 32],
                                flags: ast_flag | FLAG_BINARY,
                            },
                        };
                    }
                    Ok(false) => {}
                    Err(_) => return ProcessOutcome::SkipError,
                }
                let Ok(bytes) = fs::read(&file.abs_path) else {
                    return ProcessOutcome::SkipError;
                };
                let hash = *blake3::hash(&bytes).as_bytes();
                let flags = if file.ast_eligible {
                    FLAG_AST_ELIGIBLE
                } else {
                    0
                };
                let entry = ManifestEntry {
                    mtime_ns: file.mtime_ns,
                    size: file.size,
                    hash,
                    flags,
                };

                let new_blob = if self.cas.contains(&hash) {
                    None
                } else {
                    let parsed = extract_file(&file.rel_path, &bytes, file.ast_eligible);
                    let trigrams = extract_trigrams(&bytes);
                    Some(NewCasBlob {
                        hash,
                        size: file.size,
                        flags,
                        parsed,
                        trigrams,
                    })
                };

                ProcessOutcome::Processed {
                    rel_path: file.rel_path.clone(),
                    entry,
                    new_blob,
                }
            })
            .collect();

        let mut files_hashed = 0usize;
        let mut cas_hits = 0usize;
        let mut cas_misses = 0usize;
        let mut new_blobs: Vec<NewCasBlob> = Vec::new();
        let mut seen_new_hashes: HashSet<[u8; 32]> = HashSet::new();
        let mut next_entries = unchanged_entries;

        for outcome in outcomes {
            match outcome {
                ProcessOutcome::Binary { rel_path, entry } => {
                    skipped_binary += 1;
                    next_entries.push((rel_path, entry));
                }
                ProcessOutcome::SkipError => {}
                ProcessOutcome::Processed {
                    rel_path,
                    entry,
                    new_blob,
                } => {
                    files_hashed += 1;
                    if let Some(blob) = new_blob {
                        cas_misses += 1;
                        if seen_new_hashes.insert(blob.hash) {
                            new_blobs.push(blob);
                        }
                    } else {
                        cas_hits += 1;
                    }
                    next_entries.push((rel_path, entry));
                }
            }
        }

        next_entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        self.cas.put_blobs(&new_blobs)?;
        let need_rebuild = files_hashed > 0
            || next_entries.len() != prev_map.len()
            || prev_data.git_head != cur_head
            || !self.paths.graph_csr_path.is_file()
            || !self.paths.trigram_idx_path.is_file();

        let manifest_data = ManifestData {
            git_head: cur_head,
            entries: next_entries,
        };
        self.manifest.save_atomic(&manifest_data)?;

        let indexed_non_binary: Vec<&(String, ManifestEntry)> = manifest_data
            .entries
            .iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .collect();
        let files_indexed = indexed_non_binary.len();

        let (symbols_indexed, edges_indexed, trigrams_indexed) = if need_rebuild {
            let hashes: Vec<[u8; 32]> = indexed_non_binary.iter().map(|(_, e)| e.hash).collect();
            let blobs = self.cas.load_blobs(&hashes)?;

            let mut parsed_files: Vec<(String, ParsedFile)> =
                Vec::with_capacity(indexed_non_binary.len());
            let mut file_tris: Vec<(u32, Vec<u32>)> = Vec::with_capacity(indexed_non_binary.len());

            for (idx, (rel_path, entry)) in indexed_non_binary.iter().enumerate() {
                if let Some((pf, tris)) = blobs.get(&entry.hash) {
                    parsed_files.push((rel_path.clone(), pf.clone()));
                    file_tris.push((u32::try_from(idx).unwrap_or(u32::MAX), tris.clone()));
                }
            }

            let graph = CodeGraph::build(&self.paths.repo_root, &parsed_files);
            let tri_refs: Vec<(u32, &[u32])> = file_tris
                .iter()
                .map(|(fid, v)| (*fid, v.as_slice()))
                .collect();
            let trigram_idx = TrigramIndex::build(&tri_refs);

            graph.save_atomic(&self.paths.graph_csr_path)?;
            trigram_idx.save_atomic(&self.paths.trigram_idx_path)?;

            let counts = (
                graph.symbols.len(),
                graph.edge_count(),
                trigram_idx.trigram_count(),
            );

            // Prime in-memory snapshot cache immediately.
            if let Ok(mut guard) = self.cache.write() {
                *guard = Some(LoadedSnapshot {
                    graph_stamp: file_stamp(&self.paths.graph_csr_path),
                    trigram_stamp: file_stamp(&self.paths.trigram_idx_path),
                    graph: Arc::new(graph),
                    trigrams: Arc::new(trigram_idx),
                });
            }
            counts
        } else {
            let (graph, tri) = self.load_snapshot_no_fresh_check()?;
            (graph.symbols.len(), graph.edge_count(), tri.trigram_count())
        };

        if let Ok(mut guard) = self.last_verified.write() {
            *guard = Some((Instant::now(), manifest_data.git_head));
        }

        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(SyncStats {
            worktree_id: self.paths.worktree_id.clone(),
            cas_db_path: self.paths.cas_dir.to_string_lossy().into_owned(),
            files_indexed,
            files_unchanged_stat,
            files_hashed,
            cas_hits,
            cas_misses,
            symbols_indexed,
            edges_indexed,
            trigrams_indexed,
            skipped_binary,
            skipped_size: walk.skipped_size,
            elapsed_ms,
        })
    }

    fn load_snapshot(&self) -> Result<(Arc<CodeGraph>, Arc<TrigramIndex>), FcgError> {
        let _ = self.ensure_fresh()?;
        self.load_snapshot_no_fresh_check()
    }

    fn load_snapshot_no_fresh_check(
        &self,
    ) -> Result<(Arc<CodeGraph>, Arc<TrigramIndex>), FcgError> {
        let g_stamp = file_stamp(&self.paths.graph_csr_path);
        let t_stamp = file_stamp(&self.paths.trigram_idx_path);

        if let Ok(guard) = self.cache.read() {
            if let Some(snap) = guard.as_ref() {
                if snap.graph_stamp == g_stamp && snap.trigram_stamp == t_stamp {
                    return Ok((Arc::clone(&snap.graph), Arc::clone(&snap.trigrams)));
                }
            }
        }

        let graph = Arc::new(CodeGraph::load(&self.paths.graph_csr_path)?);
        let trigrams = Arc::new(TrigramIndex::load(&self.paths.trigram_idx_path)?);
        if let Ok(mut guard) = self.cache.write() {
            *guard = Some(LoadedSnapshot {
                graph_stamp: g_stamp,
                trigram_stamp: t_stamp,
                graph: Arc::clone(&graph),
                trigrams: Arc::clone(&trigrams),
            });
        }
        Ok((graph, trigrams))
    }

    /// Hybrid symbol + file path + trigram full-text search across ALL indexed files.
    pub fn find(
        &self,
        query: &str,
        kind: FindKind,
        path_prefix: Option<&str>,
    ) -> Result<Vec<FindHit>, FcgError> {
        let (graph, trigram_idx) = self.load_snapshot()?;
        let q_lower = query.to_ascii_lowercase();
        let q_bytes = q_lower.as_bytes();
        let mut hits: Vec<FindHit> = Vec::new();
        let mut seen: HashSet<(String, u32, String)> = HashSet::new();

        // 1. Symbol matches
        if matches!(kind, FindKind::All | FindKind::Symbol) {
            for sym in &graph.symbols {
                if sym.kind == SymbolKind::File {
                    continue;
                }
                let path = &graph.files[sym.file_id as usize];
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                let score = if sym.name.eq_ignore_ascii_case(query) {
                    1.0
                } else if sym.name.len() >= query.len()
                    && sym.name.as_bytes()[..query.len()].eq_ignore_ascii_case(q_bytes)
                {
                    0.88
                } else if contains_ascii_ignore_case(sym.name.as_bytes(), q_bytes) {
                    0.72
                } else {
                    continue;
                };
                if seen.insert((path.clone(), sym.line_start, sym.name.clone())) {
                    hits.push(FindHit {
                        score,
                        kind: sym.kind.as_str().to_owned(),
                        path: path.clone(),
                        line: sym.line_start,
                        label: sym.signature.clone(),
                    });
                }
            }
        }

        // 2. File path matches
        if matches!(kind, FindKind::All | FindKind::File) {
            for path in &graph.files {
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                if contains_ascii_ignore_case(path.as_bytes(), q_bytes) {
                    let score = if path.len() >= query.len()
                        && path.as_bytes()[path.len() - query.len()..].eq_ignore_ascii_case(q_bytes)
                    {
                        0.90
                    } else {
                        0.65
                    };
                    if seen.insert((path.clone(), 1, path.clone())) {
                        hits.push(FindHit {
                            score,
                            kind: "file".to_owned(),
                            path: path.clone(),
                            line: 1,
                            label: path.clone(),
                        });
                    }
                }
            }
        }

        // 3. Trigram-accelerated full-text search across ALL non-binary files (including MD/JSON/TOML/YML)
        if matches!(kind, FindKind::All | FindKind::Text) && !q_bytes.is_empty() {
            let candidates: Vec<u32> = match trigram_idx.query_candidates(query) {
                Some(cands) => cands,
                None => (0..u32::try_from(graph.files.len()).unwrap_or(0)).collect(),
            };
            let mut text_hits_added = 0usize;
            for fid in candidates {
                if text_hits_added >= 80 {
                    break;
                }
                let Some(path) = graph.files.get(fid as usize) else {
                    continue;
                };
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                let Ok(content) = fs::read_to_string(self.paths.repo_root.join(path)) else {
                    continue;
                };
                for (idx, line) in content.lines().enumerate() {
                    if contains_ascii_ignore_case(line.as_bytes(), q_bytes) {
                        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
                        let snippet = crate::ir::compact_signature(line, 110);
                        if seen.insert((path.clone(), line_no, snippet.clone())) {
                            hits.push(FindHit {
                                score: 0.55,
                                kind: "text".to_owned(),
                                path: path.clone(),
                                line: line_no,
                                label: snippet,
                            });
                            text_hits_added += 1;
                            if text_hits_added >= 80 {
                                break;
                            }
                        }
                    }
                }
            }
        }

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.line.cmp(&b.line))
        });

        Ok(hits)
    }

    pub fn format_find(&self, query: &str, hits: &[FindHit], max_tokens: usize) -> String {
        let header = format!(
            "# fcg_find query={query} total={}\n# fmt: score | kind | path:line | match",
            hits.len()
        );
        let mut w = BudgetedWriter::new(&header, max_tokens);
        for h in hits {
            let row = format!(
                "{:.2} | {} | {}:{} | {}",
                h.score, h.kind, h.path, h.line, h.label
            );
            if !w.push_line(&row) {
                break;
            }
        }
        let extra = (w.omitted() > 0).then_some("narrow with pathPrefix or kind=symbol|file|text");
        w.finish(extra)
    }

    /// Returns skeleton signatures + line spans for 1..=10 repo-relative paths.
    pub fn outline(&self, paths: &[String], depth: u8) -> Result<Vec<OutlineEntry>, FcgError> {
        let (graph, _) = self.load_snapshot()?;
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let mut entries = Vec::new();
        for sym in &graph.symbols {
            if sym.kind == SymbolKind::File {
                continue;
            }
            let path = &graph.files[sym.file_id as usize];
            if !wanted.contains(path.as_str()) {
                continue;
            }
            if depth <= 1 && sym.parent.is_some() {
                continue;
            }
            entries.push(OutlineEntry {
                path: path.clone(),
                kind: sym.kind.as_str().to_owned(),
                line_start: sym.line_start,
                line_end: sym.line_end,
                signature: sym.signature.clone(),
            });
        }
        entries.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line_start.cmp(&b.line_start))
        });
        Ok(entries)
    }

    pub fn format_outline(&self, entries: &[OutlineEntry], max_tokens: usize) -> String {
        let header = format!(
            "# fcg_outline symbols={}\n# fmt: kind | path:lines | signature",
            entries.len()
        );
        let mut w = BudgetedWriter::new(&header, max_tokens);
        for e in entries {
            let row = format!(
                "{} | {}:{}-{} | {}",
                e.kind, e.path, e.line_start, e.line_end, e.signature
            );
            if !w.push_line(&row) {
                break;
            }
        }
        let extra = (w.omitted() > 0).then_some("pass fewer paths or depth=1");
        w.finish(extra)
    }

    /// Computes ranked impact blast radius for a symbol name, repo-relative file path, or `git:<ref>`.
    pub fn impact(
        &self,
        target: &str,
        direction: ImpactDirection,
        hops: u8,
        include_tests: bool,
    ) -> Result<(Vec<ImpactHit>, usize), FcgError> {
        let (graph, _) = self.load_snapshot()?;
        let mut seeds: Vec<u32> = Vec::new();

        if let Some(git_ref) = target.strip_prefix("git:") {
            let changed_files = git_changed_files(&self.paths.repo_root, git_ref)?;
            for (fidx, path) in graph.files.iter().enumerate() {
                if changed_files.contains(path) {
                    seeds.push(graph.file_root_sym[fidx]);
                    for sym in &graph.symbols {
                        if sym.file_id == u32::try_from(fidx).unwrap_or(u32::MAX) {
                            seeds.push(sym.id);
                        }
                    }
                }
            }
        } else {
            for (fidx, path) in graph.files.iter().enumerate() {
                if path == target {
                    seeds.push(graph.file_root_sym[fidx]);
                    for sym in &graph.symbols {
                        if sym.file_id == u32::try_from(fidx).unwrap_or(u32::MAX) {
                            seeds.push(sym.id);
                        }
                    }
                }
            }
            if seeds.is_empty() {
                for sym in &graph.symbols {
                    if sym.name == target {
                        seeds.push(sym.id);
                    }
                }
            }
        }

        if seeds.is_empty() {
            return Ok((Vec::new(), 0));
        }
        Ok(graph.impact(&seeds, direction, hops.clamp(1, 4), include_tests))
    }

    pub fn format_impact(
        &self,
        target: &str,
        hops: u8,
        hits: &[ImpactHit],
        hidden_tests: usize,
        max_tokens: usize,
    ) -> String {
        let header = format!(
            "# fcg_impact target={target} hops={hops} hits={}\n# fmt: hop | score | edge | path:lines | symbol | sig",
            hits.len()
        );
        let mut w = BudgetedWriter::new(&header, max_tokens);
        for h in hits {
            let row = format!(
                "{} | {:.2} | {} | {}:{}-{} | {} | {}",
                h.hop,
                h.score,
                h.edge_kind,
                h.file_path,
                h.line_start,
                h.line_end,
                h.symbol,
                h.signature
            );
            if !w.push_line(&row) {
                break;
            }
        }
        let footer = if hidden_tests > 0 {
            Some(format!(
                "{hidden_tests} test callers hidden; pass includeTests=true"
            ))
        } else {
            None
        };
        w.finish(footer.as_deref())
    }

    /// Reads exact line spans (`path:start-end` or `path:line`) strictly confined to
    /// indexed, non-ignored files inside `repo_root` (blocks path traversal, symlink escapes,
    /// and reading gitignored secrets such as `.env`).
    pub fn slice(&self, spans: &[String], context_lines: u32) -> Result<Vec<SliceEntry>, FcgError> {
        let (graph, _) = self.load_snapshot()?;
        let indexed_files: HashSet<&str> = graph.files.iter().map(String::as_str).collect();
        let mut out = Vec::with_capacity(spans.len().min(MAX_SLICE_SPANS));

        for raw_span in spans.iter().take(MAX_SLICE_SPANS) {
            let Some((rel_path, range_str)) = raw_span.rsplit_once(':') else {
                continue;
            };
            if !is_safe_rel_path(rel_path) || !indexed_files.contains(rel_path) {
                continue;
            }
            let abs = self.paths.repo_root.join(rel_path);
            let Ok(canon) = fs::canonicalize(&abs) else {
                continue;
            };
            if !canon.starts_with(&self.paths.repo_root) {
                continue;
            }

            let (start_req, end_req) = match range_str.split_once('-') {
                Some((s, e)) => (s.parse::<u32>().unwrap_or(1), e.parse::<u32>().unwrap_or(1)),
                None => {
                    let line = range_str.parse::<u32>().unwrap_or(1);
                    (line, line)
                }
            };
            let Ok(text) = fs::read_to_string(&canon) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            let total = u32::try_from(lines.len()).unwrap_or(u32::MAX);
            if total == 0 {
                continue;
            }
            let start = start_req.saturating_sub(context_lines).max(1).min(total);
            let max_end = start.saturating_add(MAX_SLICE_LINES_PER_SPAN);
            let end = end_req
                .saturating_add(context_lines)
                .max(start)
                .min(total)
                .min(max_end);
            let mut body = String::new();
            for line_no in start..=end {
                if let Some(line_txt) = lines.get((line_no - 1) as usize) {
                    body.push_str(&format!("{line_no:>4} | {line_txt}\n"));
                }
            }
            out.push(SliceEntry {
                span: raw_span.clone(),
                path: rel_path.to_owned(),
                line_start: start,
                line_end: end,
                content: body,
            });
        }
        Ok(out)
    }

    pub fn format_slice(&self, slices: &[SliceEntry], max_tokens: usize) -> String {
        let mut out = String::new();
        let mut omitted = 0usize;
        for s in slices {
            let block = format!(
                "--- {}:{}-{} ---\n{}",
                s.path, s.line_start, s.line_end, s.content
            );
            if !out.is_empty() && estimate_tokens(&out) + estimate_tokens(&block) > max_tokens {
                omitted += 1;
                continue;
            }
            out.push_str(&block);
        }
        if omitted > 0 {
            out.push_str(&format!("# omitted: {omitted} spans (raise maxTokens)\n"));
        }
        out
    }

    pub fn status(&self) -> Result<IndexStatus, FcgError> {
        let (cas_blobs, cas_db_bytes) = self.cas.stats();
        let manifest_data = self.manifest.load()?;
        let manifest_db_bytes = fs::metadata(&self.paths.manifest_path).map_or(0, |m| m.len());
        let graph_csr_bytes = fs::metadata(&self.paths.graph_csr_path).map_or(0, |m| m.len());
        let trigram_idx_bytes = fs::metadata(&self.paths.trigram_idx_path).map_or(0, |m| m.len());
        Ok(IndexStatus {
            repo_root: self.paths.repo_root.to_string_lossy().into_owned(),
            worktree_id: self.paths.worktree_id.clone(),
            is_git_repo: self.paths.is_git_repo,
            cas_db_path: self.paths.cas_dir.to_string_lossy().into_owned(),
            manifest_db_path: self.paths.manifest_path.to_string_lossy().into_owned(),
            indexed_files: u64::try_from(
                manifest_data
                    .entries
                    .iter()
                    .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
                    .count(),
            )
            .unwrap_or(u64::MAX),
            cas_blobs,
            cas_db_bytes,
            manifest_db_bytes,
            graph_csr_bytes,
            trigram_idx_bytes,
        })
    }
}

fn file_stamp(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::metadata(path) else {
        return (0, 0);
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    (mtime, meta.len())
}

fn is_safe_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\0') {
        return false;
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return false;
    }
    for comp in p.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return false;
        }
    }
    true
}

fn contains_ascii_ignore_case(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    let first = needle_lower[0];
    let limit = haystack.len() - needle_lower.len();
    for i in 0..=limit {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
    }
    false
}

fn is_safe_git_ref(git_ref: &str) -> bool {
    !git_ref.is_empty()
        && git_ref.len() <= 128
        && !git_ref.starts_with('-')
        && !git_ref.contains("..")
        && git_ref.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'~' | b'^' | b'@' | b'-')
        })
}

fn git_changed_files(repo_root: &Path, git_ref: &str) -> Result<HashSet<String>, FcgError> {
    if !is_safe_git_ref(git_ref) {
        return Err(FcgError::InvalidInput(format!(
            "unsafe git ref rejected: {git_ref}"
        )));
    }
    let output = Command::new("git")
        .current_dir(repo_root)
        .args(["diff", "--name-only", git_ref, "--"])
        .output()?;
    if !output.status.success() {
        return Ok(HashSet::new());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect())
}
