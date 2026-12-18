pub mod bm25;
pub mod budget;
pub mod cas;
pub mod config;
pub mod conflicts;
pub mod diff_slice;
pub mod edit;
pub mod extract;
pub mod git_worktree;
pub mod graph;
pub mod health;
pub mod ids;
pub mod ir;
pub mod overlap;
pub mod refs;
pub mod resolve;
pub mod review;
pub mod stats;
pub mod trigram;
pub mod walker;
pub mod workspace;

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bm25::Bm25Index;
use crate::budget::{
    enforce_token_budget, estimate_tokens, format_slice_block_truncated, BudgetedWriter,
};
use crate::cas::{
    CasStore, ManifestData, ManifestEntry, NewCasBlob, WorktreeManifest, FLAG_AST_ELIGIBLE,
    FLAG_BINARY, FLAG_UNREADABLE,
};
use crate::config::{CompiledRules, FcgConfig};
use crate::extract::extract_file;
use crate::git_worktree::{detect_repo_root, read_git_head, resolve_storage_paths, StoragePaths};
use crate::graph::{
    AffectedTestsResult, CodeGraph, GraphExport, ImpactDirection, ImpactHit, SymbolView,
    TraceResult,
};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};
use crate::trigram::{extract_trigrams, TrigramIndex};
use crate::walker::{is_likely_binary, walk_repository, WalkedFile};

const MAX_SLICE_SPANS: usize = 16;
const MAX_SLICE_LINES_PER_SPAN: u32 = 400;
const MAX_SLICE_CONTEXT_LINES: u32 = 50;
const MAX_TEXT_CANDIDATE_FILES: usize = 5_000;
/// `FindHit::kind` of the trailing marker saying not every file was searched.
pub const FIND_TRUNCATED_KIND: &str = "truncated";
const MAX_TEXT_SCAN_BYTES: usize = 64 * 1024 * 1024;
const EXTRACTOR_ID: &str = env!("FCG_EXTRACTOR_ID");
const PARSE_STACK_BYTES: usize = 8 * 1024 * 1024;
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
    pub bm25_idx_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanStats {
    pub worktree_dir: String,
    pub removed_files: usize,
    pub removed_cas: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindKind {
    All,
    Symbol,
    File,
    Text,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FindOptions {
    /// Disable fuzzy/substring/BM25/synonym expansion and require exact matches.
    pub exact: bool,
    /// Optional hard cap on returned hits (clamped to 1..=500).
    pub limit: Option<usize>,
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
    #[serde(default)]
    pub name: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExploreEntry {
    pub score: f32,
    pub kind: String,
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub symbol: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExploreResult {
    pub query: String,
    pub entries: Vec<ExploreEntry>,
    pub slices: Vec<SliceEntry>,
    pub related: Vec<ImpactHit>,
    pub hidden_tests: usize,
}

type Snapshot = (Arc<CodeGraph>, Arc<TrigramIndex>, Arc<Bm25Index>);

#[derive(Default)]
struct LoadedSnapshot {
    graph: Option<((u64, u64), Arc<CodeGraph>)>,
    trigrams: Option<((u64, u64), Arc<TrigramIndex>)>,
    bm25: Option<((u64, u64), Arc<Bm25Index>)>,
}

pub struct Engine {
    config: FcgConfig,
    rules: CompiledRules,
    paths: StoragePaths,
    cas: CasStore,
    manifest: WorktreeManifest,
    cache: RwLock<LoadedSnapshot>,
    last_verified: RwLock<Option<(Instant, Option<String>)>>,
    sync_lock: Mutex<()>,
    no_sync: bool,
}

enum ProcessOutcome {
    Binary {
        rel_path: String,
        entry: ManifestEntry,
    },
    SkipError {
        rel_path: String,
        entry: ManifestEntry,
    },
    Processed {
        rel_path: String,
        entry: ManifestEntry,
        new_blob: Option<NewCasBlob>,
    },
}

impl Engine {
    pub fn open(repo_root: impl AsRef<Path>) -> Result<Self, FcgError> {
        let root = detect_repo_root(repo_root.as_ref())?;
        let config = FcgConfig::load(&root)?;
        let rules = config.compile_rules()?;
        let paths = resolve_storage_paths(&root, &config.worktree)?;
        let cas = CasStore::open(&paths.cas_dir)?;
        let manifest = WorktreeManifest::open(&paths.manifest_path)?;
        let no_sync = std::env::var("FCG_NO_SYNC")
            .is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes"));
        Ok(Self {
            config,
            rules,
            paths,
            cas,
            manifest,
            cache: RwLock::new(LoadedSnapshot::default()),
            last_verified: RwLock::new(None),
            sync_lock: Mutex::new(()),
            no_sync,
        })
    }

    /// When `true` and an index already exists on disk, read-only queries skip the filesystem
    /// freshness walk (still indexing automatically if no index exists yet).
    pub fn with_no_sync(mut self, no_sync: bool) -> Self {
        self.no_sync = self.no_sync || no_sync;
        self
    }

    pub fn config(&self) -> &FcgConfig {
        &self.config
    }

    pub fn paths(&self) -> &StoragePaths {
        &self.paths
    }

    /// Returns `true` if all three memory-mapped index files already exist on disk.
    pub fn is_indexed(&self) -> bool {
        self.paths.graph_csr_path.is_file()
            && self.paths.trigram_idx_path.is_file()
            && self.paths.bm25_idx_path.is_file()
    }

    /// Ensures the worktree index (`graph.csr` + `trigram.idx` + `bm25.idx`) exists and reflects
    /// any modified/new/deleted files or git branch (`HEAD`) switches on disk.
    pub fn ensure_fresh(&self) -> Result<Option<SyncStats>, FcgError> {
        if self.no_sync && self.is_indexed() && self.manifest.is_current() {
            return Ok(None);
        }
        if !self.is_indexed() {
            let _sync_guard = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
            // Double-check after acquiring lock so a concurrent cold background sync isn't repeated.
            if !self.is_indexed() {
                return Ok(Some(self.sync_with_cross_process_lock()?));
            }
            return Ok(None);
        }
        let cur_head = read_git_head(&self.paths);
        if self.pending_marker().exists() {
            return Ok(Some(self.sync()?));
        }
        if let Ok(guard) = self.last_verified.read() {
            if let Some((checked_at, ref prev_head)) = *guard {
                if checked_at.elapsed() < FRESHNESS_TTL && *prev_head == cur_head {
                    return Ok(None);
                }
            }
        }

        let prev = self.manifest.load()?;
        if prev.git_head != cur_head || prev.extractor != EXTRACTOR_ID {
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
    /// 4. Atomically swap worktree `manifest.bin`, `graph.csr`, `trigram.idx`, and `bm25.idx`
    pub fn sync(&self) -> Result<SyncStats, FcgError> {
        let _sync_guard = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.sync_with_cross_process_lock()
    }

    /// Serializes `sync_locked` across processes on the same worktree via `sync.lock`.
    /// If another process finishes syncing while we wait, reuses its updated snapshot.
    fn sync_with_cross_process_lock(&self) -> Result<SyncStats, FcgError> {
        fs::create_dir_all(&self.paths.worktree_dir)?;
        let lock_path = self.paths.worktree_dir.join("sync.lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        let mtime_before = fs::metadata(&self.paths.manifest_path)
            .and_then(|m| m.modified())
            .ok();

        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                lock_file.lock()?;
                let mtime_after = fs::metadata(&self.paths.manifest_path)
                    .and_then(|m| m.modified())
                    .ok();
                let updated_by_peer = match (mtime_before, mtime_after) {
                    (None, Some(_)) => true,
                    (Some(before), Some(after)) => after > before,
                    _ => false,
                };
                if updated_by_peer && !self.pending_marker().exists() && self.is_indexed() {
                    // `last_verified` stays unset: the peer's walk may predate our trigger, so the
                    // next `ensure_fresh` must stat-check the tree itself.
                    if let Ok((graph, tri, _)) = self.load_snapshot_no_fresh_check() {
                        return Ok(SyncStats {
                            worktree_id: self.paths.worktree_id.clone(),
                            cas_db_path: self.paths.cas_dir.display().to_string(),
                            files_indexed: graph.file_count(),
                            symbols_indexed: graph.symbol_count(),
                            edges_indexed: graph.edge_count(),
                            trigrams_indexed: tri.trigram_count(),
                            files_unchanged_stat: graph.file_count(),
                            files_hashed: 0,
                            cas_hits: 0,
                            cas_misses: 0,
                            skipped_binary: 0,
                            skipped_size: 0,
                            elapsed_ms: 0,
                        });
                    }
                }
            }
            Err(TryLockError::Error(err)) => return Err(err.into()),
        }

        let res = self.sync_locked();
        drop(lock_file);
        res
    }

    /// Present while the index files and manifest may disagree.
    fn pending_marker(&self) -> PathBuf {
        self.paths.manifest_path.with_file_name("sync.pending")
    }

    fn content_key(rel_path: &str, ast_flag: u8, bytes: &[u8]) -> [u8; 32] {
        let mut key = blake3::Hasher::new();
        // Extraction depends on the path (including framework routes) and AST policy.
        key.update(EXTRACTOR_ID.as_bytes());
        key.update(&[0]);
        key.update(rel_path.as_bytes());
        key.update(&[0, ast_flag]);
        key.update(bytes);
        *key.finalize().as_bytes()
    }

    fn parse_blob(
        rel_path: &str,
        hash: [u8; 32],
        flags: u8,
        size: u64,
        bytes: &[u8],
    ) -> NewCasBlob {
        NewCasBlob {
            hash,
            size,
            flags,
            parsed: extract_file(rel_path, bytes, flags & FLAG_AST_ELIGIBLE != 0),
            trigrams: extract_trigrams(bytes),
        }
    }

    /// Re-parses files whose cached blob is missing or damaged.
    fn repair_blobs(
        &self,
        entries: &[&(String, ManifestEntry)],
        blobs: &mut cas::CachedBlobMap,
    ) -> Result<(), FcgError> {
        let mut repaired = Vec::new();
        for (rel_path, entry) in entries.iter().map(|e| (&e.0, &e.1)) {
            if blobs.contains_key(&entry.hash) {
                continue;
            }
            let Some(bytes) = read_bounded_bytes(
                &self.paths.repo_root.join(rel_path),
                self.config.index.max_file_size_bytes,
            ) else {
                continue;
            };
            let flags = entry.flags & FLAG_AST_ELIGIBLE;
            // A file edited since it was hashed must not be stored under the old key.
            if Self::content_key(rel_path, flags, &bytes) != entry.hash {
                continue;
            }
            let blob = on_parse_threads(|| {
                Self::parse_blob(rel_path, entry.hash, flags, entry.size, &bytes)
            });
            blobs.insert(entry.hash, (blob.parsed.clone(), blob.trigrams.clone()));
            self.cas.remove(&entry.hash);
            repaired.push(blob);
        }
        self.cas.put_blobs(&repaired)
    }

    fn sync_locked(&self) -> Result<SyncStats, FcgError> {
        let start = Instant::now();
        let cur_head = read_git_head(&self.paths);
        let walk = walk_repository(&self.paths.repo_root, &self.config, &self.rules)?;
        let prev_data = self.manifest.load()?;
        let prev_map: HashMap<String, ManifestEntry> = if prev_data.extractor == EXTRACTOR_ID {
            prev_data.entries.into_iter().collect()
        } else {
            HashMap::new()
        };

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
                if (prev.flags & FLAG_UNREADABLE) == 0
                    && prev.mtime_ns == file.mtime_ns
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

        let outcomes: Vec<ProcessOutcome> = on_parse_threads(|| {
            to_process
                .par_iter()
                .map(|file| {
                    let ast_flag = if file.ast_eligible {
                        FLAG_AST_ELIGIBLE
                    } else {
                        0
                    };
                    let skipped = || ProcessOutcome::SkipError {
                        rel_path: file.rel_path.clone(),
                        entry: ManifestEntry {
                            mtime_ns: file.mtime_ns,
                            size: file.size,
                            hash: [0u8; 32],
                            flags: ast_flag | FLAG_BINARY | FLAG_UNREADABLE,
                        },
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
                        Err(_) => return skipped(),
                    }
                    let Some(bytes) =
                        read_bounded_bytes(&file.abs_path, self.config.index.max_file_size_bytes)
                    else {
                        return skipped();
                    };
                    let hash = Self::content_key(&file.rel_path, ast_flag, &bytes);
                    let entry = ManifestEntry {
                        mtime_ns: file.mtime_ns,
                        size: file.size,
                        hash,
                        flags: ast_flag,
                    };
                    let new_blob = (!self.cas.contains(&hash)).then(|| {
                        Self::parse_blob(&file.rel_path, hash, ast_flag, file.size, &bytes)
                    });

                    ProcessOutcome::Processed {
                        rel_path: file.rel_path.clone(),
                        entry,
                        new_blob,
                    }
                })
                .collect()
        });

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
                ProcessOutcome::SkipError { rel_path, entry } => {
                    next_entries.push((rel_path, entry));
                }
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
            || self.pending_marker().exists()
            || !self.paths.graph_csr_path.is_file()
            || !self.paths.trigram_idx_path.is_file()
            || !self.paths.bm25_idx_path.is_file()
            || self.load_snapshot_no_fresh_check().is_err();

        let manifest_data = ManifestData {
            git_head: cur_head,
            extractor: EXTRACTOR_ID.to_owned(),
            entries: next_entries,
        };
        let manifest_dirty = need_rebuild || !self.paths.manifest_path.is_file();
        if need_rebuild {
            if let Some(dir) = self.paths.manifest_path.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(self.pending_marker(), b"")?;
        }

        let indexed_non_binary: Vec<&(String, ManifestEntry)> = manifest_data
            .entries
            .iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .collect();
        let files_indexed = indexed_non_binary.len();

        let (symbols_indexed, edges_indexed, trigrams_indexed) = if need_rebuild {
            let hashes: Vec<[u8; 32]> = indexed_non_binary.iter().map(|(_, e)| e.hash).collect();
            let mut blobs = self.cas.load_blobs(&hashes)?;
            self.repair_blobs(&indexed_non_binary, &mut blobs)?;

            let mut parsed_files: Vec<(String, ParsedFile)> =
                Vec::with_capacity(indexed_non_binary.len());
            let mut file_tris: Vec<(FileId, Vec<u32>)> =
                Vec::with_capacity(indexed_non_binary.len());

            for (rel_path, entry) in indexed_non_binary.iter().map(|e| (&e.0, &e.1)) {
                if let Some((pf, tris)) = blobs.get(&entry.hash) {
                    let idx = parsed_files.len();
                    parsed_files.push((rel_path.clone(), pf.clone()));
                    file_tris.push((FileId::from_index(idx), tris.clone()));
                }
            }

            let graph = CodeGraph::build(&self.paths.repo_root, &parsed_files);
            let tri_refs: Vec<(FileId, &[u32])> = file_tris
                .iter()
                .map(|(fid, v)| (*fid, v.as_slice()))
                .collect();
            let trigram_idx = TrigramIndex::build(&tri_refs);
            let bm25_docs: Vec<(SymbolId, &str, &str, &str)> = graph
                .symbols_iter()
                .filter(|s| s.kind != SymbolKind::File)
                .filter_map(|s| Some((s.id, graph.file_path(s.file_id)?, s.name, s.signature)))
                .collect();
            let bm25_idx = Bm25Index::build(
                u32::try_from(graph.symbol_count()).unwrap_or(u32::MAX),
                &bm25_docs,
            );

            graph.save_atomic(&self.paths.graph_csr_path)?;
            trigram_idx.save_atomic(&self.paths.trigram_idx_path)?;
            bm25_idx.save_atomic(&self.paths.bm25_idx_path)?;

            let counts = (
                graph.symbol_count(),
                graph.edge_count(),
                trigram_idx.trigram_count(),
            );

            // Prime in-memory snapshot cache immediately.
            if let Ok(mut guard) = self.cache.write() {
                guard.graph = Some((file_stamp(&self.paths.graph_csr_path), Arc::new(graph)));
                guard.trigrams = Some((
                    file_stamp(&self.paths.trigram_idx_path),
                    Arc::new(trigram_idx),
                ));
                guard.bm25 = Some((file_stamp(&self.paths.bm25_idx_path), Arc::new(bm25_idx)));
            }
            counts
        } else {
            let (graph, tri, _) = self.load_snapshot_no_fresh_check()?;
            (
                graph.symbol_count(),
                graph.edge_count(),
                tri.trigram_count(),
            )
        };

        // Saved after the indexes, so an interrupted sync is redone rather than trusted.
        if manifest_dirty {
            self.manifest.save_atomic(&manifest_data)?;
        }
        if manifest_dirty || !self.paths.worktree_dir.join("meta.json").is_file() {
            let _ = crate::git_worktree::write_worktree_meta(
                &self.paths,
                manifest_data.git_head.clone(),
            );
        }
        let _ = fs::remove_file(self.pending_marker());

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

    fn load_cached_no_fresh<T>(
        &self,
        path: &Path,
        get_slot: impl Fn(&LoadedSnapshot) -> Option<((u64, u64), Arc<T>)>,
        set_slot: impl Fn(&mut LoadedSnapshot, (u64, u64), Arc<T>),
        loader: impl Fn(&Path) -> Result<T, FcgError>,
    ) -> Result<Arc<T>, FcgError> {
        let stamp = file_stamp(path);
        if let Ok(guard) = self.cache.read() {
            if let Some((cached_stamp, item)) = get_slot(&guard) {
                if cached_stamp == stamp {
                    return Ok(item);
                }
            }
        }
        let loaded = Arc::new(loader(path)?);
        if let Ok(mut guard) = self.cache.write() {
            set_slot(&mut guard, stamp, Arc::clone(&loaded));
        }
        Ok(loaded)
    }

    fn load_with_corrupt_recovery<T>(
        &self,
        load_once: impl Fn() -> Result<Arc<T>, FcgError>,
    ) -> Result<Arc<T>, FcgError> {
        match load_once() {
            Ok(item) => Ok(item),
            Err(FcgError::CorruptIndex(_)) => {
                let _ = self.sync()?;
                load_once()
            }
            Err(e) => Err(e),
        }
    }

    pub(crate) fn load_graph(&self) -> Result<Arc<CodeGraph>, FcgError> {
        let _ = self.ensure_fresh()?;
        self.load_with_corrupt_recovery(|| self.load_graph_no_fresh_check())
    }

    fn load_graph_no_fresh_check(&self) -> Result<Arc<CodeGraph>, FcgError> {
        self.load_cached_no_fresh(
            &self.paths.graph_csr_path,
            |s| s.graph.as_ref().map(|(st, g)| (*st, Arc::clone(g))),
            |s, st, g| s.graph = Some((st, g)),
            CodeGraph::load,
        )
    }

    pub(crate) fn load_trigrams(&self) -> Result<Arc<TrigramIndex>, FcgError> {
        self.load_with_corrupt_recovery(|| self.load_trigrams_no_fresh_check())
    }

    fn load_trigrams_no_fresh_check(&self) -> Result<Arc<TrigramIndex>, FcgError> {
        self.load_cached_no_fresh(
            &self.paths.trigram_idx_path,
            |s| s.trigrams.as_ref().map(|(st, t)| (*st, Arc::clone(t))),
            |s, st, t| s.trigrams = Some((st, t)),
            TrigramIndex::load,
        )
    }

    fn load_bm25(&self) -> Result<Arc<Bm25Index>, FcgError> {
        self.load_with_corrupt_recovery(|| self.load_bm25_no_fresh_check())
    }

    fn load_bm25_no_fresh_check(&self) -> Result<Arc<Bm25Index>, FcgError> {
        self.load_cached_no_fresh(
            &self.paths.bm25_idx_path,
            |s| s.bm25.as_ref().map(|(st, b)| (*st, Arc::clone(b))),
            |s, st, b| s.bm25 = Some((st, b)),
            Bm25Index::load,
        )
    }

    fn load_snapshot_no_fresh_check(&self) -> Result<Snapshot, FcgError> {
        Ok((
            self.load_graph_no_fresh_check()?,
            self.load_trigrams_no_fresh_check()?,
            self.load_bm25_no_fresh_check()?,
        ))
    }

    /// Hybrid symbol + file path + trigram full-text + identifier-split BM25 search across ALL indexed files.
    pub fn find(
        &self,
        query: &str,
        kind: FindKind,
        path_prefix: Option<&str>,
    ) -> Result<Vec<FindHit>, FcgError> {
        self.find_with_options(query, kind, path_prefix, FindOptions::default())
    }

    pub fn find_with_options(
        &self,
        query: &str,
        kind: FindKind,
        path_prefix: Option<&str>,
        opts: FindOptions,
    ) -> Result<Vec<FindHit>, FcgError> {
        let graph = self.load_graph()?;
        let q_lower = query.to_ascii_lowercase();
        let q_bytes = q_lower.as_bytes();
        let mut text_incomplete = false;
        let mut hits: Vec<FindHit> = Vec::new();
        let mut seen: HashSet<(String, u32)> = HashSet::new();
        let push_sym = |seen: &mut HashSet<(String, u32)>,
                        hits: &mut Vec<FindHit>,
                        score: f32,
                        sym: &crate::graph::SymbolView<'_>,
                        path: &str| {
            if seen.insert((path.to_owned(), sym.line_start)) {
                hits.push(FindHit {
                    score,
                    kind: sym.kind.as_str().to_owned(),
                    path: path.to_owned(),
                    line: sym.line_start,
                    label: sym.signature.to_owned(),
                });
            }
        };

        // 0. O(log N) exact/case-insensitive symbol fast-path via sorted `name_index`.
        // When an identifier or exact route symbol matches, skip the linear symbol scan and
        // disk text reads (callers needing raw call-site lines can pass `kind=text` or `fcg_impact`).
        if matches!(kind, FindKind::All | FindKind::Symbol) && !query.is_empty() {
            for sym in graph.lookup_symbols_by_name_ci(query) {
                let Some(path) = graph.file_path(sym.file_id) else {
                    continue;
                };
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                if opts.exact && sym.name != query {
                    continue;
                }
                let score = if sym.name == query { 1.0 } else { 0.98 };
                push_sym(&mut seen, &mut hits, score, &sym, path);
            }
            if !hits.is_empty()
                && (opts.exact || is_identifier_like(query) || query.starts_with('/'))
            {
                sort_and_limit_find_hits(&mut hits, opts.limit);
                return Ok(hits);
            }
        }

        // 1. Symbol prefix/substring matches (fallback when O(log N) exact lookup had no hits)
        if !opts.exact && matches!(kind, FindKind::All | FindKind::Symbol) {
            for sym in graph.symbols_iter() {
                if sym.kind == SymbolKind::File {
                    continue;
                }
                let Some(path) = graph.file_path(sym.file_id) else {
                    continue;
                };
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
                push_sym(&mut seen, &mut hits, score, &sym, path);
            }
        }

        // 2. File path matches
        if matches!(kind, FindKind::All | FindKind::File) {
            for (_, path) in graph.files_iter() {
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                let file_matched = if opts.exact {
                    path == query
                        || Path::new(path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n == query)
                } else {
                    contains_ascii_ignore_case(path.as_bytes(), q_bytes)
                };
                if file_matched {
                    let score = if path.len() >= query.len()
                        && path.as_bytes()[path.len() - query.len()..].eq_ignore_ascii_case(q_bytes)
                    {
                        0.90
                    } else {
                        0.65
                    };
                    if seen.insert((path.to_owned(), 1)) {
                        hits.push(FindHit {
                            score,
                            kind: "file".to_owned(),
                            path: path.to_owned(),
                            line: 1,
                            label: path.to_owned(),
                        });
                    }
                }
            }
        }

        // 3. Trigram-accelerated full-text search across ALL non-binary files (including MD/JSON/TOML/YML)
        if matches!(kind, FindKind::All | FindKind::Text) && !q_bytes.is_empty() {
            let trigram_idx = self.load_trigrams()?;
            let candidates: Vec<FileId> = match trigram_idx.query_candidates(query) {
                Some(cands) => cands,
                None => graph.files_iter().map(|(id, _)| id).collect(),
            };
            let paths: Vec<_> = candidates
                .into_iter()
                .filter_map(|fid| graph.file_path(fid))
                .filter(|path| path_prefix.is_none_or(|pref| path.starts_with(pref)))
                .collect();
            let unscanned = paths.len().saturating_sub(MAX_TEXT_CANDIDATE_FILES);
            let paths: Vec<_> = paths.into_iter().take(MAX_TEXT_CANDIDATE_FILES).collect();
            let readable = walker::readable_paths_with_config(
                &self.paths.repo_root,
                &self.config,
                paths.iter().copied(),
            )?;
            let budget = ScanBudget::new(MAX_TEXT_SCAN_BYTES, 80, unscanned > 0);
            let repo_root = &self.paths.repo_root;
            let max_file_bytes = self.config.index.max_file_size_bytes;
            let exact_mode = opts.exact;

            let batches: Vec<Vec<FindHit>> = paths
                .par_iter()
                .filter_map(|&path| {
                    if budget.exhausted() || !readable.contains(path) {
                        return None;
                    }
                    let content = read_confined_text(&readable, repo_root, path, max_file_bytes)?;
                    budget.record_bytes(content.len());
                    let mut local = Vec::new();
                    for (idx, line) in content.lines().enumerate() {
                        let line_matched = if exact_mode {
                            line.contains(query)
                        } else {
                            contains_ascii_ignore_case(line.as_bytes(), q_bytes)
                        };
                        if line_matched {
                            if !budget.claim_hit() {
                                break;
                            }
                            let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
                            let snippet = crate::ir::compact_signature(line, 110);
                            local.push(FindHit {
                                score: 0.55,
                                kind: "text".to_owned(),
                                path: path.to_owned(),
                                line: line_no,
                                label: snippet,
                            });
                        }
                    }
                    (!local.is_empty()).then_some(local)
                })
                .collect();
            text_incomplete = budget.was_capped();
            for batch in batches {
                for h in batch {
                    if seen.insert((h.path.clone(), h.line)) {
                        hits.push(h);
                    }
                }
            }
        }

        // 4. Identifier-split BM25 conceptual + synonym matches
        if !opts.exact
            && kind == FindKind::All
            && (query.contains(char::is_whitespace)
                || (hits.len() < 5
                    && crate::bm25::has_synonym_expansion(
                        query,
                        self.config.search.enable_synonyms,
                        &self.config.search.synonyms,
                    )))
        {
            let bm25_idx = self.load_bm25()?;
            for (sym_id, bm25_score) in bm25_idx.query_with_synonyms(
                query,
                self.config.search.enable_synonyms,
                &self.config.search.synonyms,
                24,
            ) {
                let Some(sym) = graph.symbol(sym_id) else {
                    continue;
                };
                if sym.kind == SymbolKind::File {
                    continue;
                }
                let Some(path) = graph.file_path(sym.file_id) else {
                    continue;
                };
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                if seen.insert((path.to_owned(), sym.line_start)) {
                    hits.push(FindHit {
                        score: bm25_score,
                        kind: sym.kind.as_str().to_owned(),
                        path: path.to_owned(),
                        line: sym.line_start,
                        label: sym.signature.to_owned(),
                    });
                }
            }
        }

        sort_and_limit_find_hits(&mut hits, opts.limit);
        if text_incomplete {
            hits.push(FindHit {
                score: 0.0,
                kind: FIND_TRUNCATED_KIND.to_owned(),
                path: String::new(),
                line: 0,
                label: "text scan stopped early; narrow with a path prefix".to_owned(),
            });
        }

        Ok(hits)
    }

    /// For each needle, the alphabetically first indexed file containing it. Reads every
    /// candidate file once however many needles there are.
    pub(crate) fn first_text_matches(
        &self,
        needles: &[String],
    ) -> Result<HashMap<String, String>, FcgError> {
        let graph = self.load_graph()?;
        let trigrams = self.load_trigrams()?;
        let every_file: Vec<FileId> = graph.files_iter().map(|(id, _)| id).collect();
        let mut by_path: std::collections::BTreeMap<&str, Vec<&String>> = Default::default();
        for needle in needles {
            let candidates = trigrams.query_candidates(needle);
            for &fid in candidates.as_deref().unwrap_or(&every_file) {
                if let Some(path) = graph.file_path(fid) {
                    by_path.entry(path).or_default().push(needle);
                }
            }
        }
        let readable = walker::readable_paths_with_config(
            &self.paths.repo_root,
            &self.config,
            by_path.keys().copied(),
        )?;
        let mut found: HashMap<String, String> = HashMap::new();
        for (path, wanted) in by_path {
            if !readable.contains(path) || wanted.iter().all(|n| found.contains_key(*n)) {
                continue;
            }
            let Some(content) = read_confined_text(
                &readable,
                &self.paths.repo_root,
                path,
                self.config.index.max_file_size_bytes,
            ) else {
                continue;
            };
            for needle in wanted {
                if !found.contains_key(needle)
                    && contains_ascii_ignore_case(content.as_bytes(), needle.as_bytes())
                {
                    found.insert(needle.clone(), path.to_owned());
                }
            }
        }
        Ok(found)
    }

    pub fn format_find(&self, query: &str, hits: &[FindHit], max_tokens: usize) -> String {
        self.format_find_with_options(query, hits, max_tokens, false)
    }

    pub fn format_find_with_options(
        &self,
        query: &str,
        hits: &[FindHit],
        max_tokens: usize,
        compact: bool,
    ) -> String {
        let visible: Vec<&FindHit> = hits
            .iter()
            .filter(|h| h.kind != FIND_TRUNCATED_KIND)
            .collect();
        let header = if compact {
            format!("# fcg_find query={query} total={}", visible.len())
        } else {
            format!(
                "# fcg_find query={query} total={}\n# fmt: score | kind | path:line | match",
                visible.len()
            )
        };
        let mut w = BudgetedWriter::new(&header, max_tokens);
        if compact {
            let mut by_file: Vec<(&str, Vec<&FindHit>)> = Vec::new();
            for h in visible {
                if let Some((_, list)) = by_file.iter_mut().find(|(p, _)| *p == h.path.as_str()) {
                    list.push(h);
                } else {
                    by_file.push((h.path.as_str(), vec![h]));
                }
            }
            'outer: for (path, group) in by_file {
                if !w.push_line(&format!("## {path}")) {
                    break;
                }
                for h in group {
                    let row = format!("  :{} {} {}", h.line, h.kind, h.label);
                    if !w.push_line(&row) {
                        break 'outer;
                    }
                }
            }
        } else {
            for h in visible {
                let row = format!(
                    "{:.2} | {} | {}:{} | {}",
                    h.score, h.kind, h.path, h.line, h.label
                );
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        let truncated = hits.iter().find(|h| h.kind == FIND_TRUNCATED_KIND);
        let extra = truncated.map(|h| h.label.as_str()).or_else(|| {
            (w.omitted() > 0)
                .then_some("narrow with pathPrefix, limit, exact, or kind=symbol|file|text|refs")
        });
        w.finish(extra)
    }

    /// Extract unified git diff hunks (`@@ -old +new @@`) with enclosing symbols.
    pub fn diff_hunks(
        &self,
        git_ref: Option<&str>,
        paths: &[String],
        context_lines: u32,
    ) -> Result<crate::diff_slice::DiffHunksReport, FcgError> {
        crate::diff_slice::extract_diff_hunks(self, git_ref, paths, context_lines)
    }

    /// Find syntax-aware read/write/declaration references for a field, property, or member expression.
    pub fn references(
        &self,
        target: &str,
        path_prefix: Option<&str>,
        access: crate::refs::RefAccessFilter,
        limit: usize,
    ) -> Result<crate::refs::RefReport, FcgError> {
        crate::refs::find_references(self, target, path_prefix, access, limit)
    }

    /// Extract merge conflict hunks (`ours`, optional `base`, `theirs`) from explicit or unmerged paths.
    pub fn conflicts(
        &self,
        paths: &[String],
        context_lines: u32,
    ) -> Result<crate::conflicts::ConflictsReport, FcgError> {
        crate::conflicts::find_conflicts(self, paths, context_lines)
    }

    /// Compare the current worktree against sibling worktrees sharing the same CAS to detect
    /// direct signature drift and cross-worktree semantic caller collisions.
    pub fn overlap(
        &self,
        target_worktree_id: Option<&str>,
        include_tests: bool,
    ) -> Result<crate::overlap::OverlapReport, FcgError> {
        crate::overlap::detect_overlap(self, target_worktree_id, include_tests)
    }

    /// Removes orphaned `worktrees/<id>/` index directories whose checkout no longer exists on disk.
    pub fn prune_stale_worktrees(&self) -> Result<usize, FcgError> {
        crate::git_worktree::prune_stale_worktrees(&self.paths.common_dir, &self.paths.worktree_id)
    }

    /// Returns skeleton signatures + line spans for 1..=10 repo-relative paths.
    pub fn outline(&self, paths: &[String], depth: u8) -> Result<Vec<OutlineEntry>, FcgError> {
        let graph = self.load_graph()?;
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let mut entries = Vec::new();
        for (fid, path) in graph.files_iter() {
            if !wanted.contains(path) {
                continue;
            }
            for sid in graph.file_symbol_ids(fid) {
                let Some(sym) = graph.symbol(sid) else {
                    continue;
                };
                if sym.kind == SymbolKind::File {
                    continue;
                }
                if depth <= 1 && sym.parent.is_some() {
                    continue;
                }
                entries.push(OutlineEntry {
                    path: path.to_owned(),
                    kind: sym.kind.as_str().to_owned(),
                    name: sym.name.to_owned(),
                    line_start: sym.line_start,
                    line_end: sym.line_end,
                    signature: sym.signature.to_owned(),
                });
            }
        }
        entries.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line_start.cmp(&b.line_start))
        });
        Ok(entries)
    }

    pub fn format_outline(&self, entries: &[OutlineEntry], max_tokens: usize) -> String {
        self.format_outline_with_options(entries, max_tokens, false)
    }

    pub fn format_outline_with_options(
        &self,
        entries: &[OutlineEntry],
        max_tokens: usize,
        compact: bool,
    ) -> String {
        let header = format!("# fcg_outline symbols={}", entries.len());
        let mut w = BudgetedWriter::new(&header, max_tokens);
        if compact {
            type KindGroup<'a> = (&'a str, Vec<&'a str>);
            let mut by_file: Vec<(&str, Vec<KindGroup<'_>>)> = Vec::new();
            for e in entries {
                let label = if e.name.is_empty() {
                    e.signature.as_str()
                } else {
                    e.name.as_str()
                };
                let file_groups = if let Some((_, groups)) =
                    by_file.iter_mut().find(|(p, _)| *p == e.path.as_str())
                {
                    groups
                } else {
                    by_file.push((e.path.as_str(), Vec::new()));
                    match by_file.last_mut() {
                        Some((_, groups)) => groups,
                        None => continue,
                    }
                };
                if let Some((_, names)) =
                    file_groups.iter_mut().find(|(k, _)| *k == e.kind.as_str())
                {
                    names.push(label);
                } else {
                    file_groups.push((e.kind.as_str(), vec![label]));
                }
            }
            'outer: for (path, groups) in by_file {
                if !w.push_line(&format!("## {path}")) {
                    break;
                }
                for (kind, names) in groups {
                    if !w.push_line(&format!("  {kind}: {}", names.join(", "))) {
                        break 'outer;
                    }
                }
            }
        } else {
            let mut current_path: Option<&str> = None;
            for e in entries {
                if current_path != Some(e.path.as_str()) {
                    if !w.push_line(&format!("## {}", e.path)) {
                        break;
                    }
                    current_path = Some(e.path.as_str());
                }
                let row = format!(
                    "  :{}-{} {} {}",
                    e.line_start, e.line_end, e.kind, e.signature
                );
                if !w.push_line(&row) {
                    break;
                }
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
        let graph = self.load_graph()?;
        let mut seeds: Vec<SymbolId> = Vec::new();

        if let Some(git_ref) = target.strip_prefix("git:") {
            let changed_files = git_changed_files(&self.paths.repo_root, git_ref)?;
            let orphaned = self.dependents_of_deleted(&graph, &changed_files)?;
            for (fid, path) in graph.files_iter() {
                if changed_files.contains(path) || orphaned.contains(path) {
                    seeds.extend(file_seeds(&graph, fid, include_tests));
                }
            }
        } else {
            seeds.extend(resolve_graph_seeds_filtered(
                &graph,
                target.trim(),
                include_tests,
            ));
        }

        if seeds.is_empty() {
            return Ok((Vec::new(), 0));
        }
        Ok(graph.impact(&seeds, direction, hops.clamp(1, 4), include_tests))
    }

    /// Exports a bounded visual subgraph (`fcg ui`) centered on an optional target symbol or file,
    /// or the highest-degree symbols in the repository when `target` is `None`.
    pub fn export_graph(
        &self,
        target: Option<&str>,
        hops: u8,
        max_nodes: usize,
    ) -> Result<GraphExport, FcgError> {
        let graph = self.load_graph()?;
        let seeds: Vec<SymbolId> = target
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|t| resolve_graph_seeds(&graph, t))
            .unwrap_or_default();
        Ok(graph.export_subgraph(&seeds, hops.clamp(1, 4), max_nodes))
    }

    /// Traces shortest and alternative execution paths between two symbols, files, or `path#Symbol`
    /// targets across files, languages, and framework bridges (HTTP, gRPC, Tauri, GraphQL, nav).
    pub fn trace(
        &self,
        from: &str,
        to: &str,
        max_hops: u8,
        max_paths: usize,
        include_tests: bool,
    ) -> Result<TraceResult, FcgError> {
        let graph = self.load_graph()?;
        let from_trimmed = from.trim();
        let to_trimmed = to.trim();
        let from_ids = resolve_graph_seeds_filtered(&graph, from_trimmed, include_tests);
        let to_ids = resolve_graph_seeds_filtered(&graph, to_trimmed, include_tests);
        let paths = graph.trace_paths(&from_ids, &to_ids, max_hops, max_paths, include_tests);
        Ok(TraceResult {
            from: from_trimmed.to_owned(),
            to: to_trimmed.to_owned(),
            paths,
        })
    }

    pub fn format_trace(&self, result: &TraceResult, max_tokens: usize) -> String {
        let header = format!(
            "# fcg_trace from={} to={} paths={}",
            result.from,
            result.to,
            result.paths.len()
        );
        if result.paths.is_empty() {
            return format!(
                "{header}\n# no execution path found (check symbol names or raise --max-hops)\n"
            );
        }
        let mut w = BudgetedWriter::new(&header, max_tokens);
        for (idx, path) in result.paths.iter().enumerate() {
            let path_hdr = format!(
                "\n# path {} ({} hops, cost={})",
                idx + 1,
                path.hops,
                path.cost
            );
            if !w.push_line(&path_hdr) {
                break;
            }
            for step in &path.steps {
                let row = if let Some(edge) = &step.edge_kind {
                    let conf = step.confidence.as_deref().unwrap_or("exact");
                    let line_info = step
                        .call_line
                        .map(|l| format!(", L{l}"))
                        .unwrap_or_default();
                    format!(
                        "  -> {edge} ({conf}{line_info}) {} [{}] {}:{}-{}",
                        step.symbol, step.kind, step.file_path, step.line_start, step.line_end
                    )
                } else {
                    format!(
                        "{} [{}] {}:{}-{}",
                        step.symbol, step.kind, step.file_path, step.line_start, step.line_end
                    )
                };
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        let extra = (w.omitted() > 0).then_some("raise --max-tokens or lower --max-paths");
        w.finish(extra)
    }

    /// Transitive affected test selection for one or more repo-relative file paths or `git:<ref>`
    /// specs, walking reverse edges beyond `impact`'s 4-hop cap (up to 16 hops) and grouping
    /// results into `direct` vs `transitive` test files.
    pub fn affected(
        &self,
        targets: &[String],
        max_hops: u8,
    ) -> Result<AffectedTestsResult, FcgError> {
        const MAX_AFFECTED_TARGETS: usize = 4_096;
        const MAX_GIT_REFS: usize = 8;

        let graph = self.load_graph()?;
        let mut changed_paths: HashSet<String> = HashSet::new();
        let mut seen_git_refs: HashSet<String> = HashSet::new();
        let mut input_reasons: Vec<String> = Vec::new();
        let mut dropped_git_refs = 0usize;

        if targets.len() > MAX_AFFECTED_TARGETS {
            input_reasons.push(format!(
                "input target limit exceeded ({} > {MAX_AFFECTED_TARGETS}; {} targets ignored)",
                targets.len(),
                targets.len() - MAX_AFFECTED_TARGETS
            ));
        }

        for raw in targets.iter().take(MAX_AFFECTED_TARGETS) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(git_ref) = trimmed.strip_prefix("git:") {
                if seen_git_refs.contains(git_ref) {
                    continue;
                }
                if seen_git_refs.len() >= MAX_GIT_REFS {
                    dropped_git_refs += 1;
                    continue;
                }
                seen_git_refs.insert(git_ref.to_owned());
                for p in git_changed_files(&self.paths.repo_root, git_ref)? {
                    changed_paths.insert(p);
                }
            } else {
                let replaced = trimmed.replace('\\', "/");
                let norm = replaced.trim_start_matches("./");
                if is_safe_rel_path(norm) {
                    changed_paths.insert(norm.to_owned());
                }
            }
        }

        if dropped_git_refs > 0 {
            input_reasons.push(format!(
                "git ref limit exceeded ({dropped_git_refs} additional ref(s) ignored; max {MAX_GIT_REFS})"
            ));
        }

        let orphaned = self.dependents_of_deleted(&graph, &changed_paths)?;
        let mut changed_fids: Vec<FileId> = Vec::new();
        let mut reported: Vec<String> = Vec::new();
        for (fid, path) in graph.files_iter() {
            let changed = changed_paths.contains(path);
            if changed || orphaned.contains(path) {
                changed_fids.push(fid);
            }
            if changed {
                reported.push(path.to_owned());
            }
        }
        let mut result = graph.affected_tests(&changed_fids, max_hops);
        for test in &mut result.direct {
            if orphaned.contains(&test.file_path) && !changed_paths.contains(&test.file_path) {
                test.edge_kind = "IMPORTS_DELETED".to_owned();
            }
        }
        reported.extend(
            changed_paths
                .iter()
                .filter(|p| !self.paths.repo_root.join(p).exists())
                .cloned(),
        );
        reported.sort();
        result.changed_files = reported;
        if !input_reasons.is_empty() {
            result.input_truncated = true;
            result.truncated = true;
            let joined = input_reasons.join("; ");
            result.truncation_reason = Some(match result.truncation_reason.take() {
                Some(existing) => format!("{joined}; {existing}"),
                None => joined,
            });
        }
        Ok(result)
    }

    pub fn format_affected(&self, result: &AffectedTestsResult, max_tokens: usize) -> String {
        let total_affected = result.direct.len() + result.transitive.len();
        let header = if result.truncated || result.input_truncated {
            let reason = result
                .truncation_reason
                .as_deref()
                .unwrap_or("partial result");
            format!(
                "# fcg_affected changed={} affected={} (direct={}, transitive={}, max_hops={}, truncated=true)
# warning: INCOMPLETE RESULT ({reason}); do not treat as exhaustive",
                result.changed_files.len(),
                total_affected,
                result.direct.len(),
                result.transitive.len(),
                result.max_hops
            )
        } else {
            format!(
                "# fcg_affected changed={} affected={} (direct={}, transitive={}, max_hops={})",
                result.changed_files.len(),
                total_affected,
                result.direct.len(),
                result.transitive.len(),
                result.max_hops
            )
        };
        let mut w = BudgetedWriter::new(&header, max_tokens);
        if !result.direct.is_empty() {
            let _ = w.push_line("# direct: file | hop | edge | test_symbol (via) | line");
            for t in &result.direct {
                let row = format!(
                    "{} | hop={} | {} | {} (via {}) | L{}",
                    t.file_path, t.hop, t.edge_kind, t.test_symbol, t.via_symbol, t.line_start
                );
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        if !result.transitive.is_empty() {
            let _ = w.push_line("# transitive: file | hop | edge | test_symbol (via) | line");
            for t in &result.transitive {
                let row = format!(
                    "{} | hop={} | {} | {} (via {}) | L{}",
                    t.file_path, t.hop, t.edge_kind, t.test_symbol, t.via_symbol, t.line_start
                );
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        let footer_owned: Option<String> = if result.truncated || result.input_truncated {
            Some(
                result
                    .truncation_reason
                    .clone()
                    .unwrap_or_else(|| "result truncated; do not treat as exhaustive".to_owned()),
            )
        } else if w.omitted() > 0 {
            Some("raise --max-tokens or pass --json for complete list".to_owned())
        } else {
            None
        };
        w.finish(footer_owned.as_deref())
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

    /// Reads exact line spans (`path:start-end`, `path:line`, `path#SymbolName`, or bare
    /// `SymbolName`) strictly confined to indexed, non-ignored files inside `repo_root`
    /// (blocks path traversal, symlink escapes, and reading gitignored secrets such as `.env`).
    pub fn slice(&self, spans: &[String], context_lines: u32) -> Result<Vec<SliceEntry>, FcgError> {
        let graph = self.load_graph()?;
        let mut resolved: Vec<(String, String, u32, u32)> = Vec::new();
        let mut seen: HashSet<(String, u32, u32)> = HashSet::new();

        for raw_span in spans.iter().take(MAX_SLICE_SPANS) {
            if resolved.len() >= MAX_SLICE_SPANS {
                break;
            }
            let line_range = raw_span.rsplit_once(':').filter(|(_, r)| {
                !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit() || b == b'-')
            });
            if let Some((rel_path, range_str)) = line_range {
                let (start_req, end_req) = match range_str.split_once('-') {
                    Some((s, e)) => {
                        let (Ok(sv), Ok(ev)) = (s.parse::<u32>(), e.parse::<u32>()) else {
                            continue;
                        };
                        (sv, ev)
                    }
                    None => {
                        let Ok(line) = range_str.parse::<u32>() else {
                            continue;
                        };
                        (line, line)
                    }
                };
                if seen.insert((rel_path.to_owned(), start_req, end_req)) {
                    resolved.push((raw_span.clone(), rel_path.to_owned(), start_req, end_req));
                }
            } else if let Some((rel_path, sym_name)) = raw_span.rsplit_once('#') {
                if !is_safe_rel_path(rel_path) || graph.file_id_by_path(rel_path).is_none() {
                    continue;
                }
                for sym in resolve_slice_symbols(&graph, Some(rel_path), sym_name, 4) {
                    if resolved.len() >= MAX_SLICE_SPANS {
                        break;
                    }
                    if seen.insert((rel_path.to_owned(), sym.line_start, sym.line_end)) {
                        resolved.push((
                            raw_span.clone(),
                            rel_path.to_owned(),
                            sym.line_start,
                            sym.line_end,
                        ));
                    }
                }
            } else {
                let sym_name = raw_span.trim();
                if sym_name.is_empty() {
                    continue;
                }
                for sym in resolve_slice_symbols(&graph, None, sym_name, 4) {
                    if resolved.len() >= MAX_SLICE_SPANS {
                        break;
                    }
                    let Some(rel_path) = graph.file_path(sym.file_id) else {
                        continue;
                    };
                    if seen.insert((rel_path.to_owned(), sym.line_start, sym.line_end)) {
                        resolved.push((
                            raw_span.clone(),
                            rel_path.to_owned(),
                            sym.line_start,
                            sym.line_end,
                        ));
                    }
                }
            }
        }

        if resolved.is_empty() {
            return Ok(Vec::new());
        }
        let readable = walker::readable_paths_with_config(
            &self.paths.repo_root,
            &self.config,
            resolved
                .iter()
                .map(|(_, path, _, _)| path.as_str())
                .filter(|p| graph.file_id_by_path(p).is_some()),
        )?;
        let mut out = Vec::with_capacity(resolved.len());
        for (raw_span, rel_path, start_req, end_req) in resolved {
            if graph.file_id_by_path(&rel_path).is_none() || !readable.contains(&rel_path) {
                continue;
            }
            let Some(text) = read_confined_text(
                &readable,
                &self.paths.repo_root,
                &rel_path,
                self.config.index.max_file_size_bytes,
            ) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            let total = u32::try_from(lines.len()).unwrap_or(u32::MAX);
            if total == 0 {
                continue;
            }
            let ctx = context_lines.min(MAX_SLICE_CONTEXT_LINES);
            let start = start_req.saturating_sub(ctx).max(1).min(total);
            let max_end = start.saturating_add(MAX_SLICE_LINES_PER_SPAN);
            let end = end_req
                .saturating_add(ctx)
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
                span: raw_span,
                path: rel_path,
                line_start: start,
                line_end: end,
                content: body,
            });
        }
        Ok(out)
    }

    pub fn format_slice(&self, slices: &[SliceEntry], max_tokens: usize) -> String {
        const OMITTED_RESERVE_TOKENS: usize = 14;
        let mut out = String::new();
        let mut omitted = 0usize;
        for (idx, s) in slices.iter().enumerate() {
            let has_more = idx + 1 < slices.len();
            let header = format!("--- {}:{}-{} ---\n", s.path, s.line_start, s.line_end);
            let cleaned = dedent_and_collapse_slice(&s.content);
            let block = format!("{header}{cleaned}");
            let reserve = if has_more || omitted > 0 {
                OMITTED_RESERVE_TOKENS
            } else {
                0
            };
            let usable = max_tokens.saturating_sub(reserve);
            let used = estimate_tokens(&out);
            let block_tok = estimate_tokens(&block);
            if used.saturating_add(block_tok) > usable {
                if out.is_empty() {
                    let (trimmed, _) = format_slice_block_truncated(&header, &cleaned, usable);
                    out.push_str(&trimmed);
                    continue;
                }
                omitted += 1;
                continue;
            }
            out.push_str(&block);
        }
        if omitted > 0 {
            let note = format!("# omitted: {omitted} spans (raise --max-tokens / maxTokens)\n");
            if estimate_tokens(&out) + estimate_tokens(&note) <= max_tokens {
                out.push_str(&note);
            }
        }
        enforce_token_budget(&out, max_tokens)
    }

    /// Single-call intelligent code exploration: decomposes a natural-language question or
    /// symbol query into ranked entry points (via exact/CI symbol lookup, identifier-split BM25,
    /// and trigram full-text fallback), slices the top definitions, and expands callers/callees
    /// across the CSR call graph within a single token budget.
    pub fn explore(
        &self,
        query: &str,
        path_prefix: Option<&str>,
        max_entry_points: usize,
        hops: u8,
        include_tests: bool,
    ) -> Result<ExploreResult, FcgError> {
        let graph = self.load_graph()?;
        let bm25_idx = self.load_bm25()?;
        let limit = max_entry_points.clamp(1, 8);
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(ExploreResult {
                query: String::new(),
                entries: Vec::new(),
                slices: Vec::new(),
                related: Vec::new(),
                hidden_tests: 0,
            });
        }

        let mut cand_scores: HashMap<SymbolId, f32> = HashMap::new();
        let mut record_sym = |sym_id: SymbolId, score: f32| {
            cand_scores
                .entry(sym_id)
                .and_modify(|s| {
                    if score > *s {
                        *s = score;
                    }
                })
                .or_insert(score);
        };

        // 1. Exact / case-insensitive lookup on the full query string.
        for sym in graph.lookup_symbols_by_name_ci(trimmed) {
            if sym.kind == SymbolKind::File {
                continue;
            }
            let base = if sym.name == trimmed { 1.0 } else { 0.96 };
            record_sym(sym.id, base);
        }

        // 2. Per-token exact/CI symbol lookup for multi-word queries mentioning specific code
        // identifiers (snake_case, kebab-case, camelCase/PascalCase with internal uppercase,
        // dotted keys, or route paths). Plain English words and capitalized proper nouns
        // (e.g. "Vite", "React", "Server") are left to BM25 so they don't hijack results by
        // matching `package.json` keys or single-word symbols.
        let config_intent = query_targets_config(trimmed);
        for raw_tok in trimmed.split(|c: char| {
            !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '/' | '-' | '.'))
        }) {
            let tok = raw_tok.trim_matches(|c: char| matches!(c, '/' | '-' | '.'));
            let has_internal_upper = tok.len() >= 3
                && tok.as_bytes()[1..].iter().any(|b| b.is_ascii_uppercase())
                && tok.bytes().any(|b| b.is_ascii_lowercase());
            let looks_like_code_ident = tok.contains('_')
                || tok.contains('-')
                || tok.contains('/')
                || tok.contains('.')
                || has_internal_upper;
            if tok.len() < 3
                || !looks_like_code_ident
                || crate::bm25::is_query_stopword(&tok.to_ascii_lowercase())
            {
                continue;
            }
            for sym in graph.lookup_symbols_by_name_ci(tok) {
                if matches!(sym.kind, SymbolKind::File | SymbolKind::Heading) {
                    continue;
                }
                if sym.kind == SymbolKind::ConfigKey
                    && !config_intent
                    && !tok.contains('.')
                    && !tok.contains('-')
                {
                    continue;
                }
                let base = if sym.name == tok { 0.94 } else { 0.88 };
                record_sym(sym.id, base);
            }
        }

        // 3. Identifier-split BM25 conceptual + synonym ranking across symbol names, paths, and signatures.
        for (sym_id, bm25_score) in bm25_idx.query_with_synonyms(
            trimmed,
            self.config.search.enable_synonyms,
            &self.config.search.synonyms,
            32,
        ) {
            let Some(sym) = graph.symbol(sym_id) else {
                continue;
            };
            if sym.kind == SymbolKind::File {
                continue;
            }
            record_sym(sym_id, bm25_score);
        }

        // Filter by path_prefix, boost exported symbols, prefer code definitions over incidental
        // doc headings/data keys when BM25 scores are close (unless the query explicitly targets
        // config/manifest files), and downrank tests when !include_tests.
        let mut scored: Vec<(SymbolId, f32)> = cand_scores
            .into_iter()
            .filter_map(|(sym_id, mut score)| {
                let sym = graph.symbol(sym_id)?;
                let path = graph.file_path(sym.file_id)?;
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        return None;
                    }
                }
                if (sym.flags & SYM_FLAG_EXPORTED) != 0 {
                    score += 0.04;
                }
                if score < 0.85 {
                    match sym.kind {
                        SymbolKind::Heading => score *= 0.55,
                        SymbolKind::ConfigKey if !config_intent => {
                            let is_fixture_or_bench = path.starts_with("bench/")
                                || path.contains("/bench/")
                                || path.contains("/fixtures/");
                            score *= if is_fixture_or_bench { 0.45 } else { 0.85 };
                        }
                        _ => {}
                    }
                }
                if !include_tests && is_test_path(path) {
                    score *= 0.50;
                }
                Some((sym_id, score.min(1.0)))
            })
            .collect();

        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut entries: Vec<ExploreEntry> = Vec::new();
        let mut seed_candidates: Vec<(SymbolId, f32)> = Vec::new();
        let mut slice_candidates: Vec<(String, f32)> = Vec::new();
        let mut seen_loc: HashSet<(String, u32)> = HashSet::new();

        for (sym_id, score) in scored {
            if entries.len() >= limit {
                break;
            }
            let Some(sym) = graph.symbol(sym_id) else {
                continue;
            };
            let Some(path) = graph.file_path(sym.file_id) else {
                continue;
            };
            if !seen_loc.insert((path.to_owned(), sym.line_start)) {
                continue;
            }
            seed_candidates.push((sym_id, score));
            slice_candidates.push((format!("{path}:{}-{}", sym.line_start, sym.line_end), score));
            entries.push(ExploreEntry {
                score,
                kind: sym.kind.as_str().to_owned(),
                path: path.to_owned(),
                line_start: sym.line_start,
                line_end: sym.line_end,
                symbol: sym.name.to_owned(),
                signature: sym.signature.to_owned(),
            });
        }

        // Focus graph expansion and source slicing on high-confidence hits when an exact/near-exact
        // symbol match exists so weak BM25 fallbacks don't drown out true callers or waste tokens.
        let top_score = entries.first().map_or(0.0, |e| e.score);
        let seed_ids: Vec<SymbolId> = if top_score >= 0.85 {
            seed_candidates
                .iter()
                .filter(|(_, s)| *s >= 0.85)
                .map(|(id, _)| *id)
                .collect()
        } else {
            seed_candidates
                .iter()
                .filter(|(_, s)| *s >= top_score * 0.70)
                .take(2)
                .map(|(id, _)| *id)
                .collect()
        };
        let mut slice_spans: Vec<String> = if top_score >= 0.85 {
            slice_candidates
                .into_iter()
                .filter(|(_, s)| *s >= 0.85)
                .map(|(span, _)| span)
                .collect()
        } else {
            slice_candidates.into_iter().map(|(span, _)| span).collect()
        };

        // 4. Fallback to hybrid trigram/file search for non-code files (TOML/JSON/MD/YAML) or literals.
        let has_only_single_line = !entries.is_empty()
            && entries
                .iter()
                .all(|e| e.line_end <= e.line_start.saturating_add(1));
        let mut context_lines = if has_only_single_line { 2u32 } else { 1u32 };
        if entries.is_empty() {
            let fallback_hits = self.find(trimmed, FindKind::All, path_prefix)?;
            for h in fallback_hits.into_iter().take(limit) {
                if !seen_loc.insert((h.path.clone(), h.line)) {
                    continue;
                }
                slice_spans.push(format!("{}:{}", h.path, h.line));
                entries.push(ExploreEntry {
                    score: h.score,
                    kind: h.kind,
                    path: h.path,
                    line_start: h.line,
                    line_end: h.line,
                    symbol: h.label.clone(),
                    signature: h.label,
                });
            }
            context_lines = 4;
        }

        // 5. Graph-aware expansion (callers + callees + cross-boundary bridges).
        let (related, hidden_tests) = if seed_ids.is_empty() {
            (Vec::new(), 0)
        } else {
            graph.impact(
                &seed_ids,
                ImpactDirection::Both,
                hops.clamp(1, 3),
                include_tests,
            )
        };

        // 6. Exact confined source slices for entry points.
        let slices = if slice_spans.is_empty() {
            Vec::new()
        } else {
            self.slice(&slice_spans, context_lines).unwrap_or_default()
        };

        Ok(ExploreResult {
            query: trimmed.to_owned(),
            entries,
            slices,
            related,
            hidden_tests,
        })
    }

    /// Formats an `ExploreResult` within a hard token budget, allowing callers (such as `fcg-mcp`)
    /// to supply a custom slice formatter (e.g. session-deduplicated slicing).
    pub fn format_explore_with_slices<F>(
        &self,
        result: &ExploreResult,
        max_tokens: usize,
        format_slices: F,
    ) -> String
    where
        F: FnOnce(&[SliceEntry], usize) -> String,
    {
        let entry_budget = (max_tokens * 24 / 100).max(48).min(max_tokens);
        let header = format!(
            "# fcg_explore query={} entries={} related={}\n# entries: score | kind | path:lines | sig",
            result.query,
            result.entries.len(),
            result.related.len()
        );
        let mut w_entries = BudgetedWriter::new(&header, entry_budget);
        for e in &result.entries {
            let sig = if e.signature.contains(&e.symbol) {
                e.signature.as_str()
            } else {
                e.symbol.as_str()
            };
            let row = format!(
                "{:.2} | {} | {}:{}-{} | {}",
                e.score, e.kind, e.path, e.line_start, e.line_end, sig
            );
            if !w_entries.push_line(&row) {
                break;
            }
        }
        let entries_txt = w_entries.finish(None);
        let mut out = entries_txt;

        let used = estimate_tokens(&out);
        let remaining = max_tokens.saturating_sub(used);
        let has_related = !result.related.is_empty() || result.hidden_tests > 0;
        let reserved_rel = if has_related {
            (max_tokens * 22 / 100).clamp(80, remaining.saturating_sub(96).max(80))
        } else {
            0
        };

        if !result.slices.is_empty() && remaining > 32 {
            let slice_budget = if has_related {
                remaining
                    .saturating_sub(reserved_rel)
                    .max(remaining / 2)
                    .min(remaining.saturating_sub(4))
            } else {
                remaining.saturating_sub(4)
            };
            let slices_txt = format_slices(&result.slices, slice_budget);
            if !slices_txt.is_empty() {
                out.push_str("\n# code\n");
                out.push_str(&slices_txt);
            }
        }

        let used_after_slices = estimate_tokens(&out);
        let rel_budget = max_tokens.saturating_sub(used_after_slices);
        if has_related && rel_budget > 48 {
            let rel_header = "# related: hop | edge | path:lines | sig";
            let mut w_rel = BudgetedWriter::new(rel_header, rel_budget);
            for h in &result.related {
                let sig = if h.signature.contains(&h.symbol) {
                    h.signature.as_str()
                } else {
                    h.symbol.as_str()
                };
                let row = format!(
                    "{} | {} | {}:{}-{} | {}",
                    h.hop, h.edge_kind, h.file_path, h.line_start, h.line_end, sig
                );
                if !w_rel.push_line(&row) {
                    break;
                }
            }
            let footer = if result.hidden_tests > 0 {
                Some(format!(
                    "{} test callers hidden; pass includeTests=true",
                    result.hidden_tests
                ))
            } else {
                None
            };
            out.push('\n');
            out.push_str(&w_rel.finish(footer.as_deref()));
        }

        enforce_token_budget(&out, max_tokens)
    }

    pub fn format_explore(&self, result: &ExploreResult, max_tokens: usize) -> String {
        self.format_explore_with_slices(result, max_tokens, |slices, budget| {
            self.format_slice(slices, budget)
        })
    }

    /// Detects unused non-test symbols with zero incoming graph references.
    pub fn dead(
        &self,
        ignore_patterns: &[String],
        exported_only: bool,
        limit: usize,
    ) -> Result<crate::health::DeadCodeResult, FcgError> {
        let graph = self.load_graph()?;
        let mut result =
            crate::health::find_dead_symbols(&graph, ignore_patterns, exported_only, usize::MAX)?;
        self.drop_mentioned(&graph, &mut result.symbols);
        result.total_dead = result.symbols.len();
        result.truncated = result.total_dead > limit.max(1);
        result.symbols.truncate(limit.max(1));
        Ok(result)
    }

    /// The graph has no edge for a value reference (a constant read, a callback passed by name),
    /// so anything named outside its own definition is not reported as dead.
    fn drop_mentioned(&self, graph: &CodeGraph, symbols: &mut Vec<crate::health::DeadSymbol>) {
        let mut mentions: HashMap<&str, Vec<(&str, u32)>> = symbols
            .iter()
            .map(|s| (s.name.as_str(), Vec::new()))
            .collect();
        for (_, path) in graph.files_iter() {
            if matches!(Lang::from_rel_path(path), Lang::Markdown | Lang::Text) {
                continue;
            }
            let Some(bytes) = read_bounded_bytes(
                &self.paths.repo_root.join(path),
                self.config.index.max_file_size_bytes,
            ) else {
                continue;
            };
            for (line, text) in (1u32..).zip(String::from_utf8_lossy(&bytes).lines()) {
                for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')) {
                    if let Some(seen) = mentions.get_mut(word) {
                        seen.push((path, line));
                    }
                }
            }
        }
        let keep: Vec<bool> = symbols
            .iter()
            .map(|s| {
                mentions.get(s.name.as_str()).is_none_or(|seen| {
                    seen.iter().all(|&(path, line)| {
                        path == s.path && (s.line_start..=s.line_end).contains(&line)
                    })
                })
            })
            .collect();
        let mut keep = keep.into_iter();
        symbols.retain(|_| keep.next().unwrap_or(true));
    }

    /// Detects file-level circular import dependencies.
    pub fn cycles(&self, max_cycles: usize) -> Result<crate::health::CyclesResult, FcgError> {
        let graph = self.load_graph()?;
        Ok(crate::health::find_import_cycles(&graph, max_cycles))
    }

    /// Evaluates configured `[[boundaries]]` rules in `.fcg.toml` against graph edges.
    pub fn boundaries(&self) -> Result<crate::health::BoundaryCheckResult, FcgError> {
        let graph = self.load_graph()?;
        crate::health::check_boundaries(&graph, &self.config.boundaries, None)
    }

    /// Builds a PR / diff risk briefing for a git ref or range (e.g. `HEAD`, `main..HEAD`).
    pub fn review(
        &self,
        git_ref_or_prefixed: &str,
        hops: u8,
    ) -> Result<crate::review::ReviewResult, FcgError> {
        let graph = self.load_graph()?;
        let git_ref = git_ref_or_prefixed
            .strip_prefix("git:")
            .unwrap_or(git_ref_or_prefixed);
        let changed_files = git_changed_files(&self.paths.repo_root, git_ref)?;
        let orphaned = self.dependents_of_deleted(&graph, &changed_files)?;
        crate::review::build_review_briefing(
            &graph,
            git_ref,
            &changed_files,
            &orphaned,
            &self.config.boundaries,
            hops,
        )
    }

    /// Indexed files that import something in `changed` which no longer exists.
    fn dependents_of_deleted(
        &self,
        graph: &CodeGraph,
        changed: &HashSet<String>,
    ) -> Result<HashSet<String>, FcgError> {
        let indexed: HashSet<&str> = graph.files_iter().map(|(_, p)| p).collect();
        let deleted: Vec<String> = changed
            .iter()
            .filter(|p| !indexed.contains(p.as_str()) && !self.paths.repo_root.join(p).exists())
            .cloned()
            .collect();
        if deleted.is_empty() {
            return Ok(HashSet::new());
        }
        let entries = self.manifest.load()?.entries;
        let hashes: Vec<[u8; 32]> = entries.iter().map(|(_, e)| e.hash).collect();
        let mut blobs = self.cas.load_blobs(&hashes)?;
        let parsed: Vec<(String, ParsedFile)> = entries
            .into_iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .filter_map(|(path, e)| Some((path, blobs.remove(&e.hash)?.0)))
            .collect();
        Ok(graph::importers_of_missing(
            &self.paths.repo_root,
            &parsed,
            &deleted,
        ))
    }

    pub fn status(&self) -> Result<IndexStatus, FcgError> {
        let (cas_blobs, cas_db_bytes) = self.cas.stats();
        let manifest_data = self.manifest.load()?;
        let manifest_db_bytes = fs::metadata(&self.paths.manifest_path).map_or(0, |m| m.len());
        let graph_csr_bytes = fs::metadata(&self.paths.graph_csr_path).map_or(0, |m| m.len());
        let trigram_idx_bytes = fs::metadata(&self.paths.trigram_idx_path).map_or(0, |m| m.len());
        let bm25_idx_bytes = fs::metadata(&self.paths.bm25_idx_path).map_or(0, |m| m.len());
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
            bm25_idx_bytes,
        })
    }

    /// Removes cached index artifacts for this worktree (and optionally the shared CAS store).
    pub fn clean(&self, include_cas: bool) -> Result<CleanStats, FcgError> {
        let _sync_guard = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut removed_files = 0usize;
        let meta_path = self.paths.worktree_dir.join("meta.json");
        let pending_path = self.pending_marker();
        for path in [
            &self.paths.manifest_path,
            &self.paths.graph_csr_path,
            &self.paths.trigram_idx_path,
            &self.paths.bm25_idx_path,
            &meta_path,
            &pending_path,
        ] {
            if path.is_file() && fs::remove_file(path).is_ok() {
                removed_files += 1;
            }
        }
        let mut removed_cas = false;
        if include_cas && self.paths.cas_dir.is_dir() {
            CasStore::purge(&self.paths.cas_dir)?;
            removed_cas = true;
        }
        if let Ok(mut guard) = self.cache.write() {
            *guard = LoadedSnapshot::default();
        }
        if let Ok(mut guard) = self.last_verified.write() {
            *guard = None;
        }
        Ok(CleanStats {
            worktree_dir: self.paths.worktree_dir.to_string_lossy().into_owned(),
            removed_files,
            removed_cas,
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

fn is_identifier_like(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
}

fn query_targets_config(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '.')
        .any(|tok| {
            matches!(
                tok,
                "config"
                    | "configuration"
                    | "manifest"
                    | "package"
                    | "package.json"
                    | "cargo.toml"
                    | "toml"
                    | "json"
                    | "yaml"
                    | "yml"
                    | "version"
                    | "rust-version"
                    | "setting"
                    | "settings"
                    | "extension"
                    | "provider"
                    | "script"
                    | "scripts"
                    | "dependency"
                    | "dependencies"
                    | "workspace"
                    | "workflow"
                    | "env"
                    | "dotenv"
            )
        })
}

fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("/test/")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || lower.starts_with("tests/")
        || lower.starts_with("test/")
        || lower.ends_with("_test.rs")
        || lower.ends_with("_test.go")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".test.js")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
        || lower.ends_with(".spec.js")
        || lower.ends_with("_test.py")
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

fn open_regular_file(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Opening a FIFO can block before we can inspect the descriptor.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "expected regular file",
        ));
    }
    Ok(file)
}

/// Reads a regular file up to `max_bytes` so oversized files or FIFOs can never OOM or hang.
fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = open_regular_file(path).ok()?;
    let meta = file.metadata().ok()?;
    if meta.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

/// Strip common leading indentation across numbered code lines (`  42|     code`)
/// and collapse runs of 2+ consecutive blank lines into 1 to save tokens without
/// losing line numbers or relative indentation.
pub(crate) struct ScanBudget {
    bytes: AtomicUsize,
    hits: AtomicUsize,
    capped: AtomicBool,
    max_bytes: usize,
    max_hits: usize,
}

impl ScanBudget {
    pub(crate) fn new(max_bytes: usize, max_hits: usize, already_capped: bool) -> Self {
        Self {
            bytes: AtomicUsize::new(0),
            hits: AtomicUsize::new(0),
            capped: AtomicBool::new(already_capped),
            max_bytes,
            max_hits,
        }
    }

    pub(crate) fn exhausted(&self) -> bool {
        if self.bytes.load(Ordering::Relaxed) >= self.max_bytes
            || self.hits.load(Ordering::Relaxed) >= self.max_hits
        {
            self.capped.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub(crate) fn record_bytes(&self, n: usize) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
    }

    pub(crate) fn claim_hit(&self) -> bool {
        if self.hits.fetch_add(1, Ordering::Relaxed) >= self.max_hits {
            self.capped.store(true, Ordering::Relaxed);
            false
        } else {
            true
        }
    }

    pub(crate) fn was_capped(&self) -> bool {
        self.capped.load(Ordering::Relaxed)
    }
}

pub fn dedent_and_collapse_slice(content: &str) -> String {
    let parsed: Vec<(&str, &str)> = content
        .lines()
        .map(|line| {
            if let Some(pos) = line.find("| ") {
                let prefix = &line[..pos + 2];
                let code = &line[pos + 2..];
                if prefix[..pos].trim().bytes().all(|b| b.is_ascii_digit())
                    && !prefix[..pos].trim().is_empty()
                {
                    return (prefix, code);
                }
            }
            ("", line)
        })
        .collect();

    let min_indent = parsed
        .iter()
        .filter(|(_, code)| !code.trim().is_empty())
        .map(|(_, code)| code.bytes().take_while(|&b| b == b' ').count())
        .min()
        .unwrap_or(0);

    let mut out = String::with_capacity(content.len());
    let mut prev_blank = false;
    for (prefix, code) in parsed {
        let is_blank = code.trim().is_empty();
        if is_blank {
            if prev_blank {
                continue;
            }
            prev_blank = true;
            out.push_str(prefix.trim_end());
            out.push('\n');
        } else {
            prev_blank = false;
            out.push_str(prefix);
            let stripped = code.get(min_indent..).unwrap_or(code);
            out.push_str(stripped.trim_end());
            out.push('\n');
        }
    }
    out
}

fn sort_and_limit_find_hits(hits: &mut Vec<FindHit>, limit: Option<usize>) {
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
    });
    if let Some(lim) = limit {
        hits.truncate(lim.clamp(1, 500));
    }
}

/// Reads a UTF-8 text file strictly confined inside `repo_root` with symlink-escape protection
/// and a hard byte cap (`max_bytes`) so oversized files or FIFOs can never OOM the server.
fn read_confined_text(
    readable: &HashSet<String>,
    repo_root: &Path,
    rel_path: &str,
    max_bytes: u64,
) -> Option<String> {
    if !is_safe_rel_path(rel_path) {
        return None;
    }
    let abs = repo_root.join(rel_path);
    let canon = fs::canonicalize(&abs).ok()?;
    let target = canon.strip_prefix(repo_root).ok()?;
    if canon != abs && !readable.contains(&walker::normalize_rel_path(target)) {
        return None;
    }
    String::from_utf8(read_bounded_bytes(&canon, max_bytes)?).ok()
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

fn is_safe_git_ref_atom(atom: &str) -> bool {
    !atom.is_empty()
        && atom.len() <= 128
        && !atom.starts_with('-')
        && !atom.starts_with('.')
        && !atom.ends_with('.')
        && !atom.starts_with('/')
        && !atom.ends_with('/')
        && !atom.contains("..")
        && atom.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'~' | b'^' | b'@' | b'-')
        })
}

fn is_safe_git_ref(git_ref: &str) -> bool {
    if git_ref.is_empty()
        || git_ref.len() > 260
        || git_ref.starts_with('-')
        || git_ref.contains("....")
    {
        return false;
    }
    if let Some((left, right)) = git_ref.split_once("...") {
        return is_safe_git_ref_atom(left) && is_safe_git_ref_atom(right);
    }
    if let Some((left, right)) = git_ref.split_once("..") {
        return is_safe_git_ref_atom(left) && is_safe_git_ref_atom(right);
    }
    is_safe_git_ref_atom(git_ref)
}

fn file_seeds(graph: &CodeGraph, fid: FileId, include_tests: bool) -> Vec<SymbolId> {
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

fn resolve_graph_seeds(graph: &CodeGraph, target: &str) -> Vec<SymbolId> {
    resolve_graph_seeds_filtered(graph, target, true)
}

fn resolve_graph_seeds_filtered(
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

fn resolve_seed_symbols(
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

fn collect_seed_candidates(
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

fn resolve_slice_symbols<'a>(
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

static WORKER_THREAD_LIMIT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Caps parallel walk and parse worker threads for background server processes (e.g., `fcg mcp`).
/// Must be called before the first `Engine::sync` to take effect on the parse pool.
pub fn limit_worker_threads(max_threads: usize) {
    let clamped = max_threads.max(1);
    let _ = WORKER_THREAD_LIMIT.compare_exchange(
        0,
        clamped,
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
    );
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(clamped)
        .build_global();
}

pub(crate) fn worker_thread_limit() -> Option<usize> {
    match WORKER_THREAD_LIMIT.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        n => Some(n),
    }
}

/// Runs `job` where the recursive extractors have room: walking a tree of the maximum depth
/// outgrows rayon's default 2 MiB worker stacks.
fn on_parse_threads<T: Send>(job: impl FnOnce() -> T + Send) -> T {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let mut builder = rayon::ThreadPoolBuilder::new().stack_size(PARSE_STACK_BYTES);
        if let Some(limit) = worker_thread_limit() {
            builder = builder.num_threads(limit);
        }
        builder.build().ok()
    });
    match pool {
        Some(pool) => pool.install(job),
        None => job(),
    }
}

fn git_changed_files(repo_root: &Path, git_ref: &str) -> Result<HashSet<String>, FcgError> {
    if !is_safe_git_ref(git_ref) {
        return Err(FcgError::InvalidInput(format!(
            "unsafe git ref rejected: {git_ref}"
        )));
    }
    let output = Command::new("git")
        .current_dir(repo_root)
        .args([
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--relative",
            git_ref,
            "--",
        ])
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(FcgError::InvalidInput(format!(
            "git diff failed for ref `{git_ref}`: {detail}"
        )));
    }
    let mut stdout = output.stdout;
    // A diff against the working tree never lists new files that are not staged yet.
    if !git_ref.contains("..") {
        let untracked = Command::new("git")
            .current_dir(repo_root)
            .args(["ls-files", "--others", "--exclude-standard", "-z"])
            .output()?;
        if untracked.status.success() {
            stdout.extend(untracked.stdout);
        }
    }
    Ok(stdout
        .split(|&b| b == 0)
        .filter(|raw| !raw.is_empty())
        .map(|raw| String::from_utf8_lossy(raw).replace('\\', "/"))
        .filter(|p| !p.is_empty())
        .collect())
}
