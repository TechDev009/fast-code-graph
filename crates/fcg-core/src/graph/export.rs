use std::collections::{HashSet, VecDeque};

use crate::graph::types::{GraphExport, GraphExportEdge, GraphExportNode};
use crate::graph::CodeGraph;
use crate::ids::SymbolId;
use crate::ir::SymbolKind;

impl CodeGraph {
    /// Exports a bounded subgraph for visual exploration (`fcg ui`).
    /// When `seed_ids` is non-empty, runs a bidirectional BFS up to `max_hops`.
    /// Otherwise selects the top `max_nodes` highest-degree symbols in the repository.
    pub fn export_subgraph(
        &self,
        seed_ids: &[SymbolId],
        max_hops: u8,
        max_nodes: usize,
    ) -> GraphExport {
        let cap = max_nodes.clamp(10, 1_000);
        let seed_set: HashSet<SymbolId> = seed_ids.iter().copied().collect();
        let mut selected: Vec<SymbolId> = Vec::new();
        let mut selected_set: HashSet<SymbolId> = HashSet::new();

        if !seed_ids.is_empty() {
            let mut queue: VecDeque<(SymbolId, u8)> = VecDeque::new();
            for &sid in seed_ids {
                if selected.len() >= cap {
                    break;
                }
                if selected_set.insert(sid) {
                    selected.push(sid);
                    queue.push_back((sid, 0));
                }
            }
            while let Some((cur, hop)) = queue.pop_front() {
                if hop >= max_hops || selected.len() >= cap {
                    continue;
                }
                for use_rev in [true, false] {
                    let (start, end) = self.edge_range(cur, use_rev);
                    for edge_idx in start..end {
                        if selected.len() >= cap {
                            break;
                        }
                        if let Some(edge) = self.read_edge(edge_idx, use_rev) {
                            if selected_set.insert(edge.target) {
                                selected.push(edge.target);
                                queue.push_back((edge.target, hop + 1));
                            }
                        }
                    }
                }
            }
        } else {
            let mut ranked: Vec<(usize, SymbolId)> = Vec::new();
            for sym in self.symbols_iter() {
                if sym.kind == SymbolKind::File {
                    continue;
                }
                let (fs, fe) = self.edge_range(sym.id, false);
                let (rs, re) = self.edge_range(sym.id, true);
                let deg = fe.saturating_sub(fs) + re.saturating_sub(rs);
                if deg > 0 {
                    ranked.push((deg, sym.id));
                }
            }
            ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for (_, id) in ranked.into_iter().take(cap) {
                if selected_set.insert(id) {
                    selected.push(id);
                }
            }
            // Fallback for tiny repos with zero edges: include top symbols anyway.
            if selected.is_empty() {
                for sym in self.symbols_iter().take(cap) {
                    if selected_set.insert(sym.id) {
                        selected.push(sym.id);
                    }
                }
            }
        }

        let mut nodes = Vec::with_capacity(selected.len());
        let mut edges = Vec::new();

        for &id in &selected {
            let Some(sym) = self.symbol(id) else {
                continue;
            };
            let (fs, fe) = self.edge_range(id, false);
            let (rs, re) = self.edge_range(id, true);
            let degree = fe.saturating_sub(fs) + re.saturating_sub(rs);
            nodes.push(GraphExportNode {
                id: sym.id,
                name: sym.name.to_owned(),
                parent: sym.parent.map(str::to_owned),
                kind: sym.kind.as_str().to_owned(),
                file: self.file_path(sym.file_id).unwrap_or_default().to_owned(),
                line: sym.line_start,
                signature: sym.signature.to_owned(),
                degree,
                is_seed: seed_set.contains(&sym.id),
            });

            for edge_idx in fs..fe {
                if let Some(edge) = self.read_edge(edge_idx, false) {
                    if selected_set.contains(&edge.target) && edge.target != id {
                        edges.push(GraphExportEdge {
                            source: id,
                            target: edge.target,
                            kind: edge.kind.as_str().to_owned(),
                            confidence: edge.confidence,
                        });
                    }
                }
            }
        }

        GraphExport {
            total_files: self.file_count(),
            total_symbols: self.symbol_count(),
            total_edges: self.edge_count(),
            nodes,
            edges,
        }
    }
}
