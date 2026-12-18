//! Cross-worktree semantic collision detection (`fcg overlap` / `fcg_impact target="overlap:all"`).
//!
//! Compares the current worktree's `manifest.bin` and `mmap` `graph.csr` against sibling
//! worktrees sharing `<git-common-dir>/fcg/worktrees/` with zero `git` subprocesses, catching:
//! - **Semantic caller collisions**: a symbol's signature or existence diverged in one file
//!   while another diverged file calls or imports it (the exact breakage Git merges silently).
//! - **Signature drift**: symbols whose signature or existence diverged between worktrees.
//! - **Shared file divergence**: non-AST or body-only diverged files.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::budget::BudgetedWriter;
use crate::cas::{WorktreeManifest, FLAG_BINARY};
use crate::git_worktree::{is_valid_worktree_id, list_sibling_worktrees, read_worktree_meta};
use crate::graph::{CodeGraph, ImpactDirection};
use crate::ir::SymbolKind;
use crate::{is_safe_rel_path, walker, Engine, FcgError};

/// Hard cap on sibling worktrees inspected in a single overlap scan.
const MAX_OVERLAP_PEERS: usize = 32;
/// Hard cap on collisions reported per peer worktree.
const MAX_HITS_PER_PEER: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionKind {
    SemanticCaller,
    SignatureDrift,
    SharedFile,
}

impl CollisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SemanticCaller => "SEMANTIC_CALLER",
            Self::SignatureDrift => "SIGNATURE_DRIFT",
            Self::SharedFile => "SHARED_FILE",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::SemanticCaller => 0,
            Self::SignatureDrift => 1,
            Self::SharedFile => 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlapHit {
    pub kind: CollisionKind,
    pub path: String,
    pub symbol: String,
    pub line_start: u32,
    pub line_end: u32,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerOverlapSummary {
    pub worktree_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_head: Option<String>,
    pub diverged_files: usize,
    pub hits: Vec<OverlapHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlapReport {
    pub current_worktree_id: String,
    pub peers_checked: usize,
    pub total_collisions: usize,
    pub semantic_collisions: usize,
    pub signature_collisions: usize,
    pub peers: Vec<PeerOverlapSummary>,
}

#[derive(Debug, Clone)]
struct SymSnapshot {
    name: String,
    parent: Option<String>,
    signature: String,
    line_start: u32,
    line_end: u32,
    id: crate::ids::SymbolId,
}

/// Computes cross-worktree semantic overlap between the current worktree and either a specific
/// sibling `target_worktree_id` (16 lowercase hex chars) or all indexed sibling worktrees when `None`.
pub fn detect_overlap(
    engine: &Engine,
    target_worktree_id: Option<&str>,
    include_tests: bool,
) -> Result<OverlapReport, FcgError> {
    let cur_graph = engine.load_graph()?;
    let cur_manifest = engine.manifest.load()?;
    let cur_hashes: HashMap<&str, [u8; 32]> = cur_manifest
        .entries
        .iter()
        .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
        .map(|(p, e)| (p.as_str(), e.hash))
        .collect();

    let candidates = match target_worktree_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => {
            if !is_valid_worktree_id(id) {
                return Err(FcgError::InvalidInput(format!(
                    "invalid worktree ID `{id}` (expected 16 lowercase hex characters)"
                )));
            }
            if id == engine.paths.worktree_id {
                return Err(FcgError::InvalidInput(
                    "cannot compare a worktree against itself".into(),
                ));
            }
            let dir = engine.paths.common_dir.join("worktrees").join(id);
            if !dir.is_dir() {
                return Err(FcgError::InvalidInput(format!(
                    "sibling worktree `{id}` not found in {}",
                    engine.paths.common_dir.display()
                )));
            }
            let meta = read_worktree_meta(&dir);
            vec![(id.to_owned(), dir, meta)]
        }
        None => list_sibling_worktrees(&engine.paths.common_dir, &engine.paths.worktree_id),
    };

    let mut peers = Vec::new();
    let mut total_collisions = 0usize;
    let mut semantic_collisions = 0usize;
    let mut signature_collisions = 0usize;

    for (peer_id, peer_dir, meta) in candidates.into_iter().take(MAX_OVERLAP_PEERS) {
        // Skip orphaned worktrees whose checkout was already deleted.
        if let Some(ref m) = meta {
            if !Path::new(&m.repo_root).exists() {
                continue;
            }
        }
        let peer_manifest_path = peer_dir.join("manifest.bin");
        let peer_graph_path = peer_dir.join("graph.csr");
        if !peer_manifest_path.is_file() || !peer_graph_path.is_file() {
            continue;
        }
        let Ok(peer_manifest_store) = WorktreeManifest::open(&peer_manifest_path) else {
            continue;
        };
        let Ok(peer_manifest) = peer_manifest_store.load() else {
            continue;
        };
        let Ok(peer_graph) = CodeGraph::load(&peer_graph_path) else {
            continue;
        };

        let peer_hashes: HashMap<&str, [u8; 32]> = peer_manifest
            .entries
            .iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .map(|(p, e)| (p.as_str(), e.hash))
            .collect();

        let mut diverged: HashSet<String> = HashSet::new();
        for (&path, &hash) in &cur_hashes {
            if is_safe_rel_path(path) && peer_hashes.get(path) != Some(&hash) {
                diverged.insert(path.to_owned());
            }
        }
        for (&path, &hash) in &peer_hashes {
            if is_safe_rel_path(path) && cur_hashes.get(path) != Some(&hash) {
                diverged.insert(path.to_owned());
            }
        }

        // Enforce live ignore rules on both current and peer worktrees so ignored/secret paths never leak.
        if !diverged.is_empty() {
            let readable = walker::readable_paths_with_config(
                &engine.paths.repo_root,
                &engine.config,
                diverged.iter().map(String::as_str),
            )?;
            let peer_only: Vec<String> = diverged
                .iter()
                .filter(|p| {
                    !readable.contains(p.as_str()) && !engine.paths.repo_root.join(p).exists()
                })
                .cloned()
                .collect();
            let peer_readable = if !peer_only.is_empty() {
                if let Some(ref m) = meta {
                    let peer_root = Path::new(&m.repo_root);
                    if peer_root.is_absolute() && peer_root.is_dir() {
                        walker::readable_paths_with_config(
                            peer_root,
                            &engine.config,
                            peer_only.iter().map(String::as_str),
                        )
                        .unwrap_or_default()
                    } else {
                        HashSet::new()
                    }
                } else {
                    HashSet::new()
                }
            } else {
                HashSet::new()
            };
            diverged.retain(|p| readable.contains(p) || peer_readable.contains(p));
        }

        let mut diverged_sorted: Vec<String> = diverged.iter().cloned().collect();
        diverged_sorted.sort();

        let hits = analyze_peer_divergence(
            &cur_graph,
            &peer_graph,
            &diverged,
            &diverged_sorted,
            include_tests,
        );

        for h in &hits {
            total_collisions += 1;
            match h.kind {
                CollisionKind::SemanticCaller => semantic_collisions += 1,
                CollisionKind::SignatureDrift => signature_collisions += 1,
                CollisionKind::SharedFile => {}
            }
        }

        let label = sanitize_peer_label(&peer_id, meta.as_ref());
        let git_head = meta
            .and_then(|m| m.git_head)
            .or(peer_manifest.git_head)
            .map(|h| sanitize_inline_text(&h, 128))
            .filter(|h| !h.is_empty());

        peers.push(PeerOverlapSummary {
            worktree_id: peer_id,
            label,
            git_head,
            diverged_files: diverged_sorted.len(),
            hits,
        });
    }

    Ok(OverlapReport {
        current_worktree_id: engine.paths.worktree_id.clone(),
        peers_checked: peers.len(),
        total_collisions,
        semantic_collisions,
        signature_collisions,
        peers,
    })
}

fn sanitize_inline_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn sanitize_peer_label(peer_id: &str, meta: Option<&crate::git_worktree::WorktreeMeta>) -> String {
    let base_raw = meta
        .and_then(|m| Path::new(&m.repo_root).file_name())
        .and_then(|n| n.to_str())
        .unwrap_or(peer_id);
    let base = sanitize_inline_text(base_raw, 64);
    let base = if base.is_empty() { peer_id } else { &base };
    if let Some(head) = meta.and_then(|m| m.git_head.as_deref()) {
        if let Some(branch_raw) = head
            .strip_prefix("refs/heads/")
            .and_then(|rest| rest.split(':').next())
        {
            let branch = sanitize_inline_text(branch_raw, 64);
            if !branch.is_empty() {
                return format!("{base} ({branch})");
            }
        }
    }
    base.to_owned()
}

fn file_symbols_map(
    graph: &CodeGraph,
    path: &str,
) -> HashMap<(String, Option<String>), SymSnapshot> {
    let mut out = HashMap::new();
    let Some(fid) = graph.file_id_by_path(path) else {
        return out;
    };
    for sid in graph.file_symbol_ids(fid) {
        let Some(sym) = graph.symbol(sid) else {
            continue;
        };
        if matches!(sym.kind, SymbolKind::File | SymbolKind::Route) {
            continue;
        }
        out.insert(
            (sym.name.to_owned(), sym.parent.map(str::to_owned)),
            SymSnapshot {
                name: sym.name.to_owned(),
                parent: sym.parent.map(str::to_owned),
                signature: sym.signature.to_owned(),
                line_start: sym.line_start,
                line_end: sym.line_end,
                id: sid,
            },
        );
    }
    out
}

fn analyze_peer_divergence(
    cur_graph: &CodeGraph,
    peer_graph: &CodeGraph,
    diverged_set: &HashSet<String>,
    diverged_sorted: &[String],
    include_tests: bool,
) -> Vec<OverlapHit> {
    let mut hits: Vec<OverlapHit> = Vec::new();
    let mut seen: HashSet<(u8, String, String)> = HashSet::new();
    let can_have_cross_file_caller = diverged_set.len() > 1;

    for path in diverged_sorted {
        if !include_tests && crate::is_test_path(path) {
            continue;
        }
        let cur_syms = file_symbols_map(cur_graph, path);
        let peer_syms = file_symbols_map(peer_graph, path);
        let mut had_symbol_delta = false;

        // 1. Symbols present in current worktree that changed signature or are absent in peer.
        for (key, cur_s) in &cur_syms {
            let sig_changed = match peer_syms.get(key) {
                Some(peer_s) => peer_s.signature != cur_s.signature,
                None => true,
            };
            if !sig_changed {
                continue;
            }
            had_symbol_delta = true;
            let qualified = qualify_sym_name(&cur_s.name, cur_s.parent.as_deref());

            // Check 1-hop callers in BOTH graphs: if any caller lives in another diverged file,
            // flag a high-severity SemanticCaller collision.
            let mut caller_hits = Vec::new();
            if can_have_cross_file_caller {
                for g in [cur_graph, peer_graph] {
                    let target_id = if std::ptr::eq(g, cur_graph) {
                        Some(cur_s.id)
                    } else {
                        peer_syms.get(key).map(|s| s.id)
                    };
                    let Some(sid) = target_id else { continue };
                    let (callers, _) = g.impact(&[sid], ImpactDirection::Callers, 1, include_tests);
                    for c in callers {
                        if c.file_path != *path && diverged_set.contains(&c.file_path) {
                            caller_hits
                                .push(format!("{}:{} ({})", c.file_path, c.line_start, c.symbol));
                        }
                    }
                }
            }
            caller_hits.sort();
            caller_hits.dedup();

            record_symbol_collision(
                &mut hits,
                &mut seen,
                path,
                qualified,
                cur_s,
                caller_hits,
                "signature/existence changed while diverged caller(s) also changed",
                if peer_syms.contains_key(key) {
                    "signature differs between worktrees"
                } else {
                    "symbol present only in current worktree"
                },
            );
        }

        // 2. Symbols deleted in current worktree (present in peer) whose callers also diverged.
        for (key, peer_s) in &peer_syms {
            if cur_syms.contains_key(key) {
                continue;
            }
            had_symbol_delta = true;
            let qualified = qualify_sym_name(&peer_s.name, peer_s.parent.as_deref());
            let mut caller_hits: Vec<String> = if can_have_cross_file_caller {
                let (callers, _) =
                    peer_graph.impact(&[peer_s.id], ImpactDirection::Callers, 1, include_tests);
                callers
                    .into_iter()
                    .filter(|c| c.file_path != *path && diverged_set.contains(&c.file_path))
                    .map(|c| format!("{}:{} ({})", c.file_path, c.line_start, c.symbol))
                    .collect()
            } else {
                Vec::new()
            };
            caller_hits.sort();
            caller_hits.dedup();

            record_symbol_collision(
                &mut hits,
                &mut seen,
                path,
                qualified,
                peer_s,
                caller_hits,
                "symbol removed/renamed vs peer while diverged caller(s) also changed",
                "symbol present only in peer worktree",
            );
        }

        if !had_symbol_delta
            && seen.insert((
                CollisionKind::SharedFile.rank(),
                path.clone(),
                String::new(),
            ))
        {
            hits.push(OverlapHit {
                kind: CollisionKind::SharedFile,
                path: path.clone(),
                symbol: path.clone(),
                line_start: 1,
                line_end: 1,
                detail: "file contents diverged (no exported/AST signature delta)".to_owned(),
            });
        }
    }

    hits.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line_start.cmp(&b.line_start))
    });
    hits.truncate(MAX_HITS_PER_PEER);
    hits
}

// Shared helper to avoid duplicating semantic-caller vs signature-drift hit recording.
#[allow(clippy::too_many_arguments)]
fn record_symbol_collision(
    hits: &mut Vec<OverlapHit>,
    seen: &mut HashSet<(u8, String, String)>,
    path: &str,
    qualified: String,
    sym: &SymSnapshot,
    caller_hits: Vec<String>,
    semantic_prefix: &str,
    drift_reason: &str,
) {
    if !caller_hits.is_empty() {
        if seen.insert((
            CollisionKind::SemanticCaller.rank(),
            path.to_owned(),
            qualified.clone(),
        )) {
            let preview = caller_hits
                .into_iter()
                .take(3)
                .collect::<Vec<_>>()
                .join(", ");
            hits.push(OverlapHit {
                kind: CollisionKind::SemanticCaller,
                path: path.to_owned(),
                symbol: qualified,
                line_start: sym.line_start,
                line_end: sym.line_end,
                detail: format!("{semantic_prefix}: {preview}"),
            });
        }
    } else if seen.insert((
        CollisionKind::SignatureDrift.rank(),
        path.to_owned(),
        qualified.clone(),
    )) {
        hits.push(OverlapHit {
            kind: CollisionKind::SignatureDrift,
            path: path.to_owned(),
            symbol: qualified,
            line_start: sym.line_start,
            line_end: sym.line_end,
            detail: drift_reason.to_owned(),
        });
    }
}

fn qualify_sym_name(name: &str, parent: Option<&str>) -> String {
    match parent {
        Some(p) if !p.is_empty() => format!("{p}::{name}"),
        _ => name.to_owned(),
    }
}

/// Format cross-worktree overlap findings into a compact, token-budgeted report.
pub fn format_overlap(report: &OverlapReport, max_tokens: usize) -> String {
    let header = format!(
        "# fcg_overlap worktree={} peers={} collisions={} (semantic={} signature={})",
        report.current_worktree_id,
        report.peers_checked,
        report.total_collisions,
        report.semantic_collisions,
        report.signature_collisions
    );
    let mut w = BudgetedWriter::new(&header, max_tokens);
    if report.peers.is_empty() {
        let _ = w.push_line("(no active sibling worktrees indexed in shared CAS)");
        return w.finish(None);
    }
    for peer in &report.peers {
        let head_tag = peer
            .git_head
            .as_deref()
            .map(|h| format!(" head={h}"))
            .unwrap_or_default();
        let peer_hdr = format!(
            "\n## peer {} [{}] diverged_files={} hits={}{head_tag}",
            peer.worktree_id,
            peer.label,
            peer.diverged_files,
            peer.hits.len()
        );
        if !w.push_line(&peer_hdr) {
            return w.finish(Some(
                "narrow with a specific worktree ID or higher --max-tokens",
            ));
        }
        if peer.hits.is_empty() {
            if !w.push_line("  (no overlapping symbols or files)") {
                return w.finish(Some(
                    "narrow with a specific worktree ID or higher --max-tokens",
                ));
            }
            continue;
        }
        for hit in &peer.hits {
            let row = format!(
                "  {} | {}:{}-{} | {} | {}",
                hit.kind.as_str(),
                hit.path,
                hit.line_start,
                hit.line_end,
                hit.symbol,
                hit.detail
            );
            if !w.push_line(&row) {
                return w.finish(Some(
                    "narrow with a specific worktree ID or higher --max-tokens",
                ));
            }
        }
    }
    w.finish(None)
}
