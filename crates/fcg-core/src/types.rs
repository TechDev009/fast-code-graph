use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::bm25::Bm25Index;
use crate::graph::{CodeGraph, ImpactHit};
use crate::trigram::TrigramIndex;

/// `FindHit::kind` of the trailing marker saying not every file was searched.
pub const FIND_TRUNCATED_KIND: &str = "truncated";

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
    /// Callers of the entry points.
    pub related: Vec<ImpactHit>,
    pub callees: Vec<ImpactHit>,
    pub hidden_tests: usize,
}

pub(crate) type Snapshot = (Arc<CodeGraph>, Arc<TrigramIndex>, Arc<Bm25Index>);

#[derive(Default)]
pub(crate) struct LoadedSnapshot {
    pub(crate) graph: Option<((u64, u64), Arc<CodeGraph>)>,
    pub(crate) trigrams: Option<((u64, u64), Arc<TrigramIndex>)>,
    pub(crate) bm25: Option<((u64, u64), Arc<Bm25Index>)>,
}
