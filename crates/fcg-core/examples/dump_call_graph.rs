//! Dumps symbols and call edges as TSV for `bench/call_graph_accuracy.py`.

use std::error::Error;
use std::path::Path;

use fcg_core::graph::{CodeGraph, EdgeKind};

fn main() -> Result<(), Box<dyn Error>> {
    let repo = std::env::args()
        .nth(1)
        .ok_or("usage: dump_call_graph <repo>")?;
    let engine = fcg_core::Engine::open(Path::new(&repo))?;
    // Sync rebuilds a missing graph; a resolver change alone would leave the old one in place.
    let csr = engine.paths().worktree_dir.join("graph.csr");
    if csr.is_file() {
        std::fs::remove_file(&csr)?;
    }
    engine.sync()?;
    let graph = CodeGraph::load(&csr)?;
    for (file_id, path) in graph.files_iter() {
        for id in graph.file_symbol_ids(file_id) {
            let Some(sym) = graph.symbol(id) else {
                continue;
            };
            println!(
                "S\t{}\t{path}\t{}\t{}\t{}\t{}",
                id.0,
                sym.name,
                sym.kind.as_str(),
                sym.line_start,
                sym.line_end
            );
            for edge in graph.outgoing_edges(id) {
                if matches!(edge.kind, EdgeKind::Calls | EdgeKind::TestedBy) {
                    println!(
                        "E\t{}\t{}\t{}\t{}",
                        id.0, edge.target.0, edge.line, edge.confidence
                    );
                }
            }
        }
    }
    Ok(())
}
