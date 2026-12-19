use std::collections::HashSet;

use serde::Serialize;

use crate::budget::BudgetedWriter;
use crate::config::BoundaryRule;
use crate::error::FcgError;
use crate::graph::{CodeGraph, ImpactDirection, ImpactHit};
use crate::health::{check_boundaries, BoundaryViolation};
use crate::ids::SymbolId;
use crate::ir::SymbolKind;
use crate::seeds::resolve_graph_seeds_filtered;

const MAX_REUSE_SIGNATURES: usize = 20;
const MAX_IMPACT_ROWS: usize = 40;
const MAX_PLAN_TOKENS: usize = 8_000;

/// Compact symbol signature entry included in a `fcg plan` design brief.
#[derive(Debug, Clone, Serialize)]
pub struct PlanSignature {
    pub file: String,
    pub name: String,
    pub kind: String,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
}

/// Token-budgeted pre-edit design brief for a target symbol or file.
#[derive(Debug, Clone, Serialize)]
pub struct DesignPlan {
    pub target: String,
    pub target_files: Vec<String>,
    pub boundary_rules_checked: usize,
    pub boundary_violations: Vec<BoundaryViolation>,
    pub reuse_signatures: Vec<PlanSignature>,
    pub impact: Vec<ImpactHit>,
    pub hidden_tests: usize,
    pub affected_tests: Vec<String>,
}

/// Builds a compact, read-only design brief directly from the zero-copy `CodeGraph`.
pub fn build_design_plan(
    graph: &CodeGraph,
    rules: &[BoundaryRule],
    target: &str,
    hops: u8,
    include_tests: bool,
) -> Result<DesignPlan, FcgError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(FcgError::InvalidInput(
            "fcg plan requires a non-empty target symbol or file path".into(),
        ));
    }
    let capped_hops = hops.clamp(1, 3);
    let seeds = resolve_graph_seeds_filtered(graph, trimmed, include_tests);
    let mut target_file_set: HashSet<String> = HashSet::new();
    let mut target_fids = HashSet::new();

    for &sid in &seeds {
        if let Some(sym) = graph.symbol(sid) {
            target_fids.insert(sym.file_id);
            if let Some(p) = graph.file_path(sym.file_id) {
                target_file_set.insert(p.to_owned());
            }
        }
    }

    let mut target_files: Vec<String> = target_file_set.iter().cloned().collect();
    target_files.sort();

    let mut reuse_signatures: Vec<PlanSignature> = Vec::new();
    if !target_fids.is_empty() {
        for idx in 0..graph.symbol_count() {
            if reuse_signatures.len() >= MAX_REUSE_SIGNATURES {
                break;
            }
            let sid = SymbolId::from_index(idx);
            let Some(sym) = graph.symbol(sid) else {
                continue;
            };
            if !target_fids.contains(&sym.file_id) {
                continue;
            }
            if matches!(
                sym.kind,
                SymbolKind::File | SymbolKind::Heading | SymbolKind::ConfigKey
            ) {
                continue;
            }
            let Some(file) = graph.file_path(sym.file_id) else {
                continue;
            };
            reuse_signatures.push(PlanSignature {
                file: file.to_owned(),
                name: sym.name.to_owned(),
                kind: sym.kind.as_str().to_owned(),
                line_start: sym.line_start,
                line_end: sym.line_end,
                signature: sym.signature.to_owned(),
            });
        }
    }

    let boundary_res = check_boundaries(
        graph,
        rules,
        (!target_file_set.is_empty()).then_some(&target_file_set),
    )?;

    let (mut impact, hidden_tests) = if seeds.is_empty() {
        (Vec::new(), 0)
    } else {
        graph.impact(&seeds, ImpactDirection::Both, capped_hops, include_tests)
    };
    impact.truncate(MAX_IMPACT_ROWS);

    let fid_vec: Vec<_> = target_fids.into_iter().collect();
    let affected = if fid_vec.is_empty() {
        Vec::new()
    } else {
        let res = graph.affected_tests(&fid_vec, 4);
        let mut files: Vec<String> = res
            .direct
            .into_iter()
            .chain(res.transitive)
            .map(|t| t.file_path)
            .collect();
        files.sort();
        files.dedup();
        files
    };

    Ok(DesignPlan {
        target: trimmed.to_owned(),
        target_files,
        boundary_rules_checked: boundary_res.rules_checked,
        boundary_violations: boundary_res.violations,
        reuse_signatures,
        impact,
        hidden_tests,
        affected_tests: affected,
    })
}

/// Formats a `DesignPlan` within a hard token ceiling (`max_tokens`, capped at `8000`).
pub fn format_design_plan(plan: &DesignPlan, max_tokens: usize) -> String {
    let ceiling = max_tokens.clamp(128, MAX_PLAN_TOKENS);
    let header = format!(
        "PLAN: {} (files={}, sigs={}, impact={}, boundaries={}/{} violations, tests={})",
        plan.target,
        plan.target_files.len(),
        plan.reuse_signatures.len(),
        plan.impact.len(),
        plan.boundary_violations.len(),
        plan.boundary_rules_checked,
        plan.affected_tests.len()
    );
    let mut w = BudgetedWriter::new(&header, ceiling);

    if !plan.target_files.is_empty() {
        let _ = w.push_line(&format!("FILES: {}", plan.target_files.join(", ")));
    }
    for v in &plan.boundary_violations {
        let line = format!(
            "BOUNDARY VIOLATION [{}]: {}:{} -> {} ({})",
            v.rule, v.from_file, v.line, v.to_file, v.to_symbol
        );
        if !w.push_line(&line) {
            break;
        }
    }
    if !plan.reuse_signatures.is_empty() {
        let _ = w.push_line("REUSE (signatures only):");
        for s in &plan.reuse_signatures {
            let line = format!(
                "  {} | {}:{}-{} | {}",
                s.kind, s.file, s.line_start, s.line_end, s.signature
            );
            if !w.push_line(&line) {
                break;
            }
        }
    }
    if !plan.impact.is_empty() {
        let _ = w.push_line("IMPACT (hop | edge | path:lines | symbol):");
        for h in &plan.impact {
            let line = format!(
                "  {} | {} | {}:{}-{} | {}",
                h.hop, h.edge_kind, h.file_path, h.line_start, h.line_end, h.symbol
            );
            if !w.push_line(&line) {
                break;
            }
        }
    }
    if !plan.affected_tests.is_empty() {
        let _ = w.push_line(&format!("TESTS: {}", plan.affected_tests.join(", ")));
    }
    let footer = (plan.hidden_tests > 0).then(|| {
        format!(
            "{} test callers hidden; pass --include-tests",
            plan.hidden_tests
        )
    });
    w.finish(footer.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_design_plan_respects_budget_and_omits_cleanly() {
        let sigs: Vec<PlanSignature> = (0..18)
            .map(|i| PlanSignature {
                file: "src/lib.rs".into(),
                name: format!("helper_{i}"),
                kind: "fn".into(),
                line_start: i * 10,
                line_end: i * 10 + 8,
                signature: format!("pub fn helper_{i}(arg: &str) -> Result<String, Error>"),
            })
            .collect();
        let plan = DesignPlan {
            target: "helper_0".into(),
            target_files: vec!["src/lib.rs".into()],
            boundary_rules_checked: 2,
            boundary_violations: Vec::new(),
            reuse_signatures: sigs,
            impact: Vec::new(),
            hidden_tests: 3,
            affected_tests: vec!["tests/a.rs".into()],
        };
        let rendered = format_design_plan(&plan, 160);
        assert!(rendered.starts_with("PLAN: helper_0"));
        assert!(rendered.contains("test callers hidden"));
        assert!(rendered.contains("omitted:"));
    }
}
