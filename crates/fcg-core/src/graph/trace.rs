use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::graph::types::{
    EdgeKind, PackedEdge, TracePath, TraceStep, CONF_EXACT, CONF_RESOLVED, EDGE_FLAG_IS_TEST,
    MAX_TRACE_VISITED,
};
use crate::graph::CodeGraph;
use crate::ids::SymbolId;
use crate::ir::SYM_FLAG_IS_TEST;

impl CodeGraph {
    /// Confidence-weighted Dijkstra path search from `from_ids` to `to_ids`, returning the
    /// shortest execution path plus up to `max_paths - 1` distinct alternative paths.
    pub fn trace_paths(
        &self,
        from_ids: &[SymbolId],
        to_ids: &[SymbolId],
        max_hops: u8,
        max_paths: usize,
        include_tests: bool,
    ) -> Vec<TracePath> {
        if from_ids.is_empty() || to_ids.is_empty() {
            return Vec::new();
        }
        let hop_cap = max_hops.clamp(1, 12);
        let path_cap = max_paths.clamp(1, 5);
        let to_set: HashSet<SymbolId> = to_ids.iter().copied().collect();

        let mut results: Vec<TracePath> = Vec::new();
        let mut seen_node_seqs: HashSet<Vec<SymbolId>> = HashSet::new();
        let mut blocked_edges: HashSet<(SymbolId, SymbolId)> = HashSet::new();
        let mut penalized_nodes: HashSet<SymbolId> = HashSet::new();

        for attempt in 0..(path_cap * 3) {
            if results.len() >= path_cap {
                break;
            }
            let Some(path_nodes) = self.dijkstra_shortest(
                from_ids,
                &to_set,
                hop_cap,
                include_tests,
                &blocked_edges,
                &penalized_nodes,
            ) else {
                break;
            };

            let seq: Vec<SymbolId> = path_nodes.iter().map(|(id, _)| *id).collect();
            if seen_node_seqs.insert(seq.clone()) {
                if let Some(trace_path) = self.materialize_trace_path(&path_nodes) {
                    results.push(trace_path);
                }
            }

            if seq.len() >= 2 {
                let block_idx = if seq.len() > 2 {
                    (attempt % (seq.len() - 1)).min(seq.len() - 2)
                } else {
                    0
                };
                blocked_edges.insert((seq[block_idx], seq[block_idx + 1]));
                for &mid in &seq[1..seq.len() - 1] {
                    penalized_nodes.insert(mid);
                }
            } else {
                break;
            }
        }

        results.sort_by(|a, b| a.cost.cmp(&b.cost).then_with(|| a.hops.cmp(&b.hops)));
        results
    }

    fn dijkstra_shortest(
        &self,
        from_ids: &[SymbolId],
        to_set: &HashSet<SymbolId>,
        max_hops: u8,
        include_tests: bool,
        blocked_edges: &HashSet<(SymbolId, SymbolId)>,
        penalized_nodes: &HashSet<SymbolId>,
    ) -> Option<Vec<(SymbolId, Option<PackedEdge>)>> {
        let mut heap: BinaryHeap<Reverse<(u32, u8, SymbolId)>> = BinaryHeap::new();
        let mut best_cost: HashMap<SymbolId, u32> = HashMap::new();
        let mut parent: HashMap<SymbolId, (SymbolId, PackedEdge)> = HashMap::new();
        let mut expanded = 0usize;

        for &sid in from_ids {
            if best_cost.insert(sid, 0).is_none() {
                heap.push(Reverse((0, 0, sid)));
            }
        }

        let mut found_target: Option<SymbolId> = None;
        while let Some(Reverse((cost, hops, cur))) = heap.pop() {
            if cost > best_cost.get(&cur).copied().unwrap_or(u32::MAX) {
                continue;
            }
            if hops > 0 && to_set.contains(&cur) {
                found_target = Some(cur);
                break;
            }
            if hops >= max_hops {
                continue;
            }
            expanded += 1;
            if expanded > MAX_TRACE_VISITED {
                break;
            }

            let (start, end) = self.edge_range(cur, false);
            for edge_idx in start..end {
                let Some(edge) = self.read_edge(edge_idx, false) else {
                    continue;
                };
                if edge.target == cur || blocked_edges.contains(&(cur, edge.target)) {
                    continue;
                }
                let target_sym = self.symbol(edge.target);
                let is_test = (edge.flags & EDGE_FLAG_IS_TEST) != 0
                    || edge.kind == EdgeKind::TestedBy
                    || target_sym.is_some_and(|s| (s.flags & SYM_FLAG_IS_TEST) != 0);
                if is_test && !include_tests && !to_set.contains(&edge.target) {
                    continue;
                }

                let weight = edge_trace_weight(edge);
                let pen_w: u32 =
                    if penalized_nodes.contains(&edge.target) && !to_set.contains(&edge.target) {
                        12
                    } else {
                        0
                    };
                let next_cost = cost.saturating_add(weight).saturating_add(pen_w);
                let prev_best = best_cost.get(&edge.target).copied().unwrap_or(u32::MAX);
                if next_cost < prev_best {
                    best_cost.insert(edge.target, next_cost);
                    parent.insert(edge.target, (cur, edge));
                    heap.push(Reverse((next_cost, hops + 1, edge.target)));
                }
            }
        }

        let target = found_target?;
        let mut rev_path: Vec<(SymbolId, Option<PackedEdge>)> = Vec::new();
        let mut cur = target;
        let mut guard = 0usize;
        while guard <= usize::from(max_hops) + 1 {
            guard += 1;
            if let Some(&(prev, edge)) = parent.get(&cur) {
                rev_path.push((cur, Some(edge)));
                cur = prev;
            } else {
                rev_path.push((cur, None));
                break;
            }
        }
        rev_path.reverse();
        Some(rev_path)
    }

    fn materialize_trace_path(&self, raw: &[(SymbolId, Option<PackedEdge>)]) -> Option<TracePath> {
        if raw.len() < 2 {
            return None;
        }
        let mut steps = Vec::with_capacity(raw.len());
        let mut total_cost = 0u32;
        for &(sym_id, edge_opt) in raw {
            let sym = self.symbol(sym_id)?;
            let file_path = self.file_path(sym.file_id).unwrap_or_default().to_owned();
            let (edge_kind, confidence, call_line) = if let Some(edge) = edge_opt {
                total_cost = total_cost.saturating_add(edge_trace_weight(edge));
                let conf_str = match edge.confidence {
                    CONF_EXACT => "exact",
                    CONF_RESOLVED => "resolved",
                    _ => "heuristic",
                };
                (
                    Some(edge.kind.as_str().to_owned()),
                    Some(conf_str.to_owned()),
                    (edge.line > 0).then_some(edge.line),
                )
            } else {
                (None, None, None)
            };
            steps.push(TraceStep {
                sym_id,
                symbol: sym.name.to_owned(),
                kind: sym.kind.as_str().to_owned(),
                file_path,
                line_start: sym.line_start,
                line_end: sym.line_end,
                signature: sym.signature.to_owned(),
                edge_kind,
                confidence,
                call_line,
            });
        }
        Some(TracePath {
            hops: steps.len().saturating_sub(1),
            cost: total_cost,
            steps,
        })
    }
}

fn edge_trace_weight(edge: PackedEdge) -> u32 {
    let base_w: u32 = match edge.confidence {
        CONF_EXACT => 10,
        CONF_RESOLVED => 14,
        _ => 24,
    };
    let kind_w: u32 = match edge.kind {
        EdgeKind::Calls | EdgeKind::TestedBy => 0,
        EdgeKind::Implements | EdgeKind::Inherits => 2,
        EdgeKind::Imports | EdgeKind::References => 4,
        EdgeKind::ImportsType | EdgeKind::Contains => 8,
    };
    base_w.saturating_add(kind_w)
}
