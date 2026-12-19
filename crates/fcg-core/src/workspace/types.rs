use serde::Serialize;

use crate::FindHit;

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceRepoStatus {
    pub name: String,
    pub path: String,
    pub files: usize,
    pub symbols: usize,
    pub edges: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceBridge {
    pub contract: String,
    pub repos: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceStatus {
    pub repos: Vec<WorkspaceRepoStatus>,
    pub bridges: Vec<WorkspaceBridge>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceSyncEntry {
    pub name: String,
    pub files_indexed: usize,
    pub symbols_indexed: usize,
    pub edges_indexed: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceSyncReport {
    pub repos: Vec<WorkspaceSyncEntry>,
    pub total_bridges: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceFindHit {
    pub repo: String,
    pub hit: FindHit,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceImpactItem {
    pub repo: String,
    pub path: String,
    pub name: String,
    pub edge_kind: String,
    pub line_start: u32,
    pub hop: u8,
    pub via_bridge: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceImpactResult {
    pub target: String,
    pub origin_repos: Vec<String>,
    pub crossed_bridges: Vec<String>,
    pub hits: Vec<WorkspaceImpactItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceTracePath {
    pub hops: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceTraceResult {
    pub from: String,
    pub to: String,
    pub paths: Vec<WorkspaceTracePath>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceAffectedRepo {
    pub repo: String,
    pub tests: Vec<String>,
    pub via_bridge: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceAffectedResult {
    pub target: String,
    pub repos: Vec<WorkspaceAffectedRepo>,
}
