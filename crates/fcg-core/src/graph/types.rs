use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::ids::{FileId, SymbolId};
use crate::ir::SymbolKind;

pub(crate) const GRAPH_MAGIC: &[u8; 8] = b"FCGCSR03";
pub(crate) const HEADER_LEN: usize = 96;
pub(crate) const FILE_REC_LEN: usize = 16;
pub(crate) const SYM_REC_LEN: usize = 44;
pub(crate) const NAME_IDX_LEN: usize = 12;
pub(crate) const EDGE_REC_LEN: usize = 12;
pub(crate) const MAX_HEURISTIC_TARGETS: usize = 8;
pub(crate) const MAX_HEURISTIC_CANDIDATES: usize = 128;
pub(crate) const MAX_IMPACT_VISITED: usize = 4_096;
pub(crate) const MAX_TRACE_VISITED: usize = 16_384;
pub(crate) const MAX_AFFECTED_VISITED: usize = 32_768;

pub(crate) type ReexportTarget = (FileId, Vec<(String, String)>, bool);
pub(crate) type ReexportMap = HashMap<FileId, Vec<ReexportTarget>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum EdgeKind {
    Contains = 0,
    Imports = 1,
    ImportsType = 2,
    Calls = 3,
    Inherits = 4,
    Implements = 5,
    References = 6,
    TestedBy = 7,
}

impl EdgeKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Contains,
            1 => Self::Imports,
            2 => Self::ImportsType,
            3 => Self::Calls,
            4 => Self::Inherits,
            5 => Self::Implements,
            6 => Self::References,
            7 => Self::TestedBy,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Contains => "CONTAINS",
            Self::Imports => "IMPORTS",
            Self::ImportsType => "IMPORTS_TYPE",
            Self::Calls => "CALLS",
            Self::Inherits => "INHERITS",
            Self::Implements => "IMPLEMENTS",
            Self::References => "REFERENCES",
            Self::TestedBy => "TESTED_BY",
        }
    }
}

pub const CONF_EXACT: u8 = 0;
pub const CONF_RESOLVED: u8 = 1;
pub const CONF_HEURISTIC: u8 = 2;

pub const EDGE_FLAG_IS_TEST: u16 = 1 << 0;
pub const EDGE_FLAG_LSP_VERIFIED: u16 = 1 << 1;

/// Why a call site was queued for `fcg enrich`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnrichSiteKind {
    Heuristic,
    Unresolved,
    Resolved,
}

/// Options controlling which call sites `Engine::enrich_call_sites` collects.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnrichSiteOptions {
    pub include_unresolved: bool,
    pub verify_resolved: bool,
}

/// Call site candidate eligible for lazy LSP edge verification (`fcg enrich`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeuristicCallSite {
    pub file_path: String,
    pub file_hash: [u8; 32],
    pub caller_symbol: String,
    pub callee_name: String,
    pub line: u32,
    pub candidate_count: usize,
    pub kind: EnrichSiteKind,
}

/// Compact 12-byte packed graph edge stored in CSR arrays.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PackedEdge {
    pub target: SymbolId,
    pub line: u32,
    pub kind: EdgeKind,
    pub confidence: u8,
    pub flags: u16,
}

#[derive(Debug, Clone, Copy)]
pub struct SymbolView<'a> {
    pub id: SymbolId,
    pub file_id: FileId,
    pub name: &'a str,
    pub parent: Option<&'a str>,
    pub kind: SymbolKind,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: &'a str,
    pub flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactDirection {
    Callers,
    Callees,
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactHit {
    pub hop: u8,
    pub score: f32,
    pub edge_kind: String,
    pub file_path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub symbol: String,
    pub signature: String,
    pub is_test: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphExportNode {
    pub id: SymbolId,
    pub name: String,
    pub parent: Option<String>,
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub signature: String,
    pub degree: usize,
    pub is_seed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphExportEdge {
    pub source: SymbolId,
    pub target: SymbolId,
    pub kind: String,
    pub confidence: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphExport {
    pub total_files: usize,
    pub total_symbols: usize,
    pub total_edges: usize,
    pub nodes: Vec<GraphExportNode>,
    pub edges: Vec<GraphExportEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceStep {
    pub sym_id: SymbolId,
    pub symbol: String,
    pub kind: String,
    pub file_path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
    pub edge_kind: Option<String>,
    pub confidence: Option<String>,
    pub call_line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TracePath {
    pub hops: usize,
    pub cost: u32,
    pub steps: Vec<TraceStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceResult {
    pub from: String,
    pub to: String,
    pub paths: Vec<TracePath>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AffectedTest {
    pub file_path: String,
    pub hop: u8,
    pub direct: bool,
    pub edge_kind: String,
    pub test_symbol: String,
    pub via_symbol: String,
    pub line_start: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AffectedTestsResult {
    pub changed_files: Vec<String>,
    pub direct: Vec<AffectedTest>,
    pub transitive: Vec<AffectedTest>,
    pub max_hops: u8,
    pub truncated: bool,
    pub input_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
}

pub(crate) struct BuildSymbol {
    pub(crate) id: SymbolId,
    pub(crate) file_id: FileId,
    pub(crate) name: String,
    pub(crate) parent: Option<String>,
    pub(crate) kind: SymbolKind,
    pub(crate) line_start: u32,
    pub(crate) line_end: u32,
    pub(crate) signature: String,
    pub(crate) flags: u8,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SectionLayout {
    pub(crate) num_files: u32,
    pub(crate) num_symbols: u32,
    pub(crate) num_fwd_edges: u32,
    pub(crate) num_rev_edges: u32,
    pub(crate) string_pool_off: usize,
    pub(crate) string_pool_len: usize,
    pub(crate) files_off: usize,
    pub(crate) symbols_off: usize,
    pub(crate) name_index_off: usize,
    pub(crate) fwd_offsets_off: usize,
    pub(crate) fwd_edges_off: usize,
    pub(crate) rev_offsets_off: usize,
    pub(crate) rev_edges_off: usize,
}
