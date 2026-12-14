use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::ir::ParsedFile;
use crate::FcgError;

const BLOB_MAGIC: &[u8; 8] = b"FCGBLB02";
const MANIFEST_MAGIC: &[u8; 8] = b"FCGMNF02";
const MAX_INDEX_FILE_BYTES: u64 = 256 * 1024 * 1024;

pub type CachedBlob = (ParsedFile, Vec<u32>);
pub type CachedBlobMap = HashMap<[u8; 32], CachedBlob>;

pub const FLAG_AST_ELIGIBLE: u8 = 1 << 0;
pub const FLAG_BINARY: u8 = 1 << 1;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Generates a process- and thread-unique temp path in the same directory for atomic `rename()`.
pub fn unique_tmp_path(target: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = target
        .file_name()
        .map_or_else(|| "fcg".to_owned(), |n| n.to_string_lossy().into_owned());
    target.with_file_name(format!(".{name}.tmp.{pid}.{seq}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub mtime_ns: u64,
    pub size: u64,
    pub hash: [u8; 32],
    pub flags: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestData {
    pub git_head: Option<String>,
    pub entries: Vec<(String, ManifestEntry)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CasBlobRecord {
    size: u64,
    flags: u8,
    parsed: ParsedFile,
    trigrams: Vec<u32>,
}

pub struct NewCasBlob {
    pub hash: [u8; 32],
    pub size: u64,
    pub flags: u8,
    pub parsed: ParsedFile,
    pub trigrams: Vec<u32>,
}

/// Lock-free, multi-agent-safe Content-Addressed Storage sharded under `<common>/fcg/cas/<xx>/<hex>.blob`.
/// Uses `postcard` varint encoding (compact, zero-CVE, actively maintained) and atomic `rename()`.
pub struct CasStore {
    root: PathBuf,
}

impl CasStore {
    pub fn open(root: &Path) -> Result<Self, FcgError> {
        fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn blob_path(&self, hash: &[u8; 32]) -> PathBuf {
        let hex = hex_encode(hash);
        self.root.join(&hex[0..2]).join(format!("{hex}.blob"))
    }

    pub fn contains(&self, hash: &[u8; 32]) -> bool {
        self.blob_path(hash).is_file()
    }

    pub fn put_blobs(&self, blobs: &[NewCasBlob]) -> Result<(), FcgError> {
        if blobs.is_empty() {
            return Ok(());
        }
        blobs
            .par_iter()
            .try_for_each(|blob| -> Result<(), FcgError> {
                let final_path = self.blob_path(&blob.hash);
                if final_path.is_file() {
                    return Ok(());
                }
                if let Some(parent) = final_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let tmp_path = unique_tmp_path(&final_path);
                let rec = CasBlobRecord {
                    size: blob.size,
                    flags: blob.flags,
                    parsed: blob.parsed.clone(),
                    trigrams: blob.trigrams.clone(),
                };
                let encoded = postcard::to_allocvec(&rec)
                    .map_err(|e| FcgError::CorruptIndex(format!("cas encode: {e}")))?;
                {
                    let file = File::create(&tmp_path)?;
                    let mut w = BufWriter::new(file);
                    w.write_all(BLOB_MAGIC)?;
                    w.write_all(&encoded)?;
                    w.flush()?;
                }
                // On POSIX, rename over an existing identical CAS blob is atomic and lock-free.
                if let Err(err) = fs::rename(&tmp_path, &final_path) {
                    let _ = fs::remove_file(&tmp_path);
                    if !final_path.is_file() {
                        return Err(err.into());
                    }
                }
                Ok(())
            })
    }

    pub fn load_blobs(&self, hashes: &[[u8; 32]]) -> Result<CachedBlobMap, FcgError> {
        let mut unique: Vec<[u8; 32]> = hashes.to_vec();
        unique.sort_unstable();
        unique.dedup();

        let loaded: Vec<([u8; 32], Option<CachedBlob>)> = unique
            .par_iter()
            .map(|hash| {
                let path = self.blob_path(hash);
                let Ok(bytes) = read_bounded(&path) else {
                    return (*hash, None);
                };
                if bytes.len() < BLOB_MAGIC.len() || &bytes[..8] != BLOB_MAGIC {
                    return (*hash, None);
                }
                let Ok(rec) = postcard::from_bytes::<CasBlobRecord>(&bytes[8..]) else {
                    return (*hash, None);
                };
                (*hash, Some((rec.parsed, rec.trigrams)))
            })
            .collect();

        let mut out = HashMap::with_capacity(loaded.len());
        for (hash, opt) in loaded {
            if let Some(pair) = opt {
                out.insert(hash, pair);
            }
        }
        Ok(out)
    }

    pub fn stats(&self) -> (u64, u64) {
        let mut count = 0u64;
        let mut bytes = 0u64;
        let Ok(shards) = fs::read_dir(&self.root) else {
            return (0, 0);
        };
        for shard in shards.flatten() {
            let Ok(entries) = fs::read_dir(shard.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.ends_with(".blob"))
                {
                    count += 1;
                    if let Ok(meta) = entry.metadata() {
                        bytes += meta.len();
                    }
                }
            }
        }
        (count, bytes)
    }
}

/// Lock-free, atomically swapped per-worktree manifest (`manifest.bin`).
pub struct WorktreeManifest {
    path: PathBuf,
}

impl WorktreeManifest {
    pub fn open(path: &Path) -> Result<Self, FcgError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    pub fn load(&self) -> Result<ManifestData, FcgError> {
        if !self.path.is_file() {
            return Ok(ManifestData::default());
        }
        let bytes = read_bounded(&self.path)?;
        if bytes.len() < MANIFEST_MAGIC.len() || &bytes[..8] != MANIFEST_MAGIC {
            return Ok(ManifestData::default());
        }
        let data = postcard::from_bytes(&bytes[8..])
            .map_err(|e| FcgError::CorruptIndex(format!("manifest decode: {e}")))?;
        Ok(data)
    }

    pub fn save_atomic(&self, data: &ManifestData) -> Result<(), FcgError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = postcard::to_allocvec(data)
            .map_err(|e| FcgError::CorruptIndex(format!("manifest encode: {e}")))?;
        let tmp_path = unique_tmp_path(&self.path);
        {
            let file = File::create(&tmp_path)?;
            let mut w = BufWriter::new(file);
            w.write_all(MANIFEST_MAGIC)?;
            w.write_all(&encoded)?;
            w.flush()?;
        }
        fs::rename(&tmp_path, &self.path)?;
        Ok(())
    }
}

pub(crate) fn read_bounded(path: &Path) -> Result<Vec<u8>, FcgError> {
    let meta = fs::metadata(path)?;
    if meta.len() > MAX_INDEX_FILE_BYTES {
        return Err(FcgError::CorruptIndex(format!(
            "index file exceeds safety cap ({} bytes)",
            meta.len()
        )));
    }
    let mut file = File::open(path)?;
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

fn hex_encode(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
