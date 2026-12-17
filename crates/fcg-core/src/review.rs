use std::collections::HashSet;

use serde::Serialize;

use crate::config::BoundaryRule;
use crate::graph::{CodeGraph, ImpactDirection};
use crate::health::{check_boundaries, BoundaryViolation};
use crate::ids::{FileId, SymbolId};
use crate::ir::{SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};
use crate::FcgError;

const MAX_UNTESTED_CHECKS: usize = 512;

#[derive(Debug, Clone, Serialize)]
pub struct ReviewSymbol {
    pub path: String,
    pub name: String,
    pub kind: SymbolKind,
    pub line_start: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReviewImpactItem {
    pub path: String,
    pub name: String,
    pub edge_kind: String,
    pub line_start: u32,
    pub hop: u8,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReviewResult {
    pub git_ref: String,
    pub risk_level: String,
    pub changed_files: Vec<String>,
    pub changed_exports: Vec<ReviewSymbol>,
    pub changed_routes: Vec<ReviewSymbol>,
    pub untested_changed: Vec<ReviewSymbol>,
    /// Changed symbols past the check cap, so neither tested nor untested is claimed.
    pub untested_unchecked: usize,
    pub impacted_files_count: usize,
    pub impacted_symbols_count: usize,
    pub top_impacted: Vec<ReviewImpactItem>,
    pub affected_tests: Vec<String>,
    pub boundary_violations: Vec<BoundaryViolation>,
}

/// Builds a unified PR / diff risk briefing from a set of git-changed relative file paths.
pub fn build_review_briefing(
    graph: &CodeGraph,
    git_ref: &str,
    changed_files_set: &HashSet<String>,
    orphaned_importers: &HashSet<String>,
    boundary_rules: &[BoundaryRule],
    hops: u8,
) -> Result<ReviewResult, FcgError> {
    let hops = hops.clamp(1, 6);
    let mut changed_files: Vec<String> = changed_files_set.iter().map(String::from).collect();
    changed_files.sort();

    let mut seed_ids: Vec<SymbolId> = Vec::new();
    let mut changed_file_ids: Vec<FileId> = Vec::new();
    let mut changed_exports: Vec<ReviewSymbol> = Vec::new();
    let mut changed_routes: Vec<ReviewSymbol> = Vec::new();
    let mut candidate_non_test_syms: Vec<(SymbolId, ReviewSymbol)> = Vec::new();

    for (fid, rel_path) in graph.files_iter() {
        if !changed_files_set.contains(rel_path) {
            // Importers of a deleted file are affected even though they did not change.
            if orphaned_importers.contains(rel_path) {
                changed_file_ids.push(fid);
                seed_ids.extend(graph.file_symbol_ids(fid));
            }
            continue;
        }
        changed_file_ids.push(fid);
        for sym_id in graph.file_symbol_ids(fid) {
            let Some(sym) = graph.symbol(sym_id) else {
                continue;
            };
            seed_ids.push(sym_id);

            if sym.flags & SYM_FLAG_IS_TEST != 0 || sym.kind == SymbolKind::File {
                continue;
            }

            if sym.kind == SymbolKind::Route {
                changed_routes.push(ReviewSymbol {
                    path: rel_path.to_string(),
                    name: sym.name.to_string(),
                    kind: sym.kind,
                    line_start: sym.line_start,
                });
                continue;
            }

            if sym.flags & SYM_FLAG_EXPORTED != 0 {
                changed_exports.push(ReviewSymbol {
                    path: rel_path.to_string(),
                    name: sym.name.to_string(),
                    kind: sym.kind,
                    line_start: sym.line_start,
                });
            }

            if matches!(
                sym.kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Class | SymbolKind::Struct
            ) {
                candidate_non_test_syms.push((
                    sym_id,
                    ReviewSymbol {
                        path: rel_path.to_string(),
                        name: sym.name.to_string(),
                        kind: sym.kind,
                        line_start: sym.line_start,
                    },
                ));
            }
        }
    }

    seed_ids.sort_unstable();
    seed_ids.dedup();

    let (impact_hits, _) = graph.impact(&seed_ids, ImpactDirection::Callers, hops, false);
    let mut impacted_files: HashSet<String> = orphaned_importers
        .difference(changed_files_set)
        .cloned()
        .collect();
    let mut top_impacted: Vec<ReviewImpactItem> = Vec::new();
    let mut impacted_symbols_count = 0usize;

    for hit in impact_hits {
        if changed_files_set.contains(&hit.file_path) {
            continue;
        }
        impacted_symbols_count += 1;
        if top_impacted.len() < 15 {
            impacted_files.insert(hit.file_path.to_string());
            top_impacted.push(ReviewImpactItem {
                path: hit.file_path,
                name: hit.symbol,
                edge_kind: hit.edge_kind,
                line_start: hit.line_start,
                hop: hit.hop,
            });
        } else {
            impacted_files.insert(hit.file_path);
        }
    }

    let affected = graph.affected_tests(&changed_file_ids, hops.max(4));
    let mut affected_tests: Vec<String> = affected
        .direct
        .into_iter()
        .chain(affected.transitive)
        .map(|t| t.file_path)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    affected_tests.sort();

    let mut untested_changed: Vec<ReviewSymbol> = Vec::new();
    let untested_unchecked = candidate_non_test_syms
        .len()
        .saturating_sub(MAX_UNTESTED_CHECKS);
    for (sym_id, rev_sym) in candidate_non_test_syms
        .into_iter()
        .take(MAX_UNTESTED_CHECKS)
    {
        if !graph.symbol_has_tests(sym_id, hops.max(3)) {
            untested_changed.push(rev_sym);
        }
    }

    let boundary_res = check_boundaries(graph, boundary_rules, Some(changed_files_set))?;

    let impacted_files_count = impacted_files.len();
    let risk_level = compute_risk_level(
        impacted_files_count,
        changed_routes.len(),
        changed_exports.len(),
        untested_changed.len(),
        boundary_res.total_violations,
    );

    Ok(ReviewResult {
        git_ref: git_ref.to_string(),
        risk_level: risk_level.to_string(),
        changed_files,
        changed_exports,
        changed_routes,
        untested_changed,
        untested_unchecked,
        impacted_files_count,
        impacted_symbols_count,
        top_impacted,
        affected_tests,
        boundary_violations: boundary_res.violations,
    })
}

fn compute_risk_level(
    impacted_files: usize,
    changed_routes: usize,
    changed_exports: usize,
    untested_changed: usize,
    boundary_violations: usize,
) -> &'static str {
    let mut score = 0usize;
    if boundary_violations > 0 {
        score += 4;
    }
    if changed_routes > 0 {
        score += 2;
    }
    if impacted_files >= 15 {
        score += 4;
    } else if impacted_files >= 5 {
        score += 2;
    } else if impacted_files >= 1 {
        score += 1;
    }
    if changed_exports >= 5 {
        score += 2;
    } else if changed_exports >= 1 {
        score += 1;
    }
    if untested_changed >= 3 {
        score += 2;
    } else if untested_changed >= 1 {
        score += 1;
    }

    match score {
        0..=1 => "LOW",
        2..=4 => "MEDIUM",
        5..=7 => "HIGH",
        _ => "CRITICAL",
    }
}

pub fn format_review_text(res: &ReviewResult) -> String {
    let mut out = format!(
        "PR RISK BRIEFING [{}] ref={}\n  changed_files={}  changed_exports={}  changed_routes={}  blast_radius={} files ({} syms)  affected_tests={}  untested={}  boundary_violations={}\n",
        res.risk_level,
        res.git_ref,
        res.changed_files.len(),
        res.changed_exports.len(),
        res.changed_routes.len(),
        res.impacted_files_count,
        res.impacted_symbols_count,
        res.affected_tests.len(),
        res.untested_changed.len(),
        res.boundary_violations.len(),
    );

    if res.untested_unchecked > 0 {
        out.push_str(&format!(
            "  ({} more changed symbols not checked for tests)\n",
            res.untested_unchecked
        ));
    }

    if !res.boundary_violations.is_empty() {
        out.push_str("\nBOUNDARY VIOLATIONS\n");
        for v in res.boundary_violations.iter().take(10) {
            out.push_str(&format!(
                "  [{}] {}:{} -> {} ({:?})\n",
                v.rule, v.from_file, v.line, v.to_file, v.edge_kind
            ));
        }
    }

    if !res.changed_routes.is_empty() {
        out.push_str("\nCHANGED ROUTES / CONTRACTS\n");
        for r in res.changed_routes.iter().take(12) {
            out.push_str(&format!("  {}:{} {}\n", r.path, r.line_start, r.name));
        }
    }

    if !res.changed_exports.is_empty() {
        out.push_str("\nCHANGED EXPORTS\n");
        for s in res.changed_exports.iter().take(12) {
            out.push_str(&format!(
                "  {}:{} {} {}\n",
                s.path,
                s.line_start,
                s.kind.as_str(),
                s.name
            ));
        }
    }

    if !res.untested_changed.is_empty() {
        out.push_str("\nUNTESTED CHANGED SYMBOLS\n");
        for s in res.untested_changed.iter().take(12) {
            out.push_str(&format!(
                "  {}:{} {} {}\n",
                s.path,
                s.line_start,
                s.kind.as_str(),
                s.name
            ));
        }
    }

    if !res.top_impacted.is_empty() {
        out.push_str("\nDOWNSTREAM BLAST RADIUS\n");
        for item in res.top_impacted.iter().take(12) {
            out.push_str(&format!(
                "  [hop={}] {}:{} {} ({})\n",
                item.hop, item.path, item.line_start, item.name, item.edge_kind
            ));
        }
    }

    if !res.affected_tests.is_empty() {
        out.push_str("\nAFFECTED TESTS\n");
        for t in res.affected_tests.iter().take(15) {
            out.push_str(&format!("  {t}\n"));
        }
    }

    out
}

fn sanitize_md_inline(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\r' && c != '\n')
        .map(|c| if c == '`' { '\'' } else { c })
        .collect()
}

pub fn format_review_markdown(res: &ReviewResult) -> String {
    let mut out = format!(
        "## FCG PR Risk Briefing — `{}` (`{}`)\n\n",
        sanitize_md_inline(&res.risk_level),
        sanitize_md_inline(&res.git_ref)
    );
    out.push_str("| Metric | Count |\n|---|---:|\n");
    out.push_str(&format!(
        "| Changed files | {} |\n",
        res.changed_files.len()
    ));
    out.push_str(&format!(
        "| Changed exports | {} |\n",
        res.changed_exports.len()
    ));
    out.push_str(&format!(
        "| Changed routes/contracts | {} |\n",
        res.changed_routes.len()
    ));
    out.push_str(&format!(
        "| Downstream blast radius | {} files ({} symbols) |\n",
        res.impacted_files_count, res.impacted_symbols_count
    ));
    out.push_str(&format!(
        "| Affected test files | {} |\n",
        res.affected_tests.len()
    ));
    out.push_str(&format!(
        "| Untested changed symbols | {} |\n",
        res.untested_changed.len()
    ));
    out.push_str(&format!(
        "| Boundary violations | {} |\n\n",
        res.boundary_violations.len()
    ));

    if !res.boundary_violations.is_empty() {
        out.push_str("### Boundary Violations\n");
        for v in res.boundary_violations.iter().take(15) {
            out.push_str(&format!(
                "- **`{}`**: `{}:{}` -> `{}` (`{:?}`)\n",
                sanitize_md_inline(&v.rule),
                sanitize_md_inline(&v.from_file),
                v.line,
                sanitize_md_inline(&v.to_file),
                v.edge_kind
            ));
        }
        out.push('\n');
    }

    if !res.changed_routes.is_empty() {
        out.push_str("### Changed Routes / Contracts\n");
        for r in res.changed_routes.iter().take(15) {
            out.push_str(&format!(
                "- `{}` (`{}:{}`)\n",
                sanitize_md_inline(&r.name),
                sanitize_md_inline(&r.path),
                r.line_start
            ));
        }
        out.push('\n');
    }

    if !res.untested_changed.is_empty() {
        out.push_str("### Untested Changed Symbols\n");
        for s in res.untested_changed.iter().take(15) {
            out.push_str(&format!(
                "- `{}` ({}) — `{}:{}`\n",
                sanitize_md_inline(&s.name),
                s.kind.as_str(),
                sanitize_md_inline(&s.path),
                s.line_start
            ));
        }
        out.push('\n');
    }

    if !res.top_impacted.is_empty() {
        out.push_str("### Top Downstream Consumers\n");
        for item in res.top_impacted.iter().take(15) {
            out.push_str(&format!(
                "- `[hop {}]` `{}` ({}) — `{}:{}`\n",
                item.hop,
                sanitize_md_inline(&item.name),
                sanitize_md_inline(&item.edge_kind),
                sanitize_md_inline(&item.path),
                item.line_start
            ));
        }
        out.push('\n');
    }

    if !res.affected_tests.is_empty() {
        out.push_str("### Affected Tests\n");
        for t in res.affected_tests.iter().take(20) {
            out.push_str(&format!("- `{}`\n", sanitize_md_inline(t)));
        }
    }

    out
}
