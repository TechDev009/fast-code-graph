mod ambient;
mod build;
mod codec;
mod cpp_headers;
mod csharp;
mod dispatch;
mod export;
mod impact;
mod inherit;
mod kotlin;
mod lookup;
mod overlay;
mod producers;
mod python_stdlib;
pub(crate) mod resolve;
#[cfg(test)]
mod resolve_tests;
mod ruby;
mod trace;
mod trait_scope;
mod types;

use std::path::Path;

use crate::cas::{
    fnv1a_64_lower, map_readonly, read_u16_le, read_u32_le, read_u64_le, IndexBacking,
};
use crate::ids::{FileId, SymbolId};
use crate::ir::SymbolKind;
use crate::FcgError;

use self::codec::parse_and_validate_header;

pub(crate) use self::resolve::importers_of_missing;
pub use self::types::{
    AffectedTest, AffectedTestsResult, EdgeKind, EnrichSiteKind, EnrichSiteOptions, GraphExport,
    GraphExportEdge, GraphExportNode, HeuristicCallSite, ImpactDirection, ImpactHit, PackedEdge,
    SymbolView, TracePath, TraceResult, TraceStep, CONF_EXACT, CONF_HEURISTIC, CONF_RESOLVED,
    EDGE_FLAG_IS_TEST, EDGE_FLAG_LSP_VERIFIED,
};
use self::types::{SectionLayout, EDGE_REC_LEN, FILE_REC_LEN, NAME_IDX_LEN, SYM_REC_LEN};

/// Zero-copy `mmap`-backed Compressed Sparse Row (CSR) code graph (`FCGCSR03`).
/// Opening validates only the 96-byte header and section bounds (<0.1 ms, zero heap allocations).
#[derive(Debug)]
pub struct CodeGraph {
    pub(super) backing: IndexBacking,
    pub(super) layout: SectionLayout,
}

impl CodeGraph {
    pub fn file_count(&self) -> usize {
        self.layout.num_files as usize
    }

    pub fn symbol_count(&self) -> usize {
        self.layout.num_symbols as usize
    }

    pub fn edge_count(&self) -> usize {
        self.layout.num_fwd_edges as usize
    }

    pub fn file_path(&self, file_id: FileId) -> Option<&str> {
        if file_id.0 >= self.layout.num_files {
            return None;
        }
        let rec_off = self.layout.files_off + file_id.index() * FILE_REC_LEN;
        let path_off = read_u32_le(&self.backing, rec_off)?;
        let path_len = read_u32_le(&self.backing, rec_off + 4)?;
        self.pool_str(path_off, path_len)
    }

    /// Zero-allocation O(log N) lookup of a `FileId` by its repo-relative path.
    pub fn file_id_by_path(&self, target: &str) -> Option<FileId> {
        let mut lo = 0u32;
        let mut hi = self.layout.num_files;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let Some(p) = self.file_path(FileId(mid)) else {
                break;
            };
            match p.cmp(target) {
                std::cmp::Ordering::Equal => return Some(FileId(mid)),
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        // Defensive fallback for small synthetic test graphs built with unsorted paths.
        if self.layout.num_files <= 64 {
            for id in 0..self.layout.num_files {
                if self.file_path(FileId(id)) == Some(target) {
                    return Some(FileId(id));
                }
            }
        }
        None
    }

    pub fn file_root_sym(&self, file_id: FileId) -> Option<SymbolId> {
        if file_id.0 >= self.layout.num_files {
            return None;
        }
        let rec_off = self.layout.files_off + file_id.index() * FILE_REC_LEN;
        read_u32_le(&self.backing, rec_off + 8).map(SymbolId)
    }

    /// O(symbols_in_file) lookup using the contiguous per-file symbol layout in `FCGCSR03`.
    pub fn file_symbol_ids(&self, file_id: FileId) -> Vec<SymbolId> {
        let Some(SymbolId(start)) = self.file_root_sym(file_id) else {
            return Vec::new();
        };
        let end = if file_id.0.saturating_add(1) < self.layout.num_files {
            self.file_root_sym(FileId(file_id.0 + 1))
                .map_or(self.layout.num_symbols, |next| next.0)
        } else {
            self.layout.num_symbols
        }
        .min(self.layout.num_symbols);
        if start > end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity((end - start) as usize);
        for sym_id in (start..end).map(SymbolId) {
            if self.symbol(sym_id).is_some_and(|s| s.file_id == file_id) {
                out.push(sym_id);
            }
        }
        out
    }

    pub fn files_iter(&self) -> impl Iterator<Item = (FileId, &str)> + '_ {
        (0..self.layout.num_files)
            .map(FileId)
            .filter_map(|fid| Some((fid, self.file_path(fid)?)))
    }

    pub fn symbol(&self, sym_id: SymbolId) -> Option<SymbolView<'_>> {
        if sym_id.0 >= self.layout.num_symbols {
            return None;
        }
        let bytes: &[u8] = &self.backing;
        let off = self.layout.symbols_off + sym_id.index() * SYM_REC_LEN;
        let id = SymbolId(read_u32_le(bytes, off)?);
        let file_id = FileId(read_u32_le(bytes, off + 4)?);
        let line_start = read_u32_le(bytes, off + 8)?;
        let line_end = read_u32_le(bytes, off + 12)?;
        let name_off = read_u32_le(bytes, off + 16)?;
        let name_len = read_u32_le(bytes, off + 20)?;
        let parent_off = read_u32_le(bytes, off + 24)?;
        let parent_len = read_u32_le(bytes, off + 28)?;
        let sig_off = read_u32_le(bytes, off + 32)?;
        let sig_len = read_u32_le(bytes, off + 36)?;
        let kind = SymbolKind::from_u8(*bytes.get(off + 40)?)?;
        let flags = *bytes.get(off + 41)?;

        let name = self.pool_str(name_off, name_len)?;
        let parent = if parent_len > 0 {
            self.pool_str(parent_off, parent_len)
        } else {
            None
        };
        let signature = self.pool_str(sig_off, sig_len)?;

        Some(SymbolView {
            id,
            file_id,
            name,
            parent,
            kind,
            line_start,
            line_end,
            signature,
            flags,
        })
    }

    pub fn symbols_iter(&self) -> impl Iterator<Item = SymbolView<'_>> + '_ {
        (0..self.layout.num_symbols).filter_map(|id| self.symbol(SymbolId(id)))
    }

    /// O(log N) exact/case-insensitive symbol lookup using the sorted `name_index`.
    pub fn lookup_symbols_by_name_ci(&self, query: &str) -> Vec<SymbolView<'_>> {
        let count = self.layout.num_symbols as usize;
        if count == 0 || query.is_empty() {
            return Vec::new();
        }
        let target_hash = fnv1a_64_lower(query);
        let bytes: &[u8] = &self.backing;
        let base = self.layout.name_index_off;

        // Lower-bound binary search for `target_hash`.
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let h = read_u64_le(bytes, base + mid * NAME_IDX_LEN).unwrap_or(u64::MAX);
            if h < target_hash {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        let mut out = Vec::new();
        let mut idx = lo;
        while idx < count {
            let entry_off = base + idx * NAME_IDX_LEN;
            let Some(h) = read_u64_le(bytes, entry_off) else {
                break;
            };
            if h != target_hash {
                break;
            }
            if let Some(sym_id) = read_u32_le(bytes, entry_off + 8) {
                if let Some(sym) = self.symbol(SymbolId(sym_id)) {
                    if sym.kind != SymbolKind::File && sym.name.eq_ignore_ascii_case(query) {
                        out.push(sym);
                    }
                }
            }
            idx += 1;
        }
        out
    }

    pub(crate) fn pool_str(&self, rel_off: u32, len: u32) -> Option<&str> {
        let start = self.layout.string_pool_off.checked_add(rel_off as usize)?;
        let end = start.checked_add(len as usize)?;
        let pool_end = self
            .layout
            .string_pool_off
            .checked_add(self.layout.string_pool_len)?;
        if end > pool_end {
            return None;
        }
        std::str::from_utf8(self.backing.get(start..end)?).ok()
    }

    pub(crate) fn edge_range(&self, sym_id: SymbolId, use_rev: bool) -> (usize, usize) {
        if sym_id.0 >= self.layout.num_symbols {
            return (0, 0);
        }
        let offsets_base = if use_rev {
            self.layout.rev_offsets_off
        } else {
            self.layout.fwd_offsets_off
        };
        let max_edges = if use_rev {
            self.layout.num_rev_edges as usize
        } else {
            self.layout.num_fwd_edges as usize
        };
        let idx = sym_id.index();
        let start = read_u32_le(&self.backing, offsets_base + idx * 4).unwrap_or(0) as usize;
        let end = read_u32_le(&self.backing, offsets_base + (idx + 1) * 4).unwrap_or(0) as usize;
        if start <= end && end <= max_edges {
            (start, end)
        } else {
            (0, 0)
        }
    }

    pub(crate) fn read_edge(&self, edge_idx: usize, use_rev: bool) -> Option<PackedEdge> {
        let edges_base = if use_rev {
            self.layout.rev_edges_off
        } else {
            self.layout.fwd_edges_off
        };
        let off = edges_base + edge_idx * EDGE_REC_LEN;
        let bytes: &[u8] = &self.backing;
        let target = SymbolId(read_u32_le(bytes, off)?);
        let line = read_u32_le(bytes, off + 4)?;
        let kind = EdgeKind::from_u8(*bytes.get(off + 8)?)?;
        let confidence = *bytes.get(off + 9)?;
        let flags = read_u16_le(bytes, off + 10)?;
        Some(PackedEdge {
            target,
            line,
            kind,
            confidence,
            flags,
        })
    }

    /// Iterates over all outgoing forward edges from `sym_id` without allocating.
    pub fn outgoing_edges(&self, sym_id: SymbolId) -> impl Iterator<Item = PackedEdge> + '_ {
        let (start, end) = self.edge_range(sym_id, false);
        (start..end).filter_map(|idx| self.read_edge(idx, false))
    }

    /// Iterates over all incoming reverse edges into `sym_id` without allocating.
    pub fn incoming_edges(&self, sym_id: SymbolId) -> impl Iterator<Item = PackedEdge> + '_ {
        let (start, end) = self.edge_range(sym_id, true);
        (start..end).filter_map(|idx| self.read_edge(idx, true))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), FcgError> {
        crate::cas::write_atomic_bytes(path, &self.backing)
    }

    pub fn load(path: &Path) -> Result<Self, FcgError> {
        let backing = map_readonly(path)?;
        let layout = parse_and_validate_header(&backing)?;
        Ok(Self { backing, layout })
    }
}
