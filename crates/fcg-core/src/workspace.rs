use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{WorkspaceFile, WorkspaceRepoConfig};
use crate::graph::ImpactDirection;
use crate::ir::SymbolKind;
use crate::{Engine, FcgError, FindHit, FindKind, SyncStats};

const MAX_WORKSPACE_REPOS: usize = 64;
const MAX_BRIDGE_HOPS: usize = 64;
const MAX_TRACE_PATHS: usize = 10;

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceRepoStatus {
    pub name: String,
    pub path: String,
    pub files: usize,
    pub symbols: usize,
    pub edges: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceBridge {
    pub contract: String,
    pub repos: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceStatus {
    pub repos: Vec<WorkspaceRepoStatus>,
    pub bridges: Vec<WorkspaceBridge>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceSyncEntry {
    pub name: String,
    pub files_indexed: usize,
    pub symbols_indexed: usize,
    pub edges_indexed: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceSyncReport {
    pub repos: Vec<WorkspaceSyncEntry>,
    pub total_bridges: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceFindHit {
    pub repo: String,
    pub hit: FindHit,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceImpactItem {
    pub repo: String,
    pub path: String,
    pub name: String,
    pub edge_kind: String,
    pub line_start: u32,
    pub hop: u8,
    pub via_bridge: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceImpactResult {
    pub target: String,
    pub origin_repos: Vec<String>,
    pub crossed_bridges: Vec<String>,
    pub hits: Vec<WorkspaceImpactItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceTracePath {
    pub hops: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceTraceResult {
    pub from: String,
    pub to: String,
    pub paths: Vec<WorkspaceTracePath>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceAffectedRepo {
    pub repo: String,
    pub tests: Vec<String>,
    pub via_bridge: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceAffectedResult {
    pub target: String,
    pub repos: Vec<WorkspaceAffectedRepo>,
}

struct RepoMember {
    name: String,
    root: PathBuf,
    engine: Engine,
}

/// Coordinates multiple sibling `fcg` repositories defined in `fcg.workspace.toml` (or
/// `[workspace]` in `.fcg.toml`) and bridges them across shared `SymbolKind::Route` contracts
/// (HTTP routes, gRPC services, GraphQL operations, event topics, and navigation paths).
pub struct WorkspaceEngine {
    members: Vec<RepoMember>,
}

impl WorkspaceEngine {
    pub fn open_from_file(workspace_file: &Path) -> Result<Self, FcgError> {
        let (base_dir, ws) = WorkspaceFile::load(workspace_file)?;
        Self::open_members(&base_dir, &ws.repos)
    }

    pub fn discover(start_dir: &Path) -> Result<Self, FcgError> {
        let Some((base_dir, ws)) = WorkspaceFile::discover(start_dir)? else {
            return Err(FcgError::InvalidInput(
                "no fcg.workspace.toml or [workspace] config found".into(),
            ));
        };
        Self::open_members(&base_dir, &ws.repos)
    }

    fn open_members(base_dir: &Path, repos: &[WorkspaceRepoConfig]) -> Result<Self, FcgError> {
        if repos.is_empty() {
            return Err(FcgError::InvalidInput(
                "workspace config has no [[repos]] entries".into(),
            ));
        }
        if repos.len() > MAX_WORKSPACE_REPOS {
            return Err(FcgError::InvalidInput(format!(
                "workspace exceeds maximum of {MAX_WORKSPACE_REPOS} repositories"
            )));
        }
        let mut members = Vec::with_capacity(repos.len());
        let mut seen_names: HashSet<String> = HashSet::new();
        let mut seen_roots: HashSet<PathBuf> = HashSet::new();

        for cfg in repos {
            let raw_path = Path::new(&cfg.path);
            let resolved = if raw_path.is_absolute() {
                raw_path.to_path_buf()
            } else {
                base_dir.join(raw_path)
            };
            let canonical = resolved.canonicalize().map_err(|e| {
                FcgError::InvalidInput(format!(
                    "workspace repo path '{}' could not be resolved: {e}",
                    cfg.path
                ))
            })?;
            if !canonical.is_dir() {
                return Err(FcgError::InvalidInput(format!(
                    "workspace repo path '{}' is not a directory",
                    cfg.path
                )));
            }
            if !seen_roots.insert(canonical.clone()) {
                return Err(FcgError::InvalidInput(format!(
                    "duplicate workspace repo path: {}",
                    canonical.display()
                )));
            }
            let name = if cfg.name.trim().is_empty() {
                canonical
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("repo")
                    .to_string()
            } else {
                cfg.name.trim().to_string()
            };
            if name.is_empty()
                || name.len() > 64
                || name.contains(':')
                || name.chars().any(char::is_control)
            {
                return Err(FcgError::InvalidInput(format!(
                    "invalid workspace repo name: {name}"
                )));
            }
            if seen_names.contains(&name) {
                return Err(FcgError::InvalidInput(format!(
                    "duplicate workspace repo name: {name}"
                )));
            }
            seen_names.insert(name.to_string());
            let engine = Engine::open(&canonical)?;
            members.push(RepoMember {
                name,
                root: canonical,
                engine,
            });
        }

        Ok(Self { members })
    }

    pub fn sync(&self) -> Result<WorkspaceSyncReport, FcgError> {
        let mut entries = Vec::with_capacity(self.members.len());
        for m in &self.members {
            let stats: SyncStats = m.engine.sync()?;
            entries.push(WorkspaceSyncEntry {
                name: m.name.to_string(),
                files_indexed: stats.files_indexed,
                symbols_indexed: stats.symbols_indexed,
                edges_indexed: stats.edges_indexed,
                elapsed_ms: stats.elapsed_ms,
            });
        }
        let bridges = self.discover_bridges()?;
        Ok(WorkspaceSyncReport {
            repos: entries,
            total_bridges: bridges.len(),
        })
    }

    pub fn status(&self) -> Result<WorkspaceStatus, FcgError> {
        let mut repos = Vec::with_capacity(self.members.len());
        for m in &self.members {
            let g = m.engine.load_graph()?;
            repos.push(WorkspaceRepoStatus {
                name: m.name.to_string(),
                path: m.root.display().to_string(),
                files: g.file_count(),
                symbols: g.symbol_count(),
                edges: g.edge_count(),
            });
        }
        let bridges = self.discover_bridges()?;
        Ok(WorkspaceStatus { repos, bridges })
    }

    fn collect_route_index(&self) -> Result<HashMap<String, Vec<(usize, String)>>, FcgError> {
        const MAX_WORKSPACE_ROUTES: usize = 512;
        let mut map: HashMap<String, Vec<(usize, String)>> = HashMap::new();
        let mut repo_has_contract: HashMap<String, HashSet<usize>> = HashMap::new();

        for (m_idx, m) in self.members.iter().enumerate() {
            let g = m.engine.load_graph()?;
            for sym_id in 0..g.symbol_count() {
                if map.len() >= MAX_WORKSPACE_ROUTES {
                    break;
                }
                let Ok(id_u32) = u32::try_from(sym_id) else {
                    break;
                };
                let Some(sym) = g.symbol(id_u32) else {
                    continue;
                };
                if sym.kind != SymbolKind::Route {
                    continue;
                }
                let norm = normalize_route_contract(sym.name);
                if norm.len() < 4 || (!norm.contains('/') && !norm.contains(':')) {
                    continue;
                }
                if repo_has_contract
                    .entry(norm.to_string())
                    .or_default()
                    .insert(m_idx)
                {
                    map.entry(norm)
                        .or_default()
                        .push((m_idx, sym.name.to_string()));
                }
            }
        }

        // Also match client consumers in sibling repos via the mmap trigram text index
        // (e.g. `fetch('/api/orders')` in `web-app` referencing a Route defined in `orders-api`).
        let contracts: Vec<String> = map.keys().map(String::from).collect();
        for contract in contracts {
            for (m_idx, m) in self.members.iter().enumerate() {
                if repo_has_contract
                    .get(&contract)
                    .is_some_and(|set| set.contains(&m_idx))
                {
                    continue;
                }
                let hits = m.engine.find(&contract, FindKind::Text, None)?;
                if let Some(first_hit) = hits.into_iter().next() {
                    if repo_has_contract
                        .entry(contract.to_string())
                        .or_default()
                        .insert(m_idx)
                    {
                        map.entry(contract.to_string())
                            .or_default()
                            .push((m_idx, first_hit.path));
                    }
                }
            }
        }

        map.retain(|_, entries| entries.len() >= 2);
        Ok(map)
    }

    fn discover_bridges(&self) -> Result<Vec<WorkspaceBridge>, FcgError> {
        let idx = self.collect_route_index()?;
        let mut bridges: Vec<WorkspaceBridge> = idx
            .into_iter()
            .map(|(contract, entries)| {
                let mut repos: Vec<String> = entries
                    .into_iter()
                    .filter_map(|(m_idx, _)| self.members.get(m_idx).map(|m| m.name.to_string()))
                    .collect();
                repos.sort();
                repos.dedup();
                WorkspaceBridge { contract, repos }
            })
            .collect();
        bridges.sort_by(|a, b| a.contract.cmp(&b.contract));
        Ok(bridges)
    }

    pub fn find(
        &self,
        query: &str,
        kind: FindKind,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorkspaceFindHit>, FcgError> {
        let mut all: Vec<WorkspaceFindHit> = Vec::new();
        for m in &self.members {
            let hits = m.engine.find(query, kind, path_prefix)?;
            for hit in hits {
                all.push(WorkspaceFindHit {
                    repo: m.name.to_string(),
                    hit,
                });
            }
        }
        all.sort_by(|a, b| {
            b.hit
                .score
                .total_cmp(&a.hit.score)
                .then_with(|| a.repo.cmp(&b.repo))
                .then_with(|| a.hit.path.cmp(&b.hit.path))
        });
        all.truncate(limit.clamp(1, 500));
        Ok(all)
    }

    pub fn impact(
        &self,
        target: &str,
        direction: ImpactDirection,
        hops: u8,
        include_tests: bool,
    ) -> Result<WorkspaceImpactResult, FcgError> {
        let hops = hops.clamp(1, 6);
        let (repo_filter, inner_target) = split_repo_prefix(target, &self.members);
        let route_index = self.collect_route_index()?;

        let mut origin_repos: Vec<String> = Vec::new();
        let mut crossed_set: HashSet<String> = HashSet::new();
        let mut hits: Vec<WorkspaceImpactItem> = Vec::new();
        let mut pending_bridge_hops: Vec<(usize, String, String, u8)> = Vec::new();

        for (m_idx, m) in self.members.iter().enumerate() {
            if let Some(rf) = repo_filter {
                if rf != m.name {
                    continue;
                }
            }
            let (local_hits, _) = m
                .engine
                .impact(inner_target, direction, hops, include_tests)?;
            if local_hits.is_empty() {
                continue;
            }
            origin_repos.push(m.name.to_string());

            let mut touched_contracts: HashSet<String> = HashSet::new();
            let mut hit_paths: HashSet<String> = HashSet::new();
            for h in local_hits {
                let norm = normalize_route_contract(&h.symbol);
                if route_index.contains_key(&norm) {
                    touched_contracts.insert(norm);
                }
                hit_paths.insert(h.file_path.to_string());
                hits.push(WorkspaceImpactItem {
                    repo: m.name.to_string(),
                    path: h.file_path,
                    name: h.symbol,
                    edge_kind: h.edge_kind,
                    line_start: h.line_start,
                    hop: h.hop,
                    via_bridge: None,
                });
            }

            collect_touched_route_contracts(
                &m.engine,
                &hit_paths,
                &route_index,
                &mut touched_contracts,
            )?;

            for contract in touched_contracts {
                if let Some(peers) = route_index.get(&contract) {
                    for (peer_idx, peer_route_name) in peers {
                        if *peer_idx != m_idx {
                            crossed_set.insert(contract.to_string());
                            if pending_bridge_hops.len() < MAX_BRIDGE_HOPS {
                                pending_bridge_hops.push((
                                    *peer_idx,
                                    peer_route_name.to_string(),
                                    contract.to_string(),
                                    1,
                                ));
                            }
                        }
                    }
                }
            }
        }

        let mut seen_remote: HashSet<(usize, String, String)> = HashSet::new();
        for (peer_idx, peer_route_name, contract, base_depth) in pending_bridge_hops {
            let Some(peer) = self.members.get(peer_idx) else {
                continue;
            };
            let (peer_hits, _) = peer.engine.impact(
                &peer_route_name,
                ImpactDirection::Both,
                hops.saturating_sub(1).max(1),
                include_tests,
            )?;
            let mut added_any = false;
            for h in peer_hits {
                if seen_remote.insert((peer_idx, h.file_path.to_string(), h.symbol.to_string())) {
                    added_any = true;
                    hits.push(WorkspaceImpactItem {
                        repo: peer.name.to_string(),
                        path: h.file_path,
                        name: h.symbol,
                        edge_kind: h.edge_kind,
                        line_start: h.line_start,
                        hop: h.hop.saturating_add(base_depth),
                        via_bridge: Some(contract.to_string()),
                    });
                }
            }
            if !added_any
                && seen_remote.insert((peer_idx, peer_route_name.to_string(), contract.to_string()))
            {
                hits.push(WorkspaceImpactItem {
                    repo: peer.name.to_string(),
                    path: peer_route_name,
                    name: contract.to_string(),
                    edge_kind: "bridge".to_string(),
                    line_start: 1,
                    hop: base_depth,
                    via_bridge: Some(contract),
                });
            }
        }

        let mut crossed_bridges: Vec<String> = crossed_set.into_iter().collect();
        crossed_bridges.sort();
        hits.sort_by(|a, b| {
            a.hop
                .cmp(&b.hop)
                .then_with(|| a.repo.cmp(&b.repo))
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.line_start.cmp(&b.line_start))
        });

        Ok(WorkspaceImpactResult {
            target: target.to_string(),
            origin_repos,
            crossed_bridges,
            hits,
        })
    }

    pub fn trace(
        &self,
        from: &str,
        to: &str,
        max_hops: u8,
        include_tests: bool,
    ) -> Result<WorkspaceTraceResult, FcgError> {
        let max_hops = max_hops.clamp(1, 6);
        let (from_repo, from_sym) = split_repo_prefix(from, &self.members);
        let (to_repo, to_sym) = split_repo_prefix(to, &self.members);
        let mut paths: Vec<WorkspaceTracePath> = Vec::new();

        for m in &self.members {
            if from_repo.is_some_and(|r| r != m.name) || to_repo.is_some_and(|r| r != m.name) {
                continue;
            }
            let tr = m
                .engine
                .trace(from_sym, to_sym, max_hops, 3, include_tests)?;
            for p in tr.paths {
                let hops = p
                    .steps
                    .into_iter()
                    .map(|s| format!("[{}] {}:{} {}", m.name, s.file_path, s.line_start, s.symbol))
                    .collect();
                paths.push(WorkspaceTracePath { hops });
            }
        }

        if paths.is_empty() {
            let route_index = self.collect_route_index()?;
            for (contract, peers) in &route_index {
                for &(src_idx, ref src_route) in peers {
                    let Some(src_m) = self.members.get(src_idx) else {
                        continue;
                    };
                    if from_repo.is_some_and(|r| r != src_m.name) {
                        continue;
                    }
                    let t1 = src_m
                        .engine
                        .trace(from_sym, src_route, max_hops, 1, include_tests)?;
                    if t1.paths.is_empty() {
                        continue;
                    }
                    for &(dst_idx, ref dst_route) in peers {
                        if dst_idx == src_idx {
                            continue;
                        }
                        let Some(dst_m) = self.members.get(dst_idx) else {
                            continue;
                        };
                        if to_repo.is_some_and(|r| r != dst_m.name) {
                            continue;
                        }
                        let t2 =
                            dst_m
                                .engine
                                .trace(dst_route, to_sym, max_hops, 1, include_tests)?;
                        if let (Some(p1), Some(p2)) = (t1.paths.first(), t2.paths.first()) {
                            let mut hops: Vec<String> = p1
                                .steps
                                .iter()
                                .map(|s| {
                                    format!(
                                        "[{}] {}:{} {}",
                                        src_m.name, s.file_path, s.line_start, s.symbol
                                    )
                                })
                                .collect();
                            hops.push(format!("--[bridge: {contract}]-->"));
                            for s in &p2.steps {
                                hops.push(format!(
                                    "[{}] {}:{} {}",
                                    dst_m.name, s.file_path, s.line_start, s.symbol
                                ));
                            }
                            paths.push(WorkspaceTracePath { hops });
                            if paths.len() >= MAX_TRACE_PATHS {
                                break;
                            }
                        }
                    }
                }
            }
        }

        Ok(WorkspaceTraceResult {
            from: from.to_string(),
            to: to.to_string(),
            paths,
        })
    }

    pub fn affected(
        &self,
        target: &str,
        max_hops: u8,
    ) -> Result<WorkspaceAffectedResult, FcgError> {
        let max_hops = max_hops.clamp(1, 6);
        let (repo_filter, inner_target) = split_repo_prefix(target, &self.members);
        let route_index = self.collect_route_index()?;
        let mut repos_out: Vec<WorkspaceAffectedRepo> = Vec::new();
        let mut bridge_triggers: Vec<(usize, String, String)> = Vec::new();

        for (m_idx, m) in self.members.iter().enumerate() {
            if let Some(rf) = repo_filter {
                if rf != m.name {
                    continue;
                }
            }
            let targets = vec![inner_target.to_string()];
            let tests = collect_affected_test_files(&m.engine, &targets, max_hops)?;
            if !tests.is_empty() {
                repos_out.push(WorkspaceAffectedRepo {
                    repo: m.name.to_string(),
                    tests,
                    via_bridge: None,
                });
            }

            let mut touched_contracts: HashSet<String> = HashSet::new();
            let (imp, _) = m
                .engine
                .impact(inner_target, ImpactDirection::Both, 2, false)?;
            let mut hit_paths: HashSet<String> = HashSet::new();
            hit_paths.insert(inner_target.trim_start_matches("./").to_string());
            for h in &imp {
                hit_paths.insert(h.file_path.to_string());
                let norm = normalize_route_contract(&h.symbol);
                if route_index.contains_key(&norm) {
                    touched_contracts.insert(norm);
                }
            }
            collect_touched_route_contracts(
                &m.engine,
                &hit_paths,
                &route_index,
                &mut touched_contracts,
            )?;
            for norm in touched_contracts {
                if let Some(peers) = route_index.get(&norm) {
                    for (peer_idx, peer_route) in peers {
                        if *peer_idx != m_idx && bridge_triggers.len() < MAX_BRIDGE_HOPS {
                            bridge_triggers.push((
                                *peer_idx,
                                peer_route.to_string(),
                                norm.to_string(),
                            ));
                        }
                    }
                }
            }
        }

        let mut seen_bridge_repos: HashSet<usize> = HashSet::new();
        for (peer_idx, peer_route, contract) in bridge_triggers {
            if !seen_bridge_repos.insert(peer_idx) {
                continue;
            }
            let Some(peer) = self.members.get(peer_idx) else {
                continue;
            };
            let tests = collect_affected_test_files(&peer.engine, &[peer_route], max_hops)?;
            if !tests.is_empty() {
                repos_out.push(WorkspaceAffectedRepo {
                    repo: peer.name.to_string(),
                    tests,
                    via_bridge: Some(contract),
                });
            }
        }

        Ok(WorkspaceAffectedResult {
            target: target.to_string(),
            repos: repos_out,
        })
    }
}

fn split_repo_prefix<'a>(target: &'a str, members: &[RepoMember]) -> (Option<&'a str>, &'a str) {
    if let Some((prefix, rest)) = target.split_once(':') {
        if members.iter().any(|m| m.name == prefix) && !rest.is_empty() {
            return (Some(prefix), rest);
        }
    }
    (None, target)
}

fn collect_touched_route_contracts(
    engine: &Engine,
    hit_paths: &HashSet<String>,
    route_index: &HashMap<String, Vec<(usize, String)>>,
    out: &mut HashSet<String>,
) -> Result<(), FcgError> {
    let g = engine.load_graph()?;
    for (fid, rel_path) in g.files_iter() {
        if !hit_paths.contains(rel_path) {
            continue;
        }
        for sym_id in g.file_symbol_ids(fid) {
            if let Some(sym) = g.symbol(sym_id) {
                if sym.kind == SymbolKind::Route {
                    let norm = normalize_route_contract(sym.name);
                    if route_index.contains_key(&norm) {
                        out.insert(norm);
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_affected_test_files(
    engine: &Engine,
    targets: &[String],
    max_hops: u8,
) -> Result<Vec<String>, FcgError> {
    let aff = engine.affected(targets, max_hops)?;
    let mut tests: Vec<String> = aff
        .direct
        .into_iter()
        .chain(aff.transitive)
        .map(|t| t.file_path)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    tests.sort();
    Ok(tests)
}

/// Normalizes route symbol names across repos (e.g. `GET /api/orders` and `/api/orders`
/// both normalize to `/api/orders`, while `grpc:Orders/Create` normalizes lowercase).
fn normalize_route_contract(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let trimmed = trimmed.strip_prefix("route:").unwrap_or(trimmed).trim();
    for prefix in [
        "GET ", "POST ", "PUT ", "PATCH ", "DELETE ", "HEAD ", "OPTIONS ", "ALL ",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim().trim_end_matches('/').to_ascii_lowercase();
        }
    }
    trimmed.trim_end_matches('/').to_ascii_lowercase()
}

pub fn format_workspace_status_text(st: &WorkspaceStatus) -> String {
    let mut out = format!(
        "WORKSPACE ({} repos, {} cross-repo bridges)\n",
        st.repos.len(),
        st.bridges.len()
    );
    for r in &st.repos {
        out.push_str(&format!(
            "  [{}] {} files, {} symbols, {} edges ({})\n",
            r.name, r.files, r.symbols, r.edges, r.path
        ));
    }
    if !st.bridges.is_empty() {
        out.push_str("\nBRIDGES\n");
        for b in st.bridges.iter().take(20) {
            out.push_str(&format!("  {} <-> [{}]\n", b.contract, b.repos.join(", ")));
        }
    }
    out
}

pub fn format_workspace_find_text(query: &str, hits: &[WorkspaceFindHit]) -> String {
    let mut out = format!("WORKSPACE FIND \"{}\" ({} hits)\n", query, hits.len());
    for h in hits {
        out.push_str(&format!(
            "  [{}] {}:{} {} {} ({:.2})\n",
            h.repo, h.hit.path, h.hit.line, h.hit.kind, h.hit.label, h.hit.score
        ));
    }
    out
}

pub fn format_workspace_impact_text(res: &WorkspaceImpactResult) -> String {
    let mut out = format!(
        "WORKSPACE IMPACT \"{}\" (origins=[{}], bridges=[{}], {} hits)\n",
        res.target,
        res.origin_repos.join(", "),
        res.crossed_bridges.join(", "),
        res.hits.len()
    );
    for h in res.hits.iter().take(40) {
        let via = h
            .via_bridge
            .as_deref()
            .map_or(String::new(), |b| format!(" via {b}"));
        out.push_str(&format!(
            "  [hop={}][{}] {}:{} {} ({}){}\n",
            h.hop, h.repo, h.path, h.line_start, h.name, h.edge_kind, via
        ));
    }
    out
}

pub fn format_workspace_trace_text(res: &WorkspaceTraceResult) -> String {
    let mut out = format!(
        "WORKSPACE TRACE \"{}\" -> \"{}\" ({} paths)\n",
        res.from,
        res.to,
        res.paths.len()
    );
    if res.paths.is_empty() {
        out.push_str("  (no path found)\n");
        return out;
    }
    for (idx, p) in res.paths.iter().enumerate() {
        out.push_str(&format!("  Path {}:\n", idx + 1));
        for hop in &p.hops {
            out.push_str(&format!("    {hop}\n"));
        }
    }
    out
}

pub fn format_workspace_affected_text(res: &WorkspaceAffectedResult) -> String {
    let mut out = format!("WORKSPACE AFFECTED \"{}\"\n", res.target);
    if res.repos.is_empty() {
        out.push_str("  (no affected tests)\n");
        return out;
    }
    for r in &res.repos {
        let via = r
            .via_bridge
            .as_deref()
            .map_or(String::new(), |b| format!(" via {b}"));
        out.push_str(&format!(
            "  [{}]{} ({} tests)\n",
            r.repo,
            via,
            r.tests.len()
        ));
        for t in &r.tests {
            out.push_str(&format!("    {t}\n"));
        }
    }
    out
}
