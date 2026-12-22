//! Circular imports, and the file-level import graph.

use crate::graph::CodeGraph;
use crate::graph::EdgeKind;
use crate::ids::FileId;
use crate::ids::SymbolId;
use serde::Serialize;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;

#[derive(Debug, Clone, Serialize)]
pub struct ImportCycle {
    /// Shortest cycle path `[file_a, file_b, ..., file_a]` inside the strongly connected component.
    pub files: Vec<String>,
    /// Total number of files participating in this strongly connected component.
    pub component_size: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CyclesResult {
    pub total_files: usize,
    pub total_cycles: usize,
    pub truncated: bool,
    pub cycles: Vec<ImportCycle>,
}

/// Detects file-level circular import dependencies using iterative Tarjan's SCC algorithm
/// (stack-safe on arbitrarily deep graphs) and extracts a shortest representative cycle per SCC.
pub fn find_import_cycles(graph: &CodeGraph, max_cycles: usize) -> CyclesResult {
    let n_files = graph.file_count();
    let adj = build_import_adjacency(graph);

    let sccs = tarjan_sccs_iterative(&adj);
    let mut cycles: Vec<ImportCycle> = Vec::new();

    for scc in sccs {
        if scc.len() < 2 {
            continue;
        }
        let scc_set: HashSet<u32> = scc.iter().copied().collect();
        let Some(&start) = scc.iter().min() else {
            continue;
        };
        let path_ids = shortest_cycle_in_scc(start, &adj, &scc_set);
        let files: Vec<String> = path_ids
            .into_iter()
            .filter_map(|fid| graph.file_path(FileId(fid)).map(str::to_string))
            .collect();
        if files.len() >= 2 {
            cycles.push(ImportCycle {
                files,
                component_size: scc.len(),
            });
        }
    }

    cycles.sort_by(|a, b| {
        a.files
            .len()
            .cmp(&b.files.len())
            .then_with(|| a.files.first().cmp(&b.files.first()))
    });

    let total_cycles = cycles.len();
    let cap = max_cycles.max(1);
    let truncated = total_cycles > cap;
    cycles.truncate(cap);

    CyclesResult {
        total_files: n_files,
        total_cycles,
        truncated,
        cycles,
    }
}

fn tarjan_sccs_iterative(adj: &[Vec<u32>]) -> Vec<Vec<u32>> {
    let n = adj.len();
    let mut index_counter: u32 = 0;
    let mut indices: Vec<Option<u32>> = vec![None; n];
    let mut lowlink: Vec<u32> = vec![0; n];
    let mut on_stack: Vec<bool> = vec![false; n];
    let mut tarjan_stack: Vec<u32> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();
    let mut sccs: Vec<Vec<u32>> = Vec::new();

    for start in 0..n {
        if indices[start].is_some() {
            continue;
        }
        let Ok(start_u32) = u32::try_from(start) else {
            break;
        };
        indices[start] = Some(index_counter);
        lowlink[start] = index_counter;
        index_counter = index_counter.saturating_add(1);
        tarjan_stack.push(start_u32);
        on_stack[start] = true;
        call_stack.push((start, 0));

        while let Some((v, next_i)) = call_stack.pop() {
            if next_i < adj[v].len() {
                call_stack.push((v, next_i + 1));
                let w = adj[v][next_i] as usize;
                if indices[w].is_none() {
                    let Ok(w_u32) = u32::try_from(w) else {
                        continue;
                    };
                    indices[w] = Some(index_counter);
                    lowlink[w] = index_counter;
                    index_counter = index_counter.saturating_add(1);
                    tarjan_stack.push(w_u32);
                    on_stack[w] = true;
                    call_stack.push((w, 0));
                } else if on_stack[w] {
                    if let Some(w_idx) = indices[w] {
                        if w_idx < lowlink[v] {
                            lowlink[v] = w_idx;
                        }
                    }
                }
            } else {
                if let Some(&(parent, _)) = call_stack.last() {
                    if lowlink[v] < lowlink[parent] {
                        lowlink[parent] = lowlink[v];
                    }
                }
                if indices[v] == Some(lowlink[v]) {
                    let mut comp = Vec::new();
                    while let Some(w_u32) = tarjan_stack.pop() {
                        let w = w_u32 as usize;
                        on_stack[w] = false;
                        comp.push(w_u32);
                        if w == v {
                            break;
                        }
                    }
                    sccs.push(comp);
                }
            }
        }
    }

    sccs
}

fn shortest_cycle_in_scc(start: u32, adj: &[Vec<u32>], scc_set: &HashSet<u32>) -> Vec<u32> {
    let mut parent: HashMap<u32, u32> = HashMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    queue.push_back(start);

    while let Some(cur) = queue.pop_front() {
        let Some(nbrs) = adj.get(cur as usize) else {
            continue;
        };
        for &next in nbrs {
            if !scc_set.contains(&next) {
                continue;
            }
            if next == start {
                let mut chain = vec![start];
                let mut node = cur;
                let mut guard = 0usize;
                while node != start && guard < scc_set.len() + 2 {
                    chain.push(node);
                    guard += 1;
                    let Some(&p) = parent.get(&node) else {
                        break;
                    };
                    node = p;
                }
                chain.push(start);
                chain.reverse();
                return chain;
            }
            if let std::collections::hash_map::Entry::Vacant(e) = parent.entry(next) {
                e.insert(cur);
                queue.push_back(next);
            }
        }
    }

    vec![start]
}

pub(crate) fn build_import_adjacency(graph: &CodeGraph) -> Vec<Vec<u32>> {
    let n_files = graph.file_count();
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n_files];
    for sym_id in 0..graph.symbol_count() {
        let id_u32 = SymbolId::from_index(sym_id);
        let Some(src_sym) = graph.symbol(id_u32) else {
            continue;
        };
        let src_fid = src_sym.file_id.index();
        if src_fid >= n_files {
            continue;
        }
        for edge in graph.outgoing_edges(id_u32) {
            if !matches!(edge.kind, EdgeKind::Imports | EdgeKind::ImportsType) {
                continue;
            }
            let Some(dst_sym) = graph.symbol(edge.target) else {
                continue;
            };
            if dst_sym.file_id != src_sym.file_id && dst_sym.file_id.index() < n_files {
                adj[src_fid].push(dst_sym.file_id.0);
            }
        }
    }
    for nbrs in &mut adj {
        nbrs.sort_unstable();
        nbrs.dedup();
    }
    adj
}

pub fn format_cycles_text(res: &CyclesResult) -> String {
    let mut out = format!(
        "IMPORT CYCLES ({} found across {} files{})\n",
        res.total_cycles,
        res.total_files,
        if res.truncated {
            format!(", showing {}", res.cycles.len())
        } else {
            String::new()
        }
    );
    if res.cycles.is_empty() {
        out.push_str("  (none)\n");
        return out;
    }
    for (idx, c) in res.cycles.iter().enumerate() {
        let extra = if c.component_size > c.files.len().saturating_sub(1) {
            format!(" [scc={}]", c.component_size)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "  {}. {}{}\n",
            idx + 1,
            c.files.join(" -> "),
            extra
        ));
    }
    out
}
