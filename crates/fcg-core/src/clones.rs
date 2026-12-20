//! Normalized Tree-sitter AST clone & bug-variant detector (`fcg clones`).
//!
//! Alpha-renames identifiers (`$ID_0`, `$ID_1`, ...) and normalizes literals (`$STR`, `$NUM`)
//! within each function/method subtree above `min_nodes`, hashes the canonical structure with
//! `blake3`, and caches per-file fingerprints in lock-free `cas-sem` (`NS_AST_CLONES`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::ast_scan::{parse_tree, scan_cached, walk_ast};
use crate::budget::BudgetedWriter;
use crate::ir::Lang;
use crate::sem_cas::NS_AST_CLONES;
use crate::{Engine, FcgError};

const MAX_CLONE_GROUPS: usize = 200;

/// Single normalized function/method fingerprint cached per file in `cas-sem`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtreeFingerprint {
    pub hash: u64,
    pub node_count: u32,
    pub symbol: String,
    pub line_start: u32,
    pub line_end: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloneMember {
    pub file_path: String,
    pub symbol: String,
    pub line_start: u32,
    pub line_end: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloneGroup {
    pub fingerprint: String,
    pub node_count: u32,
    pub members: Vec<CloneMember>,
}

#[derive(Debug, Clone)]
pub struct ClonesOptions {
    pub path_prefix: Option<String>,
    pub include_tests: bool,
    pub min_nodes: u32,
    pub limit: usize,
    /// Optional `path#Symbol` filter to hunt structural clones/variants of one specific function.
    pub variant_of: Option<String>,
}

impl Default for ClonesOptions {
    fn default() -> Self {
        Self {
            path_prefix: None,
            include_tests: false,
            min_nodes: 20,
            limit: 50,
            variant_of: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClonesReport {
    pub files_scanned: usize,
    pub groups: Vec<CloneGroup>,
    pub truncated: bool,
}

/// Scans indexed AST-eligible files for normalized structural clones or bug variants.
pub fn find_ast_clones(engine: &Engine, opts: &ClonesOptions) -> Result<ClonesReport, FcgError> {
    let (files_scanned, per_file) = scan_cached(
        engine,
        opts.path_prefix.as_deref(),
        opts.include_tests,
        NS_AST_CLONES,
        |_, lang, bytes| extract_file_fingerprints(lang, bytes),
    )?;

    let min_nodes = opts.min_nodes.max(5);
    let mut by_hash: HashMap<u64, (u32, Vec<CloneMember>)> = HashMap::new();
    let mut target_hash: Option<u64> = None;
    let variant_spec = opts
        .variant_of
        .as_deref()
        .and_then(|raw| raw.rsplit_once('#'))
        .map(|(p, s)| {
            (
                p.trim().trim_start_matches("./").replace('\\', "/"),
                s.trim().to_owned(),
            )
        });

    for (rel_path, fps) in per_file {
        for fp in fps {
            if fp.node_count < min_nodes {
                continue;
            }
            if let Some((ref vp, ref vs)) = variant_spec {
                if rel_path == *vp && fp.symbol == *vs {
                    target_hash = Some(fp.hash);
                }
            }
            let entry = by_hash
                .entry(fp.hash)
                .or_insert_with(|| (fp.node_count, Vec::new()));
            entry.1.push(CloneMember {
                file_path: rel_path.clone(),
                symbol: fp.symbol,
                line_start: fp.line_start,
                line_end: fp.line_end,
            });
        }
    }

    let mut groups: Vec<CloneGroup> = by_hash
        .into_iter()
        .filter(|(hash, (_, members))| {
            if let Some(th) = target_hash {
                *hash == th
            } else {
                members.len() >= 2
            }
        })
        .map(|(hash, (node_count, mut members))| {
            members.sort_by(|a, b| {
                a.file_path
                    .cmp(&b.file_path)
                    .then_with(|| a.line_start.cmp(&b.line_start))
            });
            CloneGroup {
                fingerprint: format!("{hash:016x}"),
                node_count,
                members,
            }
        })
        .collect();

    groups.sort_by(|a, b| {
        let score_a = u64::from(a.node_count) * (a.members.len() as u64);
        let score_b = u64::from(b.node_count) * (b.members.len() as u64);
        score_b
            .cmp(&score_a)
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });

    let cap = opts.limit.clamp(1, MAX_CLONE_GROUPS);
    let truncated = groups.len() > cap;
    groups.truncate(cap);

    Ok(ClonesReport {
        files_scanned,
        groups,
        truncated,
    })
}

/// Extracts normalized AST fingerprints for every function/method in `bytes`.
pub fn extract_file_fingerprints(lang: Lang, bytes: &[u8]) -> Vec<SubtreeFingerprint> {
    let Some((_, tree)) = parse_tree(lang, bytes) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    walk_ast(tree.root_node(), |node| {
        if is_cloneable_function(node.kind()) {
            let symbol = node
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(bytes).ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("<anonymous>")
                .to_owned();
            if let Some(body) = node.child_by_field_name("body").or(Some(node)) {
                let (hash, node_count) = hash_normalized_subtree(body, bytes);
                out.push(SubtreeFingerprint {
                    hash,
                    node_count,
                    symbol,
                    line_start: u32::try_from(node.start_position().row + 1).unwrap_or(1),
                    line_end: u32::try_from(node.end_position().row + 1).unwrap_or(1),
                });
            }
        }
        true
    });
    out
}

fn is_cloneable_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "function_declaration"
            | "method_definition"
            | "function_definition"
            | "method_declaration"
    )
}

/// Computes an alpha-renamed, literal-normalized 64-bit `blake3` structural hash of `root`.
pub fn hash_normalized_subtree(root: Node<'_>, bytes: &[u8]) -> (u64, u32) {
    let mut hasher = blake3::Hasher::new();
    let mut ident_map: HashMap<&str, u32> = HashMap::new();
    let mut next_id: u32 = 0;
    let mut count: u32 = 0;

    walk_ast(root, |node| {
        let kind = node.kind();
        if matches!(kind, "comment" | "line_comment" | "block_comment") {
            return false;
        }
        count = count.saturating_add(1);
        hasher.update(kind.as_bytes());
        hasher.update(&[0]);

        if node.child_count() == 0 {
            let token = node.utf8_text(bytes).unwrap_or("");
            if is_ident_kind(kind) {
                let id = *ident_map.entry(token).or_insert_with(|| {
                    let cur = next_id;
                    next_id = next_id.saturating_add(1);
                    cur
                });
                hasher.update(b"$ID_");
                hasher.update(&id.to_le_bytes());
            } else if is_literal_kind(kind) {
                hasher.update(b"$LIT");
            } else {
                // Preserve operators, keywords, and punctuation verbatim.
                hasher.update(token.as_bytes());
            }
            hasher.update(&[1]);
            return false;
        }
        true
    });

    let digest = hasher.finalize();
    let b = digest.as_bytes();
    let hash = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    (hash, count)
}

fn is_ident_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "property_identifier"
            | "field_identifier"
            | "type_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
    )
}

fn is_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "string_literal"
            | "string"
            | "string_fragment"
            | "template_string"
            | "integer_literal"
            | "float_literal"
            | "number"
            | "char_literal"
    )
}

/// Formats a [`ClonesReport`] into a compact, token-budgeted report.
pub fn format_clones(report: &ClonesReport, max_tokens: usize) -> String {
    let header = format!(
        "# fcg_clones files_scanned={} groups={} truncated={}",
        report.files_scanned,
        report.groups.len(),
        report.truncated
    );
    let mut w = BudgetedWriter::new(&header, max_tokens);
    if report.groups.is_empty() {
        let _ = w.push_line("  (no structural clones found)");
        return w.finish(None);
    }
    for group in &report.groups {
        let line = format!(
            "\n## clone {} (nodes={}, copies={})",
            group.fingerprint,
            group.node_count,
            group.members.len()
        );
        if !w.push_line(&line) {
            return w.finish(Some("raise --min-nodes or --max-tokens"));
        }
        for m in &group.members {
            let row = format!(
                "  {}:{}-{} ({})",
                m.file_path, m.line_start, m.line_end, m.symbol
            );
            if !w.push_line(&row) {
                return w.finish(Some("raise --min-nodes or --max-tokens"));
            }
        }
    }
    w.finish(None)
}
