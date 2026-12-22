//! Clusters of files that depend on each other.

use crate::graph::CodeGraph;
use crate::health::build_import_adjacency;
use serde::Serialize;

/// Single architectural cluster of tightly connected files.
#[derive(Debug, Clone, Serialize)]
pub struct CommunityCluster {
    pub id: usize,
    pub label: String,
    pub size: usize,
    pub internal_edges: usize,
    pub files: Vec<String>,
}

/// Deterministic label-propagation clustering result over file imports.
#[derive(Debug, Clone, Serialize)]
pub struct CommunitiesResult {
    pub total_files: usize,
    pub total_communities: usize,
    pub iterations: usize,
    pub communities: Vec<CommunityCluster>,
}

fn label_propagation(adj_undirected: &[Vec<usize>], max_iters: usize) -> (Vec<u32>, usize) {
    let n = adj_undirected.len();
    let mut labels: Vec<u32> = (0..n).map(|i| i as u32).collect();
    let mut iters = 0usize;
    let mut counts: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();

    for _ in 0..max_iters {
        iters += 1;
        let mut changed = false;
        for (u, neighbors) in adj_undirected.iter().enumerate() {
            if neighbors.is_empty() {
                continue;
            }
            counts.clear();
            for &v in neighbors {
                *counts.entry(labels[v]).or_insert(0) += 1;
            }
            // Pick highest-frequency neighbor label, breaking ties by smallest label id.
            let mut best_label = labels[u];
            let mut best_count = 0usize;
            for (&lbl, &cnt) in &counts {
                if cnt > best_count || (cnt == best_count && lbl < best_label) {
                    best_count = cnt;
                    best_label = lbl;
                }
            }
            if best_label != labels[u] {
                labels[u] = best_label;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (labels, iters)
}

fn top_directory_label(files: &[String]) -> String {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for f in files {
        let dir = match f.rfind('/') {
            Some(idx) => &f[..idx],
            None => "(root)",
        };
        *counts.entry(dir).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(dir, _)| dir.to_owned())
        .unwrap_or_else(|| "(root)".to_owned())
}

/// Clusters files into architectural communities using deterministic label propagation
/// over the undirected file-level import graph.
pub fn find_communities(
    graph: &CodeGraph,
    min_size: usize,
    max_communities: usize,
) -> CommunitiesResult {
    let directed = build_import_adjacency(graph);
    let n = directed.len();
    let mut undirected: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (u, targets) in directed.iter().enumerate() {
        for &t in targets {
            let v = t as usize;
            if v != u && v < n {
                undirected[u].push(v);
                undirected[v].push(u);
            }
        }
    }
    for nbrs in &mut undirected {
        nbrs.sort_unstable();
        nbrs.dedup();
    }

    let (labels, iterations) = label_propagation(&undirected, 12);
    let mut id_to_path: Vec<String> = vec![String::new(); n];
    for (fid, path) in graph.files_iter() {
        if let Some(slot) = id_to_path.get_mut(fid.index()) {
            *slot = path.to_owned();
        }
    }

    let mut groups: std::collections::BTreeMap<u32, Vec<usize>> = std::collections::BTreeMap::new();
    for (idx, &lbl) in labels.iter().enumerate() {
        if !id_to_path[idx].is_empty() {
            groups.entry(lbl).or_default().push(idx);
        }
    }

    let floor = min_size.max(1);
    let mut raw_clusters: Vec<CommunityCluster> = Vec::new();
    for (lbl, members) in groups {
        if members.len() < floor {
            continue;
        }
        let mut internal_edges = 0usize;
        for &u in &members {
            for &v in &undirected[u] {
                if v > u && labels[v] == lbl {
                    internal_edges += 1;
                }
            }
        }
        let mut files: Vec<String> = members.iter().map(|&i| id_to_path[i].clone()).collect();
        files.sort();
        let label = top_directory_label(&files);
        raw_clusters.push(CommunityCluster {
            id: 0,
            label,
            size: files.len(),
            internal_edges,
            files,
        });
    }

    raw_clusters.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.files.first().cmp(&b.files.first()))
    });
    let total_communities = raw_clusters.len();
    raw_clusters.truncate(max_communities.clamp(1, 100));
    for (i, c) in raw_clusters.iter_mut().enumerate() {
        c.id = i + 1;
    }

    CommunitiesResult {
        total_files: graph.file_count(),
        total_communities,
        iterations,
        communities: raw_clusters,
    }
}

/// Formats a `CommunitiesResult` within a strict token budget.
pub fn format_communities_text(res: &CommunitiesResult, max_tokens: usize) -> String {
    let ceiling = max_tokens.clamp(128, 6_000);
    let header = format!(
        "COMMUNITIES ({} files, {} clusters, {} iters)",
        res.total_files, res.total_communities, res.iterations
    );
    if res.communities.is_empty() {
        return format!("{header}\n  (no communities match --min-size)\n");
    }
    let mut w = crate::budget::BudgetedWriter::new(&header, ceiling);
    for c in &res.communities {
        let sample = c
            .files
            .iter()
            .take(5)
            .map(|f| f.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let more = if c.files.len() > 5 {
            format!(" (+{} more)", c.files.len() - 5)
        } else {
            String::new()
        };
        let line = format!(
            "  #{} {} (size={}, edges={}): {}{}",
            c.id, c.label, c.size, c.internal_edges, sample, more
        );
        if !w.push_line(&line) {
            break;
        }
    }
    w.finish(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_propagation_separates_two_cliques_deterministically() {
        let adj = vec![
            vec![1, 2],
            vec![0, 2],
            vec![0, 1],
            vec![4, 5],
            vec![3, 5],
            vec![3, 4],
        ];
        let (labels, iters) = label_propagation(&adj, 12);
        assert!(iters <= 12);
        assert_eq!(labels[0], labels[1]);
        assert_eq!(labels[1], labels[2]);
        assert_eq!(labels[3], labels[4]);
        assert_eq!(labels[4], labels[5]);
        assert_ne!(labels[0], labels[3]);
    }

    #[test]
    fn label_propagation_terminates_on_bipartite_graph() {
        let adj = vec![vec![1], vec![0]];
        let (_labels, iters) = label_propagation(&adj, 12);
        assert!(iters <= 12);
    }
}
