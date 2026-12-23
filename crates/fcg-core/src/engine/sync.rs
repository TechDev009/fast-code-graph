use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rayon::prelude::*;

use crate::bm25::Bm25Index;
use crate::cas::{
    self, ManifestData, ManifestEntry, NewCasBlob, FLAG_AST_ELIGIBLE, FLAG_BINARY, FLAG_UNREADABLE,
};
use crate::error::FcgError;
use crate::fs_guard::{file_stamp, read_bounded_bytes};
use crate::git_worktree::read_git_head;
use crate::graph::CodeGraph;
use crate::ids::{FileId, SymbolId};
use crate::ir::{ParsedFile, SymbolKind};
use crate::threads::on_parse_threads;
use crate::trigram::{extract_trigrams, TrigramIndex};
use crate::types::SyncStats;
use crate::walker::{is_likely_binary, walk_repository, WalkedFile};

use super::Engine;

const EXTRACTOR_ID: &str = env!("FCG_EXTRACTOR_ID");
const FRESHNESS_TTL: Duration = Duration::from_secs(2);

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
        new_blob: Option<Box<NewCasBlob>>,
    },
}

impl Engine {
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
    pub(super) fn pending_marker(&self) -> PathBuf {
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
            parsed: crate::isolate::extract(rel_path, bytes, flags & FLAG_AST_ELIGIBLE != 0),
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
                        Box::new(Self::parse_blob(
                            &file.rel_path,
                            hash,
                            ast_flag,
                            file.size,
                            &bytes,
                        ))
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
                            new_blobs.push(*blob);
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

            let mut file_hashes: Vec<(String, [u8; 32])> =
                Vec::with_capacity(indexed_non_binary.len());
            for (rel_path, entry) in indexed_non_binary.iter().map(|e| (&e.0, &e.1)) {
                if let Some((pf, tris)) = blobs.get(&entry.hash) {
                    let idx = parsed_files.len();
                    parsed_files.push((rel_path.clone(), pf.clone()));
                    file_tris.push((FileId::from_index(idx), tris.clone()));
                    file_hashes.push((rel_path.clone(), entry.hash));
                }
            }

            let sem_cas = crate::sem_cas::SemCasStore::new(self.paths.sem_cas_dir.clone());
            let edge_overlays = sem_cas.load_edge_overlays(&file_hashes);
            let override_overlays = sem_cas.load_override_overlays(&file_hashes);
            let hash_map: HashMap<&str, [u8; 32]> =
                file_hashes.iter().map(|(p, h)| (p.as_str(), *h)).collect();
            let graph = CodeGraph::build_with_overlays(
                &self.paths.repo_root,
                &parsed_files,
                &edge_overlays,
                &override_overlays,
                &hash_map,
            );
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
}
