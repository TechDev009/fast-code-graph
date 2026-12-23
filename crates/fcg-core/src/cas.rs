use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::ir::ParsedFile;
use crate::FcgError;

const BLOB_MAGIC: &[u8; 8] = b"FCGBLB05";

/// Creating small files from every core at once spends the time in directory locks: on 16 cores,
/// 8 writers index faster than 16 with under half the kernel time.
const MAX_WRITERS: usize = 8;
const MANIFEST_MAGIC: &[u8; 8] = b"FCGMNF07";
const MAX_INDEX_FILE_BYTES: u64 = 256 * 1024 * 1024;

pub type CachedBlob = (ParsedFile, Vec<u32>);
pub type CachedBlobMap = HashMap<[u8; 32], CachedBlob>;

pub const FLAG_AST_ELIGIBLE: u8 = 1 << 0;
pub const FLAG_BINARY: u8 = 1 << 1;
/// Could not be read last sync. Set with `FLAG_BINARY` so it stays out of the index.
pub const FLAG_UNREADABLE: u8 = 1 << 2;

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
    pub extractor: String,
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
        has_magic(&self.blob_path(hash), BLOB_MAGIC)
    }

    /// `contains` only checks the header, so a damaged blob must be dropped before rewriting it.
    pub fn remove(&self, hash: &[u8; 32]) {
        let _ = fs::remove_file(self.blob_path(hash));
    }

    pub fn put_blobs(&self, blobs: &[NewCasBlob]) -> Result<(), FcgError> {
        if blobs.is_empty() {
            return Ok(());
        }
        let write = |blob: &NewCasBlob| -> Result<(), FcgError> {
            let final_path = self.blob_path(&blob.hash);
            if has_magic(&final_path, BLOB_MAGIC) {
                return Ok(());
            }
            let rec = CasBlobRecord {
                size: blob.size,
                flags: blob.flags,
                parsed: blob.parsed.clone(),
                trigrams: blob.trigrams.clone(),
            };
            let encoded = postcard::to_allocvec(&rec)
                .map_err(|e| FcgError::CorruptIndex(format!("cas encode: {e}")))?;
            write_magic_blob(&final_path, BLOB_MAGIC, &encoded)
        };
        blobs
            .par_chunks(blobs.len().div_ceil(MAX_WRITERS))
            .try_for_each(|chunk| chunk.iter().try_for_each(write))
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

    /// Deletes only shard files this store writes, so a misplaced store cannot take other data.
    pub fn purge(root: &Path) -> Result<(), FcgError> {
        purge_shards(root, ".blob")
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

    pub(crate) fn is_current(&self) -> bool {
        has_magic(&self.path, MANIFEST_MAGIC)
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
        if let Err(err) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) enum IndexBacking {
    #[cfg(unix)]
    Mmap(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl std::ops::Deref for IndexBacking {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            #[cfg(unix)]
            Self::Mmap(m) => m,
            Self::Owned(v) => v,
        }
    }
}

pub(crate) fn load_checked_u32_header(
    path: &Path,
    header_len: usize,
    magic: &[u8; 8],
    label: &str,
) -> Result<(IndexBacking, u32, u32), FcgError> {
    let backing = map_readonly(path)?;
    let bytes = load_checked_header(&backing, header_len, magic, label)?;
    let field0 = read_u32_le(bytes, 8)
        .ok_or_else(|| FcgError::CorruptIndex(format!("truncated {label} header")))?;
    let field1 = read_u32_le(bytes, 12)
        .ok_or_else(|| FcgError::CorruptIndex(format!("truncated {label} header")))?;
    Ok((backing, field0, field1))
}

pub(crate) fn load_checked_header<'a>(
    backing: &'a IndexBacking,
    header_len: usize,
    magic: &[u8; 8],
    label: &str,
) -> Result<&'a [u8], FcgError> {
    let bytes: &[u8] = backing;
    if bytes.len() < header_len.max(8) || &bytes[..8] != magic {
        return Err(FcgError::CorruptIndex(format!("invalid {label} magic")));
    }
    Ok(bytes)
}

pub(crate) fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), FcgError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = unique_tmp_path(path);
    {
        let file = File::create(&tmp_path)?;
        let mut w = BufWriter::new(file);
        w.write_all(bytes)?;
        w.flush()?;
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

fn open_checked_regular_file(path: &Path) -> Result<(File, u64), FcgError> {
    let file = crate::open_regular_file(path)?;
    let len = file.metadata()?.len();
    if len > MAX_INDEX_FILE_BYTES {
        return Err(FcgError::CorruptIndex(format!(
            "index file exceeds safety cap ({len} bytes)"
        )));
    }
    Ok((file, len))
}

/// Maps an immutable, atomically swapped index file read-only on Unix, falling back to a
/// bounded heap read on non-Unix platforms (Windows) where renaming over open mappings can fail.
pub(crate) fn map_readonly(path: &Path) -> Result<IndexBacking, FcgError> {
    let (file, len) = open_checked_regular_file(path)?;
    if len == 0 {
        return Ok(IndexBacking::Owned(Vec::new()));
    }
    #[cfg(unix)]
    {
        // SAFETY: All fcg index files are written to a unique temp path and swapped into place
        // via atomic `fs::rename()`. Existing files are never mutated or truncated in place, so
        // concurrent readers holding an `Mmap` continue reading the unlinked inode safely.
        let mmap = unsafe { memmap2::MmapOptions::new().map(&file)? };
        Ok(IndexBacking::Mmap(mmap))
    }
    #[cfg(not(unix))]
    {
        drop(file);
        Ok(IndexBacking::Owned(read_bounded(path)?))
    }
}

pub(crate) fn read_bounded(path: &Path) -> Result<Vec<u8>, FcgError> {
    let (file, len) = open_checked_regular_file(path)?;
    let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(MAX_INDEX_FILE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_INDEX_FILE_BYTES {
        return Err(FcgError::CorruptIndex(format!(
            "index file exceeded safety cap while reading ({} bytes)",
            buf.len()
        )));
    }
    Ok(buf)
}

#[inline]
pub(crate) fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

#[inline]
pub(crate) fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

#[inline]
pub(crate) fn read_u64_le(bytes: &[u8], off: usize) -> Option<u64> {
    let slice: [u8; 8] = bytes.get(off..off.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_le_bytes(slice))
}

#[inline]
pub(crate) fn fnv1a_64_lower(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn has_magic(path: &Path, magic: &[u8; 8]) -> bool {
    let Ok(mut file) = crate::open_regular_file(path) else {
        return false;
    };
    let mut header = [0u8; 8];
    file.read_exact(&mut header).is_ok() && &header == magic
}

/// Writes `magic || encoded` to a unique temp file and renames it into place. A losing racer is fine
/// because entries are content-addressed: the winner already stored identical bytes.
pub(crate) fn write_magic_blob(
    final_path: &Path,
    magic: &[u8; 8],
    encoded: &[u8],
) -> Result<(), FcgError> {
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = unique_tmp_path(final_path);
    {
        let file = File::create(&tmp_path)?;
        let mut w = BufWriter::new(file);
        w.write_all(magic)?;
        w.write_all(encoded)?;
        w.flush()?;
    }
    if let Err(err) = fs::rename(&tmp_path, final_path) {
        let _ = fs::remove_file(&tmp_path);
        if !final_path.is_file() {
            return Err(err.into());
        }
    }
    Ok(())
}

/// Deletes only `<2-hex-shard>/*<ext>` files under `root`, so a misplaced store cannot take other data.
pub(crate) fn purge_shards(root: &Path, ext: &str) -> Result<(), FcgError> {
    for shard in fs::read_dir(root)?.flatten() {
        let name = shard.file_name();
        let is_shard = name
            .to_str()
            .is_some_and(|n| n.len() == 2 && n.bytes().all(|b| b.is_ascii_hexdigit()));
        if !is_shard || !shard.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for entry in fs::read_dir(shard.path())?.flatten() {
            if entry.file_name().to_str().is_some_and(|n| n.contains(ext)) {
                fs::remove_file(entry.path())?;
            }
        }
        let _ = fs::remove_dir(shard.path());
    }
    let _ = fs::remove_dir(root);
    Ok(())
}

pub(crate) fn hex_encode(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
