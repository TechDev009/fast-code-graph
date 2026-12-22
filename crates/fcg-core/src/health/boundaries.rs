//! `[[boundaries]]` layer rules, on the current graph and on planned edges.

use crate::config::build_globset;
use crate::config::BoundaryRule;
use crate::graph::CodeGraph;
use crate::graph::EdgeKind;
use crate::health::build_import_adjacency;
use crate::ids::FileId;
use crate::ids::SymbolId;
use crate::FcgError;
use serde::Serialize;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;

#[derive(Debug, Clone, Serialize)]
pub struct BoundaryViolation {
    pub rule: String,
    pub from_file: String,
    pub to_file: String,
    pub edge_kind: EdgeKind,
    pub line: u32,
    pub from_symbol: String,
    pub to_symbol: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoundaryCheckResult {
    pub rules_checked: usize,
    pub total_violations: usize,
    pub violations: Vec<BoundaryViolation>,
}

/// Result of pre-flight checking a single planned file-to-file dependency edge.
#[derive(Debug, Clone, Serialize)]
pub struct EdgeCheckItem {
    pub from_file: String,
    pub to_file: String,
    pub violated_rules: Vec<String>,
    pub creates_cycle: bool,
    pub cycle_path: Option<Vec<String>>,
}

/// Summary of pre-flight planned edge checks against `[[boundaries]]` and import cycles.
#[derive(Debug, Clone, Serialize)]
pub struct EdgeCheckResult {
    pub rules_checked: usize,
    pub total_checked: usize,
    pub total_violations: usize,
    pub total_cycles: usize,
    pub edges: Vec<EdgeCheckItem>,
}

type CompiledRule<'a> = (
    &'a str,
    globset::GlobSet,
    globset::GlobSet,
    globset::GlobSet,
);

fn compile_boundary_rules(rules: &[BoundaryRule]) -> Result<Vec<CompiledRule<'_>>, FcgError> {
    let mut compiled = Vec::with_capacity(rules.len());
    for rule in rules {
        let from_gs = build_globset(&rule.from)?;
        let deny_gs = build_globset(&rule.deny)?;
        let allow_gs = build_globset(&rule.allow)?;
        let label: &str = if rule.name.is_empty() {
            "unnamed-rule"
        } else {
            rule.name.as_str()
        };
        compiled.push((label, from_gs, deny_gs, allow_gs));
    }
    Ok(compiled)
}

fn find_shortest_file_path(start: u32, goal: u32, adj: &[Vec<u32>]) -> Option<Vec<u32>> {
    if start == goal {
        return Some(vec![start]);
    }
    let n = adj.len();
    if start as usize >= n || goal as usize >= n {
        return None;
    }
    let mut visited = vec![false; n];
    let mut parent = vec![u32::MAX; n];
    let mut queue = VecDeque::new();
    visited[start as usize] = true;
    queue.push_back(start);

    while let Some(cur) = queue.pop_front() {
        for &next in &adj[cur as usize] {
            let idx = next as usize;
            if idx >= n || visited[idx] {
                continue;
            }
            visited[idx] = true;
            parent[idx] = cur;
            if next == goal {
                let mut path = vec![goal];
                let mut node = cur;
                while node != start && node != u32::MAX {
                    path.push(node);
                    node = parent[node as usize];
                }
                path.push(start);
                path.reverse();
                return Some(path);
            }
            queue.push_back(next);
        }
    }
    None
}

fn normalize_planned_path(raw: &str) -> Result<String, FcgError> {
    let trimmed = raw.trim().replace('\\', "/");
    let stripped = trimmed.strip_prefix("./").unwrap_or(&trimmed);
    if !crate::fs_guard::is_safe_rel_path(stripped) {
        return Err(FcgError::InvalidInput(format!(
            "unsafe planned edge path rejected: `{raw}`"
        )));
    }
    Ok(stripped.to_owned())
}

/// Evaluates proposed `from -> to` file edges against `[[boundaries]]` rules and optionally
/// checks whether adding each edge introduces a new circular import cycle.
pub fn check_planned_edges(
    graph: &CodeGraph,
    rules: &[BoundaryRule],
    planned: &[(String, String)],
    check_cycles: bool,
) -> Result<EdgeCheckResult, FcgError> {
    const MAX_PLANNED_EDGES: usize = 64;
    if planned.len() > MAX_PLANNED_EDGES {
        return Err(FcgError::InvalidInput(format!(
            "too many planned edges ({}); maximum is {MAX_PLANNED_EDGES}",
            planned.len()
        )));
    }

    let compiled = compile_boundary_rules(rules)?;
    let (adj, path_to_fid) = if check_cycles {
        let mut map: HashMap<&str, u32> = HashMap::with_capacity(graph.file_count());
        for (fid, p) in graph.files_iter() {
            map.insert(p, fid.0);
        }
        (Some(build_import_adjacency(graph)), Some(map))
    } else {
        (None, None)
    };

    let mut edges = Vec::with_capacity(planned.len());
    let mut total_violations = 0usize;
    let mut total_cycles = 0usize;

    for (raw_from, raw_to) in planned {
        let from_file = normalize_planned_path(raw_from)?;
        let to_file = normalize_planned_path(raw_to)?;

        let mut violated_rules = Vec::new();
        for (rule_name, from_gs, deny_gs, allow_gs) in &compiled {
            if from_gs.is_match(&from_file)
                && deny_gs.is_match(&to_file)
                && !allow_gs.is_match(&to_file)
            {
                violated_rules.push((*rule_name).to_owned());
            }
        }
        if !violated_rules.is_empty() {
            total_violations += 1;
        }

        let cycle_path = if let (Some(ref adj), Some(ref map)) = (&adj, &path_to_fid) {
            if from_file == to_file {
                None
            } else if let (Some(&from_id), Some(&to_id)) =
                (map.get(from_file.as_str()), map.get(to_file.as_str()))
            {
                find_shortest_file_path(to_id, from_id, adj).map(|mut p| {
                    p.push(to_id);
                    p.into_iter()
                        .filter_map(|fid| graph.file_path(FileId(fid)).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
            } else {
                None
            }
        } else {
            None
        };
        let creates_cycle = cycle_path.is_some();
        if creates_cycle {
            total_cycles += 1;
        }

        edges.push(EdgeCheckItem {
            from_file,
            to_file,
            violated_rules,
            creates_cycle,
            cycle_path,
        });
    }

    Ok(EdgeCheckResult {
        rules_checked: rules.len(),
        total_checked: edges.len(),
        total_violations,
        total_cycles,
        edges,
    })
}

pub fn format_edge_check_text(res: &EdgeCheckResult) -> String {
    let mut out = format!(
        "EDGE CHECK ({} edges, {} rules, {} violations, {} cycles)
",
        res.total_checked, res.rules_checked, res.total_violations, res.total_cycles
    );
    for item in &res.edges {
        if item.violated_rules.is_empty() && !item.creates_cycle {
            out.push_str(&format!(
                "  OK   {} -> {}
",
                item.from_file, item.to_file
            ));
            continue;
        }
        let mut parts = Vec::new();
        if !item.violated_rules.is_empty() {
            parts.push(format!("DENY [{}]", item.violated_rules.join(", ")));
        }
        if let Some(ref cyc) = item.cycle_path {
            parts.push(format!("CYCLE [{}]", cyc.join(" -> ")));
        }
        out.push_str(&format!(
            "  FAIL {} -> {} ({})
",
            item.from_file,
            item.to_file,
            parts.join("; ")
        ));
    }
    out
}

/// Evaluates `.fcg.toml` `[[boundaries]]` architectural rules against file-level dependency edges.
pub fn check_boundaries(
    graph: &CodeGraph,
    rules: &[BoundaryRule],
    scoped_from_files: Option<&HashSet<String>>,
) -> Result<BoundaryCheckResult, FcgError> {
    if rules.is_empty() {
        return Ok(BoundaryCheckResult {
            rules_checked: 0,
            total_violations: 0,
            violations: Vec::new(),
        });
    }

    let compiled = compile_boundary_rules(rules)?;

    const MAX_BOUNDARY_VIOLATIONS: usize = 5_000;
    let mut seen: HashSet<(usize, FileId, FileId, u8)> = HashSet::new();
    let mut violations: Vec<BoundaryViolation> = Vec::new();
    let num_syms = graph.symbol_count();

    for sym_id in 0..num_syms {
        let id_u32 = SymbolId::from_index(sym_id);
        let Some(src_sym) = graph.symbol(id_u32) else {
            continue;
        };
        let Some(src_path) = graph.file_path(src_sym.file_id) else {
            continue;
        };
        if let Some(scope) = scoped_from_files {
            if !scope.contains(src_path) {
                continue;
            }
        }

        let matching_rules: Vec<usize> = compiled
            .iter()
            .enumerate()
            .filter_map(|(idx, (_, from_gs, _, _))| from_gs.is_match(src_path).then_some(idx))
            .collect();
        if matching_rules.is_empty() {
            continue;
        }

        for edge in graph.outgoing_edges(id_u32) {
            if !matches!(
                edge.kind,
                EdgeKind::Imports | EdgeKind::ImportsType | EdgeKind::Calls | EdgeKind::References
            ) {
                continue;
            }
            let Some(dst_sym) = graph.symbol(edge.target) else {
                continue;
            };
            if dst_sym.file_id == src_sym.file_id {
                continue;
            }
            let Some(dst_path) = graph.file_path(dst_sym.file_id) else {
                continue;
            };

            for &r_idx in &matching_rules {
                let (rule_name, _, ref deny_gs, ref allow_gs) = compiled[r_idx];
                if deny_gs.is_match(dst_path)
                    && !allow_gs.is_match(dst_path)
                    && violations.len() < MAX_BOUNDARY_VIOLATIONS
                    && seen.insert((r_idx, src_sym.file_id, dst_sym.file_id, edge.kind as u8))
                {
                    violations.push(BoundaryViolation {
                        rule: rule_name.to_string(),
                        from_file: src_path.to_string(),
                        to_file: dst_path.to_string(),
                        edge_kind: edge.kind,
                        line: edge.line,
                        from_symbol: src_sym.name.to_string(),
                        to_symbol: dst_sym.name.to_string(),
                    });
                }
            }
        }
    }

    violations.sort_by(|a, b| {
        a.rule
            .cmp(&b.rule)
            .then_with(|| a.from_file.cmp(&b.from_file))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.to_file.cmp(&b.to_file))
    });

    let total_violations = violations.len();
    Ok(BoundaryCheckResult {
        rules_checked: rules.len(),
        total_violations,
        violations,
    })
}

pub fn format_boundaries_text(res: &BoundaryCheckResult) -> String {
    let mut out = format!(
        "BOUNDARY CHECK ({} rules, {} violations)\n",
        res.rules_checked, res.total_violations
    );
    if res.rules_checked == 0 {
        out.push_str("  (no [[boundaries]] rules configured in .fcg.toml)\n");
        return out;
    }
    if res.violations.is_empty() {
        out.push_str("  (all architectural boundaries clean)\n");
        return out;
    }
    for v in &res.violations {
        out.push_str(&format!(
            "  [{}] {}:{} -> {} ({:?}: {} -> {})\n",
            v.rule, v.from_file, v.line, v.to_file, v.edge_kind, v.from_symbol, v.to_symbol
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_planned_path_blocks_traversal_and_absolute() {
        assert_eq!(normalize_planned_path("./src/a.rs").unwrap(), "src/a.rs");
        assert!(normalize_planned_path("../secret.rs").is_err());
        assert!(normalize_planned_path("/etc/passwd").is_err());
        assert!(normalize_planned_path("src/a\0b.rs").is_err());
        assert!(normalize_planned_path("").is_err());
    }

    #[test]
    fn find_shortest_file_path_detects_reachability() {
        let adj = vec![vec![1], vec![2], vec![]];
        assert_eq!(find_shortest_file_path(0, 2, &adj), Some(vec![0, 1, 2]));
        assert_eq!(find_shortest_file_path(2, 0, &adj), None);
        assert_eq!(find_shortest_file_path(1, 1, &adj), Some(vec![1]));
    }
}
