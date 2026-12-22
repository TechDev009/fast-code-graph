mod explore;
mod graph_ops;
mod health;
mod missing;
mod outline;
pub(crate) mod search;
mod slice;
pub use slice::dedent_and_collapse_slice;
mod sync;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use crate::bm25::Bm25Index;
use crate::cas::{CasStore, WorktreeManifest, FLAG_BINARY};
use crate::config::{CompiledRules, FcgConfig};
use crate::error::FcgError;
use crate::fs_guard::file_stamp;
use crate::git_worktree::{detect_repo_root, resolve_storage_paths, StoragePaths};
use crate::graph::CodeGraph;
use crate::trigram::TrigramIndex;
use crate::types::{CleanStats, IndexStatus, LoadedSnapshot, Snapshot, SyncStats};

pub struct Engine {
    pub(crate) config: FcgConfig,
    pub(crate) rules: CompiledRules,
    pub(crate) paths: StoragePaths,
    pub(crate) cas: CasStore,
    pub(crate) manifest: WorktreeManifest,
    pub(crate) cache: RwLock<LoadedSnapshot>,
    pub(crate) last_verified: RwLock<Option<(Instant, Option<String>)>>,
    pub(crate) sync_lock: Mutex<()>,
    pub(crate) no_sync: bool,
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

    pub(crate) fn load_with_corrupt_recovery<T>(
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

    pub(crate) fn load_graph_no_fresh_check(&self) -> Result<Arc<CodeGraph>, FcgError> {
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

    pub(crate) fn load_trigrams_no_fresh_check(&self) -> Result<Arc<TrigramIndex>, FcgError> {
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

    pub(crate) fn load_bm25_no_fresh_check(&self) -> Result<Arc<Bm25Index>, FcgError> {
        self.load_cached_no_fresh(
            &self.paths.bm25_idx_path,
            |s| s.bm25.as_ref().map(|(st, b)| (*st, Arc::clone(b))),
            |s, st, b| s.bm25 = Some((st, b)),
            Bm25Index::load,
        )
    }

    pub(crate) fn load_snapshot_no_fresh_check(&self) -> Result<Snapshot, FcgError> {
        Ok((
            self.load_graph_no_fresh_check()?,
            self.load_trigrams_no_fresh_check()?,
            self.load_bm25_no_fresh_check()?,
        ))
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

    /// Returns a handle to the shared lock-free semantic sidecar CAS (`<common_dir>/cas-sem/`).
    pub fn sem_cas(&self) -> crate::sem_cas::SemCasStore {
        crate::sem_cas::SemCasStore::new(self.paths.sem_cas_dir.clone())
    }

    /// Forces `graph.csr` to rebuild on the next sync (e.g. after persisting new LSP edge overlays).
    pub fn force_rebuild_graph(&self) -> Result<SyncStats, FcgError> {
        if let Some(dir) = self.paths.manifest_path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(self.pending_marker(), b"")?;
        self.sync()
    }

    /// Manifest content hashes of indexed non-binary files, keyed by repo-relative path.
    pub fn indexed_file_hashes(
        &self,
    ) -> Result<std::collections::HashMap<String, [u8; 32]>, FcgError> {
        let manifest = self.manifest.load()?;
        Ok(manifest
            .entries
            .iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .map(|(p, e)| (p.clone(), e.hash))
            .collect())
    }

    /// Lists top heuristic call sites (`CONF_HEURISTIC`) ranked by candidate fan-out for `fcg enrich`.
    pub fn heuristic_call_sites(
        &self,
        target_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<crate::graph::HeuristicCallSite>, FcgError> {
        use std::collections::HashMap;
        let graph = self.load_graph()?;
        let manifest = self.manifest.load()?;
        let hash_by_path: HashMap<&str, [u8; 32]> = manifest
            .entries
            .iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .map(|(p, e)| (p.as_str(), e.hash))
            .collect();

        struct CallSiteAgg {
            caller_symbol: String,
            file_hash: [u8; 32],
            candidate_count: usize,
        }
        let mut grouped: HashMap<(String, u32, String), CallSiteAgg> = HashMap::new();
        for sym in graph.symbols_iter() {
            let Some(file_path) = graph.file_path(sym.file_id) else {
                continue;
            };
            if let Some(filter) = target_filter {
                if !file_path.contains(filter) && !sym.name.eq_ignore_ascii_case(filter) {
                    continue;
                }
            }
            let Some(&file_hash) = hash_by_path.get(file_path) else {
                continue;
            };
            for edge in graph.outgoing_edges(sym.id) {
                if edge.confidence != crate::graph::CONF_HEURISTIC
                    || !matches!(
                        edge.kind,
                        crate::graph::EdgeKind::Calls | crate::graph::EdgeKind::TestedBy
                    )
                {
                    continue;
                }
                let Some(callee_sym) = graph.symbol(edge.target) else {
                    continue;
                };
                let key = (file_path.to_owned(), edge.line, callee_sym.name.to_owned());
                grouped
                    .entry(key)
                    .and_modify(|entry| entry.candidate_count += 1)
                    .or_insert_with(|| CallSiteAgg {
                        caller_symbol: sym.name.to_owned(),
                        file_hash,
                        candidate_count: 1,
                    });
            }
        }

        let mut sites: Vec<crate::graph::HeuristicCallSite> = grouped
            .into_iter()
            .map(
                |((file_path, line, callee_name), agg)| crate::graph::HeuristicCallSite {
                    file_path,
                    file_hash: agg.file_hash,
                    caller_symbol: agg.caller_symbol,
                    callee_name,
                    line,
                    candidate_count: agg.candidate_count,
                },
            )
            .collect();
        sites.sort_by(|a, b| {
            b.candidate_count
                .cmp(&a.candidate_count)
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });
        sites.truncate(limit.clamp(1, 256));
        Ok(sites)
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
        if include_cas && self.paths.sem_cas_dir.is_dir() {
            crate::sem_cas::SemCasStore::purge(&self.paths.sem_cas_dir)?;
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
