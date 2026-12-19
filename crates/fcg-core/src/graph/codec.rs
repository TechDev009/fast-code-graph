use crate::cas::{fnv1a_64_lower, read_u32_le, read_u64_le, IndexBacking};
use crate::graph::types::{
    BuildSymbol, PackedEdge, SectionLayout, EDGE_REC_LEN, FILE_REC_LEN, GRAPH_MAGIC, HEADER_LEN,
    NAME_IDX_LEN, SYM_REC_LEN,
};
use crate::graph::CodeGraph;
use crate::ids::SymbolId;
use crate::ir::Lang;
use crate::FcgError;

// fcg-allow(unjustifiedAllow): CSR binary codec writer takes separate parallel slab slices to avoid an extra wrapper allocation
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_fcgcsr03(
    files: &[String],
    file_langs: &[Lang],
    file_root_sym: &[SymbolId],
    symbols: &[BuildSymbol],
    fwd_offsets: &[u32],
    fwd_edges: &[PackedEdge],
    rev_offsets: &[u32],
    rev_edges: &[PackedEdge],
) -> CodeGraph {
    let mut string_pool: Vec<u8> = Vec::new();
    let mut intern = |s: &str| -> (u32, u32) {
        let off = u32::try_from(string_pool.len()).unwrap_or(u32::MAX);
        let len = u32::try_from(s.len()).unwrap_or(0);
        string_pool.extend_from_slice(s.as_bytes());
        (off, len)
    };

    let mut file_recs: Vec<(u32, u32, u32, u8)> = Vec::with_capacity(files.len());
    for (idx, path) in files.iter().enumerate() {
        let (poff, plen) = intern(path);
        let root_sym = file_root_sym.get(idx).map_or(0, |root| root.0);
        let lang = file_langs.get(idx).copied().unwrap_or(Lang::Text) as u8;
        file_recs.push((poff, plen, root_sym, lang));
    }

    struct EncSym {
        id: u32,
        file_id: u32,
        line_start: u32,
        line_end: u32,
        name_off: u32,
        name_len: u32,
        parent_off: u32,
        parent_len: u32,
        sig_off: u32,
        sig_len: u32,
        kind: u8,
        flags: u8,
    }

    let mut sym_recs: Vec<EncSym> = Vec::with_capacity(symbols.len());
    let mut name_index: Vec<(u64, SymbolId)> = Vec::with_capacity(symbols.len());

    for sym in symbols {
        let (name_off, name_len) = intern(&sym.name);
        let (parent_off, parent_len) = match sym.parent.as_deref() {
            Some(p) if !p.is_empty() => intern(p),
            _ => (0, 0),
        };
        let (sig_off, sig_len) = if sym.signature == sym.name {
            (name_off, name_len)
        } else {
            intern(&sym.signature)
        };
        sym_recs.push(EncSym {
            id: sym.id.0,
            file_id: sym.file_id.0,
            line_start: sym.line_start,
            line_end: sym.line_end,
            name_off,
            name_len,
            parent_off,
            parent_len,
            sig_off,
            sig_len,
            kind: sym.kind as u8,
            flags: sym.flags,
        });
        name_index.push((fnv1a_64_lower(&sym.name), sym.id));
    }
    name_index.sort_unstable();

    let num_files = u32::try_from(file_recs.len()).unwrap_or(u32::MAX);
    let num_symbols = u32::try_from(sym_recs.len()).unwrap_or(u32::MAX);
    let num_fwd_edges = u32::try_from(fwd_edges.len()).unwrap_or(u32::MAX);
    let num_rev_edges = u32::try_from(rev_edges.len()).unwrap_or(u32::MAX);

    let align8 = |n: usize| (n + 7) & !7;
    let string_pool_off = HEADER_LEN;
    let string_pool_len = string_pool.len();
    let files_off = align8(string_pool_off + string_pool_len);
    let symbols_off = align8(files_off + file_recs.len() * FILE_REC_LEN);
    let name_index_off = align8(symbols_off + sym_recs.len() * SYM_REC_LEN);
    let fwd_offsets_off = align8(name_index_off + name_index.len() * NAME_IDX_LEN);
    let fwd_edges_off = align8(fwd_offsets_off + (sym_recs.len() + 1) * 4);
    let rev_offsets_off = align8(fwd_edges_off + fwd_edges.len() * EDGE_REC_LEN);
    let rev_edges_off = align8(rev_offsets_off + (sym_recs.len() + 1) * 4);
    let total_len = rev_edges_off + rev_edges.len() * EDGE_REC_LEN;

    let mut buf = Vec::with_capacity(total_len);
    buf.extend_from_slice(GRAPH_MAGIC);
    buf.extend_from_slice(&num_files.to_le_bytes());
    buf.extend_from_slice(&num_symbols.to_le_bytes());
    buf.extend_from_slice(&num_fwd_edges.to_le_bytes());
    buf.extend_from_slice(&num_rev_edges.to_le_bytes());
    buf.extend_from_slice(&(string_pool_off as u64).to_le_bytes());
    buf.extend_from_slice(&(string_pool_len as u64).to_le_bytes());
    buf.extend_from_slice(&(files_off as u64).to_le_bytes());
    buf.extend_from_slice(&(symbols_off as u64).to_le_bytes());
    buf.extend_from_slice(&(name_index_off as u64).to_le_bytes());
    buf.extend_from_slice(&(fwd_offsets_off as u64).to_le_bytes());
    buf.extend_from_slice(&(fwd_edges_off as u64).to_le_bytes());
    buf.extend_from_slice(&(rev_offsets_off as u64).to_le_bytes());
    buf.extend_from_slice(&(rev_edges_off as u64).to_le_bytes());
    debug_assert_eq!(buf.len(), HEADER_LEN);

    buf.extend_from_slice(&string_pool);
    buf.resize(files_off, 0);
    for (poff, plen, root_sym, lang) in file_recs {
        buf.extend_from_slice(&poff.to_le_bytes());
        buf.extend_from_slice(&plen.to_le_bytes());
        buf.extend_from_slice(&root_sym.to_le_bytes());
        buf.push(lang);
        buf.extend_from_slice(&[0u8; 3]);
    }
    buf.resize(symbols_off, 0);
    for s in sym_recs {
        buf.extend_from_slice(&s.id.to_le_bytes());
        buf.extend_from_slice(&s.file_id.to_le_bytes());
        buf.extend_from_slice(&s.line_start.to_le_bytes());
        buf.extend_from_slice(&s.line_end.to_le_bytes());
        buf.extend_from_slice(&s.name_off.to_le_bytes());
        buf.extend_from_slice(&s.name_len.to_le_bytes());
        buf.extend_from_slice(&s.parent_off.to_le_bytes());
        buf.extend_from_slice(&s.parent_len.to_le_bytes());
        buf.extend_from_slice(&s.sig_off.to_le_bytes());
        buf.extend_from_slice(&s.sig_len.to_le_bytes());
        buf.push(s.kind);
        buf.push(s.flags);
        buf.extend_from_slice(&[0u8; 2]);
    }
    buf.resize(name_index_off, 0);
    for (h, sym_id) in name_index {
        buf.extend_from_slice(&h.to_le_bytes());
        buf.extend_from_slice(&sym_id.0.to_le_bytes());
    }
    buf.resize(fwd_offsets_off, 0);
    let encode_edges = |buf: &mut Vec<u8>, edges: &[PackedEdge]| {
        for e in edges {
            buf.extend_from_slice(&e.target.0.to_le_bytes());
            buf.extend_from_slice(&e.line.to_le_bytes());
            buf.push(e.kind as u8);
            buf.push(e.confidence);
            buf.extend_from_slice(&e.flags.to_le_bytes());
        }
    };
    for &o in fwd_offsets {
        buf.extend_from_slice(&o.to_le_bytes());
    }
    buf.resize(fwd_edges_off, 0);
    encode_edges(&mut buf, fwd_edges);
    buf.resize(rev_offsets_off, 0);
    for &o in rev_offsets {
        buf.extend_from_slice(&o.to_le_bytes());
    }
    buf.resize(rev_edges_off, 0);
    encode_edges(&mut buf, rev_edges);

    let layout = SectionLayout {
        num_files,
        num_symbols,
        num_fwd_edges,
        num_rev_edges,
        string_pool_off,
        string_pool_len,
        files_off,
        symbols_off,
        name_index_off,
        fwd_offsets_off,
        fwd_edges_off,
        rev_offsets_off,
        rev_edges_off,
    };

    CodeGraph {
        backing: IndexBacking::Owned(buf),
        layout,
    }
}

pub(crate) fn parse_and_validate_header(bytes: &[u8]) -> Result<SectionLayout, FcgError> {
    if bytes.len() < HEADER_LEN || &bytes[..8] != GRAPH_MAGIC {
        return Err(FcgError::CorruptIndex("invalid graph.csr magic".into()));
    }
    let u32_at = |off: usize| -> Result<u32, FcgError> {
        read_u32_le(bytes, off)
            .ok_or_else(|| FcgError::CorruptIndex("truncated graph header".into()))
    };
    let usize_at = |off: usize| -> Result<usize, FcgError> {
        let v = read_u64_le(bytes, off)
            .ok_or_else(|| FcgError::CorruptIndex("truncated graph header".into()))?;
        usize::try_from(v).map_err(|_| FcgError::CorruptIndex("graph offset overflow".into()))
    };

    let num_files = u32_at(8)?;
    let num_symbols = u32_at(12)?;
    let num_fwd_edges = u32_at(16)?;
    let num_rev_edges = u32_at(20)?;

    let string_pool_off = usize_at(24)?;
    let string_pool_len = usize_at(32)?;
    let files_off = usize_at(40)?;
    let symbols_off = usize_at(48)?;
    let name_index_off = usize_at(56)?;
    let fwd_offsets_off = usize_at(64)?;
    let fwd_edges_off = usize_at(72)?;
    let rev_offsets_off = usize_at(80)?;
    let rev_edges_off = usize_at(88)?;

    let check_section = |off: usize, count: usize, stride: usize| -> Result<(), FcgError> {
        let size = count
            .checked_mul(stride)
            .ok_or_else(|| FcgError::CorruptIndex("graph section size overflow".into()))?;
        let end = off
            .checked_add(size)
            .ok_or_else(|| FcgError::CorruptIndex("graph section end overflow".into()))?;
        if off < HEADER_LEN || end > bytes.len() {
            return Err(FcgError::CorruptIndex(
                "graph section exceeds file length".into(),
            ));
        }
        Ok(())
    };

    check_section(string_pool_off, string_pool_len, 1)?;
    check_section(files_off, num_files as usize, FILE_REC_LEN)?;
    check_section(symbols_off, num_symbols as usize, SYM_REC_LEN)?;
    check_section(name_index_off, num_symbols as usize, NAME_IDX_LEN)?;
    let off_count = (num_symbols as usize)
        .checked_add(1)
        .ok_or_else(|| FcgError::CorruptIndex("symbol count overflow".into()))?;
    check_section(fwd_offsets_off, off_count, 4)?;
    check_section(fwd_edges_off, num_fwd_edges as usize, EDGE_REC_LEN)?;
    check_section(rev_offsets_off, off_count, 4)?;
    check_section(rev_edges_off, num_rev_edges as usize, EDGE_REC_LEN)?;

    Ok(SectionLayout {
        num_files,
        num_symbols,
        num_fwd_edges,
        num_rev_edges,
        string_pool_off,
        string_pool_len,
        files_off,
        symbols_off,
        name_index_off,
        fwd_offsets_off,
        fwd_edges_off,
        rev_offsets_off,
        rev_edges_off,
    })
}

pub(crate) fn build_csr(
    num_nodes: usize,
    raw_edges: &[(SymbolId, PackedEdge)],
    reverse: bool,
) -> (Vec<u32>, Vec<PackedEdge>) {
    let mut buckets: Vec<Vec<PackedEdge>> = vec![Vec::new(); num_nodes];
    for &(src, edge) in raw_edges {
        if reverse {
            if let Some(b) = buckets.get_mut(edge.target.index()) {
                b.push(PackedEdge {
                    target: src,
                    line: edge.line,
                    kind: edge.kind,
                    confidence: edge.confidence,
                    flags: edge.flags,
                });
            }
        } else if let Some(b) = buckets.get_mut(src.index()) {
            b.push(edge);
        }
    }

    let mut offsets = Vec::with_capacity(num_nodes + 1);
    let mut flat = Vec::with_capacity(raw_edges.len());
    offsets.push(0u32);
    for mut bucket in buckets {
        bucket.sort_unstable_by_key(|e| (e.target, e.kind as u8, e.line));
        bucket.dedup_by_key(|e| (e.target, e.kind as u8));
        flat.extend(bucket);
        offsets.push(u32::try_from(flat.len()).unwrap_or(u32::MAX));
    }
    (offsets, flat)
}
