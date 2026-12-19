use std::collections::{HashMap, HashSet, VecDeque};

use serde::Serialize;

use crate::config::{build_globset, BoundaryRule};
use crate::graph::{CodeGraph, EdgeKind};
use crate::ids::{FileId, SymbolId};
use crate::ir::{SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};
use crate::FcgError;

#[derive(Debug, Clone, Serialize)]
pub struct DeadSymbol {
    pub path: String,
    pub name: String,
    pub kind: SymbolKind,
    pub line_start: u32,
    pub line_end: u32,
    pub exported: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeadCodeResult {
    pub scanned_symbols: usize,
    pub total_dead: usize,
    pub truncated: bool,
    pub symbols: Vec<DeadSymbol>,
}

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

fn is_entrypoint_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "main"
            | "init"
            | "new"
            | "default"
            | "drop"
            | "fmt"
            | "from"
            | "into"
            | "try_from"
            | "try_into"
            | "clone"
            | "eq"
            | "ne"
            | "cmp"
            | "partial_cmp"
            | "hash"
            | "serialize"
            | "deserialize"
            | "index"
            | "render"
            | "constructor"
            | "setup"
            | "teardown"
            | "__init__"
            | "__new__"
            | "__str__"
            | "__repr__"
            | "__call__"
            | "__enter__"
            | "__exit__"
    )
}

/// Finds non-test symbols with zero incoming non-`Contains` edges from other symbols.
pub fn find_dead_symbols(
    graph: &CodeGraph,
    ignore_patterns: &[String],
    exported_only: bool,
    limit: usize,
) -> Result<DeadCodeResult, FcgError> {
    let ignore_set = if ignore_patterns.is_empty() {
        None
    } else {
        Some(build_globset(ignore_patterns)?)
    };

    let mut scanned = 0usize;
    let mut dead: Vec<DeadSymbol> = Vec::new();
    let num_syms = graph.symbol_count();

    for sym_id in 0..num_syms {
        let id_u32 = SymbolId::from_index(sym_id);
        let Some(sym) = graph.symbol(id_u32) else {
            continue;
        };
        if sym.flags & SYM_FLAG_IS_TEST != 0 {
            continue;
        }
        if matches!(
            sym.kind,
            SymbolKind::File
                | SymbolKind::Module
                | SymbolKind::Heading
                | SymbolKind::ConfigKey
                | SymbolKind::Route
        ) {
            continue;
        }
        let exported = sym.flags & SYM_FLAG_EXPORTED != 0;
        if exported_only && !exported {
            continue;
        }
        if is_entrypoint_name(sym.name) {
            continue;
        }
        let Some(path) = graph.file_path(sym.file_id) else {
            continue;
        };
        if let Some(ref gs) = ignore_set {
            if gs.is_match(path) {
                continue;
            }
        }

        scanned += 1;

        let has_incoming = graph
            .incoming_edges(id_u32)
            .any(|e| e.kind != EdgeKind::Contains && e.target != id_u32);
        if has_incoming {
            continue;
        }

        dead.push(DeadSymbol {
            path: path.to_string(),
            name: sym.name.to_string(),
            kind: sym.kind,
            line_start: sym.line_start,
            line_end: sym.line_end,
            exported,
        });
    }

    dead.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line_start.cmp(&b.line_start))
            .then_with(|| a.name.cmp(&b.name))
    });

    let total_dead = dead.len();
    let cap = limit.max(1);
    let truncated = total_dead > cap;
    dead.truncate(cap);

    Ok(DeadCodeResult {
        scanned_symbols: scanned,
        total_dead,
        truncated,
        symbols: dead,
    })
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

pub fn format_dead_text(res: &DeadCodeResult) -> String {
    let mut out = format!(
        "DEAD CODE ({} unused / {} scanned{})\n",
        res.total_dead,
        res.scanned_symbols,
        if res.truncated {
            format!(", showing {}", res.symbols.len())
        } else {
            String::new()
        }
    );
    if res.symbols.is_empty() {
        out.push_str("  (none)\n");
        return out;
    }
    for s in &res.symbols {
        let vis = if s.exported { "export " } else { "" };
        out.push_str(&format!(
            "  {}:{}-{} {}{} {}\n",
            s.path,
            s.line_start,
            s.line_end,
            vis,
            s.kind.as_str(),
            s.name
        ));
    }
    out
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
