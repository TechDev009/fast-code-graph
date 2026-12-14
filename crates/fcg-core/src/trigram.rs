use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use roaring::RoaringBitmap;

use crate::FcgError;

const TRIGRAM_MAGIC: &[u8; 8] = b"FCGTRIG1";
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

#[derive(Debug, Default)]
pub struct TrigramIndex {
    postings: HashMap<u32, RoaringBitmap>,
    total_files: u32,
}

impl TrigramIndex {
    pub fn build(file_trigrams: &[(u32, &[u32])]) -> Self {
        let mut postings: HashMap<u32, RoaringBitmap> = HashMap::new();
        let mut max_id = 0u32;
        for &(file_id, tris) in file_trigrams {
            max_id = max_id.max(file_id + 1);
            for &tri in tris {
                postings.entry(tri).or_default().insert(file_id);
            }
        }
        Self {
            postings,
            total_files: max_id,
        }
    }

    /// Returns candidate `FileId`s that contain every trigram in `query`.
    /// For queries shorter than 3 bytes, returns `None` to signal a direct scan fallback.
    pub fn query_candidates(&self, query: &str) -> Option<Vec<u32>> {
        let tris = extract_trigrams(query.as_bytes());
        if tris.is_empty() {
            return None;
        }
        let mut bitmaps: Vec<&RoaringBitmap> = Vec::with_capacity(tris.len());
        for tri in tris {
            let Some(bm) = self.postings.get(&tri) else {
                return Some(Vec::new());
            };
            bitmaps.push(bm);
        }
        // Intersect smallest posting lists first for minimal work.
        bitmaps.sort_unstable_by_key(|bm| bm.len());
        let mut acc = bitmaps[0].clone();
        for bm in &bitmaps[1..] {
            acc &= *bm;
            if acc.is_empty() {
                return Some(Vec::new());
            }
        }
        Some(acc.iter().collect())
    }

    pub fn trigram_count(&self) -> usize {
        self.postings.len()
    }

    pub fn total_files(&self) -> u32 {
        self.total_files
    }

    /// Atomically writes `trigram.idx` via a temp file + `rename()`.
    pub fn save_atomic(&self, path: &Path) -> Result<(), FcgError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = crate::cas::unique_tmp_path(path);
        {
            let file = File::create(&tmp_path)?;
            let mut w = BufWriter::new(file);
            w.write_all(TRIGRAM_MAGIC)?;
            w.write_all(&self.total_files.to_le_bytes())?;
            let count = u32::try_from(self.postings.len()).unwrap_or(u32::MAX);
            w.write_all(&count.to_le_bytes())?;

            let mut keys: Vec<u32> = self.postings.keys().copied().collect();
            keys.sort_unstable();
            let mut buf = Vec::new();
            for tri in keys {
                let bm = &self.postings[&tri];
                buf.clear();
                bm.serialize_into(&mut buf)?;
                w.write_all(&tri.to_le_bytes())?;
                let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
                w.write_all(&len.to_le_bytes())?;
                w.write_all(&buf)?;
            }
            w.flush()?;
        }
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, FcgError> {
        let file = File::open(path)?;
        let mut r = BufReader::new(file);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != TRIGRAM_MAGIC {
            return Err(FcgError::CorruptIndex("invalid trigram.idx magic".into()));
        }
        let mut u32_buf = [0u8; 4];
        r.read_exact(&mut u32_buf)?;
        let total_files = u32::from_le_bytes(u32_buf);
        r.read_exact(&mut u32_buf)?;
        let count = u32::from_le_bytes(u32_buf) as usize;

        let mut postings = HashMap::with_capacity(count);
        let mut raw = Vec::new();
        for _ in 0..count {
            r.read_exact(&mut u32_buf)?;
            let tri = u32::from_le_bytes(u32_buf);
            r.read_exact(&mut u32_buf)?;
            let len = u32::from_le_bytes(u32_buf) as usize;
            raw.resize(len, 0);
            r.read_exact(&mut raw)?;
            let bm = RoaringBitmap::deserialize_from(&raw[..])?;
            postings.insert(tri, bm);
        }
        Ok(Self {
            postings,
            total_files,
        })
    }
}
