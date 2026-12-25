pub mod analyze;
pub mod api_diff;
pub mod bm25;
pub use fcg_primitives::budget;
pub mod cas;
pub mod clones;
pub mod config;
pub mod conflicts;
pub mod design;
pub mod diff_slice;
pub mod edit;
pub mod extract;
pub mod git_worktree;
pub mod graph;
pub mod health;
pub mod hotspots;
pub mod ids;
pub mod ir;
pub mod isolate;
pub mod mermaid;
#[cfg(feature = "neural")]
pub mod neural;
pub mod overlap;
pub mod refs;
pub mod resolve;
pub mod review;
pub mod scip;
pub mod sem_cas;
pub mod stats;
pub mod struct_query;
pub mod trigram;
pub mod walker;
pub mod workspace;

mod ast_scan;
mod engine;
mod error;
mod fs_guard;
mod git;
mod returns;
mod seeds;
mod threads;
mod types;

pub use engine::mentions::Mention;
pub(crate) use engine::search::is_test_path;
pub use engine::{dedent_and_collapse_slice, Engine};
pub use error::FcgError;
pub(crate) use fcg_primitives::open_regular_file;
pub(crate) use fs_guard::{
    is_safe_rel_path, read_bounded_bytes, read_confined_text, scan_in_order,
};
pub(crate) use git::{git_command, is_safe_git_ref, output_capped};
pub(crate) use seeds::resolve_slice_symbols;
pub use threads::limit_worker_threads;
pub(crate) use threads::worker_thread_limit;
pub use types::{
    CleanStats, ExploreEntry, ExploreResult, FindHit, FindKind, FindOptions, IndexStatus,
    OutlineEntry, SliceEntry, SyncStats, FIND_TRUNCATED_KIND,
};
