use std::collections::{HashMap, HashSet, VecDeque};

use crate::graph::types::{
    AffectedTest, AffectedTestsResult, EdgeKind, ImpactDirection, ImpactHit, CONF_EXACT,
    CONF_RESOLVED, EDGE_FLAG_IS_TEST, MAX_AFFECTED_VISITED, MAX_IMPACT_VISITED,
};
use crate::graph::CodeGraph;
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, SymbolKind, SYM_FLAG_IS_TEST};

impl CodeGraph {
    /// Hub-dampened BFS blast-radius query from seed symbol IDs.
    pub fn impact(
        &self,
        seed_ids: &[SymbolId],
        direction: ImpactDirection,
        max_hops: u8,
        include_tests: bool,
    ) -> (Vec<ImpactHit>, usize) {
        let mut visited: HashSet<SymbolId> = seed_ids.iter().copied().collect();
        let mut queue: VecDeque<(SymbolId, u8, f32)> =
            seed_ids.iter().map(|&id| (id, 0u8, 1.0f32)).collect();
        let mut hits: Vec<ImpactHit> = Vec::new();
        let mut hidden_tests = 0usize;

        while let Some((cur, hop, cur_score)) = queue.pop_front() {
            if hop >= max_hops {
                continue;
            }
            let next_hop = hop + 1;
            let dirs: &[bool] = match direction {
                ImpactDirection::Callers => &[true],
                ImpactDirection::Callees => &[false],
                ImpactDirection::Both => &[true, false],
            };

            for &use_rev in dirs {
                let (start, end) = self.edge_range(cur, use_rev);
                let deg = end.saturating_sub(start);
                let degree_penalty = 1.0 / (1.0 + (deg as f32).ln_1p() * 0.15);
                for edge_idx in start..end {
                    let Some(edge) = self.read_edge(edge_idx, use_rev) else {
                        continue;
                    };
                    let target_sym = self.symbol(edge.target);
                    let is_test = (edge.flags & EDGE_FLAG_IS_TEST) != 0
                        || edge.kind == EdgeKind::TestedBy
                        || target_sym.is_some_and(|s| (s.flags & SYM_FLAG_IS_TEST) != 0);
                    if is_test && !include_tests {
                        hidden_tests += 1;
                        continue;
                    }
                    if visited.len() >= MAX_IMPACT_VISITED || !visited.insert(edge.target) {
                        continue;
                    }
                    let conf_w = match edge.confidence {
                        CONF_EXACT => 1.0,
                        CONF_RESOLVED => 0.75,
                        _ => 0.35,
                    };
                    let hop_decay = 0.78f32.powi(i32::from(next_hop - 1));
                    let score = (cur_score * conf_w * hop_decay * degree_penalty).clamp(0.01, 1.0);
                    if let Some(sym) = target_sym {
                        let file_path = self.file_path(sym.file_id).unwrap_or_default().to_owned();
                        hits.push(ImpactHit {
                            hop: next_hop,
                            score,
                            edge_kind: edge.kind.as_str().to_owned(),
                            file_path,
                            line_start: sym.line_start,
                            line_end: sym.line_end,
                            symbol: sym.name.to_owned(),
                            signature: sym.signature.to_owned(),
                            is_test,
                        });
                        queue.push_back((edge.target, next_hop, score));
                    }
                }
            }
        }

        hits.sort_by(|a, b| {
            a.hop
                .cmp(&b.hop)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.file_path.cmp(&b.file_path))
        });

        (hits, hidden_tests)
    }

    /// Transitive affected test selection beyond `impact`'s 4-hop cap (up to 16 hops).
    /// Walks reverse graph edges from all symbols in `changed_file_ids` and partitions discovered
    /// test files into `direct` (changed test files or 1-hop callers/importers) vs `transitive`.
    pub fn affected_tests(&self, changed_file_ids: &[FileId], max_hops: u8) -> AffectedTestsResult {
        self.walk_tests(changed_file_ids, &[], max_hops)
    }

    /// Whether any test reaches this symbol itself, not merely the file that declares it.
    pub fn symbol_has_tests(&self, sym_id: SymbolId, max_hops: u8) -> bool {
        let found = self.walk_tests(&[], &[sym_id], max_hops);
        !found.direct.is_empty() || !found.transitive.is_empty()
    }

    fn walk_tests(
        &self,
        changed_file_ids: &[FileId],
        seed_symbol_ids: &[SymbolId],
        max_hops: u8,
    ) -> AffectedTestsResult {
        let hop_cap = max_hops.clamp(1, 16);
        let changed_set: HashSet<FileId> = changed_file_ids.iter().copied().collect();
        let mut changed_files: Vec<String> = Vec::with_capacity(changed_set.len());
        let mut by_test_file: HashMap<String, AffectedTest> = HashMap::new();
        let mut visited: HashSet<SymbolId> = HashSet::new();
        let mut queue: VecDeque<(SymbolId, u8)> = VecDeque::new();
        let mut truncated = false;

        for &fid in &changed_set {
            if let Some(path) = self.file_path(fid) {
                let path_str = path.to_owned();
                changed_files.push(path_str.clone());
                if Lang::is_test_path(path) {
                    by_test_file
                        .entry(path_str.clone())
                        .or_insert(AffectedTest {
                            file_path: path_str.clone(),
                            hop: 0,
                            direct: true,
                            edge_kind: "CHANGED".to_owned(),
                            test_symbol: path_str.clone(),
                            via_symbol: path_str,
                            line_start: 1,
                        });
                }
            }
            for sym_id in self.file_symbol_ids(fid) {
                if visited.insert(sym_id) {
                    queue.push_back((sym_id, 0));
                }
            }
        }

        for &sym_id in seed_symbol_ids {
            if visited.insert(sym_id) {
                queue.push_back((sym_id, 0));
            }
        }

        while let Some((cur, hop)) = queue.pop_front() {
            if hop >= hop_cap {
                continue;
            }
            let cur_sym = self.symbol(cur);
            let via_name = cur_sym.map_or_else(String::new, |s| s.name.to_owned());

            // 0-1 BFS bridge: push enclosing file root to the front at the same hop so
            // shortest-hop monotonicity (`direct` vs `transitive`) is preserved.
            if let Some(sym) = cur_sym {
                let is_seed = hop == 0 && seed_symbol_ids.contains(&cur);
                if sym.kind != SymbolKind::File && !is_seed {
                    if let Some(root) = self.file_root_sym(sym.file_id) {
                        if visited.len() < MAX_AFFECTED_VISITED && visited.insert(root) {
                            queue.push_front((root, hop));
                        }
                    }
                }
            }

            let next_hop = hop + 1;
            let (start, end) = self.edge_range(cur, true);
            for edge_idx in start..end {
                let Some(edge) = self.read_edge(edge_idx, true) else {
                    continue;
                };
                let Some(target_sym) = self.symbol(edge.target) else {
                    continue;
                };
                let Some(target_path) = self.file_path(target_sym.file_id) else {
                    continue;
                };
                let is_test = (edge.flags & EDGE_FLAG_IS_TEST) != 0
                    || edge.kind == EdgeKind::TestedBy
                    || (target_sym.flags & SYM_FLAG_IS_TEST) != 0
                    || Lang::is_test_path(target_path);

                if is_test {
                    let cand = AffectedTest {
                        file_path: target_path.to_owned(),
                        hop: next_hop,
                        direct: next_hop <= 1,
                        edge_kind: edge.kind.as_str().to_owned(),
                        test_symbol: target_sym.name.to_owned(),
                        via_symbol: via_name.clone(),
                        line_start: target_sym.line_start,
                    };
                    by_test_file
                        .entry(target_path.to_owned())
                        .and_modify(|existing| {
                            let prefer_new = cand.hop < existing.hop
                                || (cand.hop == existing.hop
                                    && existing.test_symbol == existing.file_path
                                    && cand.test_symbol != cand.file_path);
                            if prefer_new {
                                *existing = cand.clone();
                            }
                        })
                        .or_insert(cand);
                }

                if visited.len() >= MAX_AFFECTED_VISITED {
                    truncated = true;
                    continue;
                }
                if visited.insert(edge.target) {
                    queue.push_back((edge.target, next_hop));
                }
            }
        }

        changed_files.sort_unstable();
        let mut direct: Vec<AffectedTest> = Vec::new();
        let mut transitive: Vec<AffectedTest> = Vec::new();
        for test in by_test_file.into_values() {
            if test.direct {
                direct.push(test);
            } else {
                transitive.push(test);
            }
        }
        direct.sort_by(|a, b| {
            a.hop
                .cmp(&b.hop)
                .then_with(|| a.file_path.cmp(&b.file_path))
        });
        transitive.sort_by(|a, b| {
            a.hop
                .cmp(&b.hop)
                .then_with(|| a.file_path.cmp(&b.file_path))
        });

        AffectedTestsResult {
            changed_files,
            direct,
            transitive,
            max_hops: hop_cap,
            truncated,
            input_truncated: false,
            truncation_reason: truncated.then(|| {
                format!("graph traversal cap ({MAX_AFFECTED_VISITED} visited symbols) reached")
            }),
        }
    }
}
