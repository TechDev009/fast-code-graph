//! Lock-free content-addressed semantic sidecar cache (`<common_dir>/cas-sem/`).
//!
//! Stores optional LSP-verified edges, intra-procedural function summaries, and normalized
//! AST clone fingerprints keyed by `blake3(namespace || file_content_hash)` so core `FCGBLB03`
//! and `FCGCSR03` binary layouts remain untouched and hot-path `mmap` reads pay zero overhead.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::cas::{hex_encode, purge_shards, write_magic_blob};
use crate::{open_regular_file, FcgError};

const SEM_MAGIC: &[u8; 8] = b"FCGSEM01";
const MAX_SEM_BLOB_BYTES: u64 = 16 * 1024 * 1024;

pub const NS_LSP_EDGES: &str = "lsp-edges-v1";
pub const NS_LSP_OVERRIDES: &str = "lsp-overrides-v1";
pub const NS_LSP_MISSES: &str = "lsp-misses-v1";
pub const NS_FUNC_SUMMARY: &str = "func-summary-v5";
pub const NS_AST_CLONES: &str = "ast-clones-v1";

/// Compiler-verified call edge target resolved via `fcg-lsp` (`textDocument/definition`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticEdgeRecord {
    pub line: u32,
    pub callee: String,
    pub target_rel_path: String,
    pub target_line: u32,
    /// Manifest hash of the target file when the edge was verified; a mismatch means `target_line` is stale.
    pub target_hash: [u8; 32],
}

/// Map from source repo-relative file path to its LSP-verified call edge records.
pub type EdgeOverlayMap = HashMap<String, Vec<SemanticEdgeRecord>>;

/// Cache key for a file's verified edges. The path is part of it because identical files in
/// different directories resolve their imports differently.
pub fn edges_key(rel_path: &str, file_hash: &[u8; 32]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(rel_path.as_bytes());
    hasher.update(&[0]);
    hasher.update(file_hash);
    *hasher.finalize().as_bytes()
}

/// Lock-free, multi-worktree-safe semantic sidecar store.
#[derive(Debug, Clone)]
pub struct SemCasStore {
    root: PathBuf,
}

impl SemCasStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn exists(&self) -> bool {
        self.root.is_dir()
    }

    fn entry_key(namespace: &str, file_hash: &[u8; 32]) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(namespace.as_bytes());
        hasher.update(&[0]);
        hasher.update(file_hash);
        *hasher.finalize().as_bytes()
    }

    fn entry_path(&self, key: &[u8; 32]) -> PathBuf {
        let hex = hex_encode(key);
        self.root.join(&hex[0..2]).join(format!("{hex}.sem"))
    }

    /// Reads a typed sidecar entry; returns `None` on miss or corruption (fail-closed self-healing).
    pub fn get<T: DeserializeOwned>(&self, namespace: &str, file_hash: &[u8; 32]) -> Option<T> {
        if !self.root.is_dir() {
            return None;
        }
        let path = self.entry_path(&Self::entry_key(namespace, file_hash));
        let bytes = read_bounded_sem(&path)?;
        if bytes.len() < SEM_MAGIC.len() || &bytes[..8] != SEM_MAGIC {
            return None;
        }
        postcard::from_bytes(&bytes[8..]).ok()
    }

    /// Atomically writes a typed sidecar entry via unique temp file + `fs::rename()`.
    pub fn put<T: Serialize>(
        &self,
        namespace: &str,
        file_hash: &[u8; 32],
        value: &T,
    ) -> Result<(), FcgError> {
        let key = Self::entry_key(namespace, file_hash);
        let final_path = self.entry_path(&key);
        let encoded = postcard::to_allocvec(value)
            .map_err(|e| FcgError::CorruptIndex(format!("sem_cas encode: {e}")))?;
        if encoded.len() as u64 + 8 > MAX_SEM_BLOB_BYTES {
            return Err(FcgError::InvalidInput(format!(
                "semantic cache entry exceeds {MAX_SEM_BLOB_BYTES} byte safety cap"
            )));
        }
        write_magic_blob(&final_path, SEM_MAGIC, &encoded)
    }

    /// Loads LSP-verified edge overlays for indexed files; O(1) no-op if `cas-sem/` does not exist.
    pub fn load_edge_overlays(&self, entries: &[(String, [u8; 32])]) -> EdgeOverlayMap {
        self.load_overlay_namespace(NS_LSP_EDGES, entries)
    }

    /// Loads opt-in LSP override overlays written by `fcg enrich --verify-resolved`.
    pub fn load_override_overlays(&self, entries: &[(String, [u8; 32])]) -> EdgeOverlayMap {
        self.load_overlay_namespace(NS_LSP_OVERRIDES, entries)
    }

    fn load_overlay_namespace(
        &self,
        namespace: &str,
        entries: &[(String, [u8; 32])],
    ) -> EdgeOverlayMap {
        if !self.root.is_dir() {
            return HashMap::new();
        }
        let current: HashMap<&str, &[u8; 32]> =
            entries.iter().map(|(p, h)| (p.as_str(), h)).collect();
        // One directory listing per shard replaces an open attempt per indexed file.
        let present = self.list_entry_names();
        if present.is_empty() {
            return HashMap::new();
        }
        let mut out = HashMap::new();
        for (rel_path, hash) in entries {
            let key = edges_key(rel_path, hash);
            let name = format!("{}.sem", hex_encode(&Self::entry_key(namespace, &key)));
            if !present.contains(&name) {
                continue;
            }
            if let Some(mut records) = self.get::<Vec<SemanticEdgeRecord>>(namespace, &key) {
                records.retain(|r| {
                    current
                        .get(r.target_rel_path.as_str())
                        .is_some_and(|h| **h == r.target_hash)
                });
                if !records.is_empty() {
                    out.insert(rel_path.clone(), records);
                }
            }
        }
        out
    }

    fn list_entry_names(&self) -> std::collections::HashSet<String> {
        let mut names = std::collections::HashSet::new();
        let Ok(shards) = fs::read_dir(&self.root) else {
            return names;
        };
        for shard in shards.flatten() {
            let Ok(files) = fs::read_dir(shard.path()) else {
                continue;
            };
            names.extend(
                files
                    .flatten()
                    .filter_map(|f| f.file_name().into_string().ok())
                    .filter(|n| n.ends_with(".sem")),
            );
        }
        names
    }

    /// Deletes only `.sem` shard files written by this store.
    pub fn purge(root: &Path) -> Result<(), FcgError> {
        if !root.is_dir() {
            return Ok(());
        }
        purge_shards(root, ".sem")
    }
}

fn read_bounded_sem(path: &Path) -> Option<Vec<u8>> {
    let file = open_regular_file(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > MAX_SEM_BLOB_BYTES {
        return None;
    }
    let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(MAX_SEM_BLOB_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_SEM_BLOB_BYTES {
        return None;
    }
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_and_recovers_from_corrupt_sem_blob() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SemCasStore::new(dir.path().join("cas-sem"));
        let hash = *blake3::hash(b"fn foo() {}").as_bytes();
        let rec = vec![SemanticEdgeRecord {
            line: 12,
            callee: "run".to_owned(),
            target_rel_path: "src/worker.rs".to_owned(),
            target_line: 4,
            target_hash: [7; 32],
        }];

        store.put(NS_LSP_EDGES, &hash, &rec).expect("put");
        let loaded: Vec<SemanticEdgeRecord> = store.get(NS_LSP_EDGES, &hash).expect("get");
        assert_eq!(loaded, rec);

        // Corrupt the blob and confirm fail-closed `None` (no panic).
        let key = SemCasStore::entry_key(NS_LSP_EDGES, &hash);
        fs::write(store.entry_path(&key), b"BADMAGIC1234").expect("corrupt");
        assert!(store
            .get::<Vec<SemanticEdgeRecord>>(NS_LSP_EDGES, &hash)
            .is_none());

        SemCasStore::purge(store.root()).expect("purge");
        assert!(!store.exists());
    }

    #[test]
    fn identical_files_do_not_share_verified_edges() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SemCasStore::new(dir.path().join("cas-sem"));
        let hash = [1; 32];
        let edge = SemanticEdgeRecord {
            line: 1,
            callee: "run".to_owned(),
            target_rel_path: "t.ts".to_owned(),
            target_line: 1,
            target_hash: [2; 32],
        };
        store
            .put(NS_LSP_EDGES, &edges_key("a/x.ts", &hash), &vec![edge])
            .expect("put");
        let overlays = store.load_edge_overlays(&[
            ("a/x.ts".to_owned(), hash),
            ("b/x.ts".to_owned(), hash),
            ("t.ts".to_owned(), [2; 32]),
        ]);
        assert_eq!(overlays.keys().collect::<Vec<_>>(), ["a/x.ts"]);
    }
}
