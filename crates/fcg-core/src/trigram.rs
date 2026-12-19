use std::collections::HashMap;
use std::path::Path;

use roaring::RoaringBitmap;

use crate::cas::{map_readonly, read_u32_le, IndexBacking};
use crate::ids::FileId;
use crate::FcgError;

const TRIGRAM_MAGIC: &[u8; 8] = b"FCGTRIG2";
const HEADER_LEN: usize = 16;
const DIR_ENTRY_LEN: usize = 12;
const MAX_TRIGRAMS_PER_FILE: usize = 65_536;

/// Extracts sorted, deduplicated ASCII-lowercased 3-byte trigrams from `bytes`.
pub fn extract_trigrams(bytes: &[u8]) -> Vec<u32> {
    if bytes.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(bytes.len().min(MAX_TRIGRAMS_PER_FILE));
    for win in bytes.windows(3) {
        let b0 = win[0].to_ascii_lowercase();
        let b1 = win[1].to_ascii_lowercase();
        let b2 = win[2].to_ascii_lowercase();
        // Skip pure whitespace trigrams to keep posting lists compact.
        if b0.is_ascii_whitespace() && b1.is_ascii_whitespace() && b2.is_ascii_whitespace() {
            continue;
        }
        let tri = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(tri);
        if out.len() >= MAX_TRIGRAMS_PER_FILE * 2 {
            out.sort_unstable();
            out.dedup();
            if out.len() >= MAX_TRIGRAMS_PER_FILE {
                out.truncate(MAX_TRIGRAMS_PER_FILE);
                return out;
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    if out.len() > MAX_TRIGRAMS_PER_FILE {
        out.truncate(MAX_TRIGRAMS_PER_FILE);
    }
    out
}

/// Zero-copy `mmap`-backed trigram inverted index (`FCGTRIG2`).
/// Opening validates only the 16-byte header and directory bounds; individual `RoaringBitmap`
/// posting lists are decoded lazily via binary search only for the trigrams in a query.
#[derive(Debug)]
pub struct TrigramIndex {
    backing: IndexBacking,
    total_files: u32,
    count: u32,
}

impl Default for TrigramIndex {
    fn default() -> Self {
        Self::build(&[])
    }
}

impl TrigramIndex {
    pub fn build(file_trigrams: &[(FileId, &[u32])]) -> Self {
        let mut postings: HashMap<u32, RoaringBitmap> = HashMap::new();
        let mut max_id = 0u32;
        for &(FileId(file_id), tris) in file_trigrams {
            max_id = max_id.max(file_id.saturating_add(1));
            for &tri in tris {
                postings.entry(tri).or_default().insert(file_id);
            }
        }

        let mut keys: Vec<u32> = postings.keys().copied().collect();
        keys.sort_unstable();
        let count = u32::try_from(keys.len()).unwrap_or(u32::MAX);
        let dir_bytes = keys.len().saturating_mul(DIR_ENTRY_LEN);
        let payload_base = HEADER_LEN.saturating_add(dir_bytes);

        let mut payloads: Vec<u8> = Vec::with_capacity(keys.len().saturating_mul(24));
        let mut dir: Vec<(u32, u32, u32)> = Vec::with_capacity(keys.len());
        let mut tmp_bm: Vec<u8> = Vec::new();

        for tri in keys {
            let bm = &postings[&tri];
            tmp_bm.clear();
            if bm.serialize_into(&mut tmp_bm).is_err() {
                continue;
            }
            let Ok(off) = u32::try_from(payload_base.saturating_add(payloads.len())) else {
                break;
            };
            let Ok(len) = u32::try_from(tmp_bm.len()) else {
                continue;
            };
            payloads.extend_from_slice(&tmp_bm);
            dir.push((tri, off, len));
        }

        let actual_count = u32::try_from(dir.len()).unwrap_or(count);
        let actual_payload_base = HEADER_LEN + dir.len() * DIR_ENTRY_LEN;
        let offset_delta = payload_base.saturating_sub(actual_payload_base);

        let mut buf = Vec::with_capacity(actual_payload_base + payloads.len());
        buf.extend_from_slice(TRIGRAM_MAGIC);
        buf.extend_from_slice(&max_id.to_le_bytes());
        buf.extend_from_slice(&actual_count.to_le_bytes());
        for (tri, off, len) in dir {
            let adj_off = off.saturating_sub(u32::try_from(offset_delta).unwrap_or(0));
            buf.extend_from_slice(&tri.to_le_bytes());
            buf.extend_from_slice(&adj_off.to_le_bytes());
            buf.extend_from_slice(&len.to_le_bytes());
        }
        buf.extend_from_slice(&payloads);

        Self {
            backing: IndexBacking::Owned(buf),
            total_files: max_id,
            count: actual_count,
        }
    }

    /// Returns candidate `FileId`s that contain every trigram in `query`.
    /// For queries shorter than 3 bytes, returns `None` to signal a direct scan fallback.
    pub fn query_candidates(&self, query: &str) -> Option<Vec<FileId>> {
        let tris = extract_trigrams(query.as_bytes());
        if tris.is_empty() {
            return None;
        }
        let mut bitmaps: Vec<RoaringBitmap> = Vec::with_capacity(tris.len());
        for tri in tris {
            let Some(bm) = self.lookup_bitmap(tri) else {
                return Some(Vec::new());
            };
            bitmaps.push(bm);
        }
        if bitmaps.is_empty() {
            return Some(Vec::new());
        }
        // Intersect smallest posting lists first for minimal work.
        bitmaps.sort_unstable_by_key(RoaringBitmap::len);
        let mut iter = bitmaps.into_iter();
        let mut acc = iter.next()?;
        for bm in iter {
            acc &= &bm;
            if acc.is_empty() {
                return Some(Vec::new());
            }
        }
        Some(acc.iter().map(FileId).collect())
    }

    fn lookup_bitmap(&self, target_tri: u32) -> Option<RoaringBitmap> {
        let bytes: &[u8] = &self.backing;
        let count = self.count as usize;
        if count == 0 {
            return None;
        }
        let dir_end = HEADER_LEN.checked_add(count.checked_mul(DIR_ENTRY_LEN)?)?;
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let entry_off = HEADER_LEN + mid * DIR_ENTRY_LEN;
            let tri = read_u32_le(bytes, entry_off)?;
            match tri.cmp(&target_tri) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let off = read_u32_le(bytes, entry_off + 4)? as usize;
                    let len = read_u32_le(bytes, entry_off + 8)? as usize;
                    let end = off.checked_add(len)?;
                    if off < dir_end || end > bytes.len() {
                        return None;
                    }
                    return RoaringBitmap::deserialize_from(&bytes[off..end]).ok();
                }
            }
        }
        None
    }

    pub fn trigram_count(&self) -> usize {
        self.count as usize
    }

    pub fn total_files(&self) -> u32 {
        self.total_files
    }

    /// Atomically writes `trigram.idx` via a temp file + `rename()`.
    pub fn save_atomic(&self, path: &Path) -> Result<(), FcgError> {
        crate::cas::write_atomic_bytes(path, &self.backing)
    }

    pub fn load(path: &Path) -> Result<Self, FcgError> {
        let backing = map_readonly(path)?;
        let bytes =
            crate::cas::load_checked_header(&backing, HEADER_LEN, TRIGRAM_MAGIC, "trigram.idx")?;
        let total_files = read_u32_le(bytes, 8)
            .ok_or_else(|| FcgError::CorruptIndex("truncated trigram header".into()))?;
        let count = read_u32_le(bytes, 12)
            .ok_or_else(|| FcgError::CorruptIndex("truncated trigram count".into()))?;
        let dir_end = (count as usize)
            .checked_mul(DIR_ENTRY_LEN)
            .and_then(|n| n.checked_add(HEADER_LEN))
            .ok_or_else(|| FcgError::CorruptIndex("trigram directory overflow".into()))?;
        if dir_end > bytes.len() {
            return Err(FcgError::CorruptIndex(
                "trigram directory exceeds file length".into(),
            ));
        }
        Ok(Self {
            backing,
            total_files,
            count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn trigram_index_roundtrips_and_intersects_candidates() {
        let f0 = extract_trigrams(b"fn compute_checksum() {}");
        let f1 = extract_trigrams(b"fn verify_signature() {}");
        let idx = TrigramIndex::build(&[
            (FileId::from_index(0), f0.as_slice()),
            (FileId::from_index(1), f1.as_slice()),
        ]);
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("trigram.idx");
        idx.save_atomic(&path).expect("save");

        let loaded = TrigramIndex::load(&path).expect("load");
        assert_eq!(loaded.total_files(), 2);
        let hits = loaded.query_candidates("checksum");
        assert_eq!(hits, Some(vec![FileId::from_index(0)]));
        assert_eq!(loaded.query_candidates("nonexistent_token"), Some(vec![]));
    }

    #[test]
    fn trigram_index_rejects_corrupt_magic() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("bad.idx");
        std::fs::write(&path, b"BADMAGIC12345678").expect("write");
        assert!(TrigramIndex::load(&path).is_err());
    }
}
