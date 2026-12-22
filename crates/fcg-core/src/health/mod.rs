//! Repository health analyses over the code graph.

mod boundaries;
mod communities;
mod cycles;
mod dead;

pub use boundaries::{
    check_boundaries, check_planned_edges, format_boundaries_text, format_edge_check_text,
    BoundaryCheckResult, BoundaryViolation, EdgeCheckItem, EdgeCheckResult,
};
pub use communities::{
    find_communities, format_communities_text, CommunitiesResult, CommunityCluster,
};
pub(crate) use cycles::build_import_adjacency;
pub use cycles::{find_import_cycles, format_cycles_text, CyclesResult, ImportCycle};
pub use dead::{find_dead_symbols, format_dead_text, DeadCodeResult, DeadSymbol};
