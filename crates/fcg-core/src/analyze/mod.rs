//! Hybrid AST + CSR graph semantic bug & taint analysis engine (`fcg audit`).

mod rules;
mod security;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::ast_scan::scan_cached;
use crate::budget::BudgetedWriter;
use crate::graph::{CodeGraph, EdgeKind};
use crate::sem_cas::NS_FUNC_SUMMARY;
use crate::{Engine, FcgError};

pub use self::rules::{analyze_file_bytes, FileSemanticSummary};

const MAX_AUDIT_FINDINGS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditSeverity {
    High,
    Medium,
    Low,
}

impl AuditSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "HIGH",
            Self::Medium => "MEDIUM",
            Self::Low => "LOW",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditCategory {
    Taint,
    ErrorHandling,
    Concurrency,
    Security,
}

impl AuditCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Taint => "taint",
            Self::ErrorHandling => "error",
            Self::Concurrency => "concurrency",
            Self::Security => "security",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditFinding {
    pub rule_id: String,
    pub severity: AuditSeverity,
    pub category: AuditCategory,
    pub file_path: String,
    pub line: u32,
    pub col: u32,
    pub symbol: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<String>,
    #[serde(default)]
    pub lsp_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AuditOptions {
    pub path_prefix: Option<String>,
    pub include_tests: bool,
    pub limit: usize,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self {
            path_prefix: None,
            include_tests: false,
            limit: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    pub files_scanned: usize,
    pub findings: Vec<AuditFinding>,
    pub truncated: bool,
    /// Total findings discovered before `--limit` truncation.
    #[serde(default)]
    pub total_findings: usize,
    /// Highest severity across all discovered findings before `--limit` truncation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highest_severity: Option<AuditSeverity>,
}

/// Runs hybrid AST + CSR graph semantic bug and taint analysis across indexed repository files.
pub fn run_audit(engine: &Engine, opts: &AuditOptions) -> Result<AuditReport, FcgError> {
    let graph = engine.load_graph()?;
    let (files_scanned, summaries) = scan_cached(
        engine,
        opts.path_prefix.as_deref(),
        opts.include_tests,
        NS_FUNC_SUMMARY,
        analyze_file_bytes,
    )?;

    let mut findings: Vec<AuditFinding> = Vec::new();
    let mut lock_orders: Vec<(String, String, String, u32)> = Vec::new();
    let mut sink_funcs: HashMap<(String, String), (u32, String)> = HashMap::new();
    let mut source_callers: Vec<(String, u32, String, String)> = Vec::new();

    for (rel_path, summary) in summaries {
        findings.extend(summary.findings);
        for (a, b, line) in summary.lock_pairs {
            lock_orders.push((a, b, rel_path.clone(), line));
        }
        for (func_name, line, sink) in summary.param_to_sink_funcs {
            sink_funcs.insert((rel_path.clone(), func_name), (line, sink));
        }
        for (line, caller_sym, callee_name) in summary.tainted_calls {
            source_callers.push((rel_path.clone(), line, caller_sym, callee_name));
        }
    }

    // Interprocedural 1-hop taint propagation across CSR call edges.
    propagate_interprocedural_taint(&graph, &source_callers, &sink_funcs, &mut findings);

    // Cross-file lock-order cycle detection (`A -> B` and `B -> A`).
    detect_lock_order_cycles(&lock_orders, &mut findings);

    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.file_path.cmp(&b.file_path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });

    let total_findings = findings.len();
    // `AuditSeverity` orders `High < Medium < Low`, so `min()` is the highest severity.
    let highest_severity = findings.iter().map(|f| f.severity).min();

    let cap = opts.limit.clamp(1, MAX_AUDIT_FINDINGS);
    let truncated = findings.len() > cap;
    findings.truncate(cap);

    Ok(AuditReport {
        files_scanned,
        findings,
        truncated,
        total_findings,
        highest_severity,
    })
}

fn propagate_interprocedural_taint(
    graph: &CodeGraph,
    source_callers: &[(String, u32, String, String)],
    sink_funcs: &HashMap<(String, String), (u32, String)>,
    findings: &mut Vec<AuditFinding>,
) {
    let mut seen: HashSet<(String, u32, String)> = HashSet::new();
    for (src_path, call_line, caller_sym, callee_name) in source_callers {
        let Some(fid) = graph.file_id_by_path(src_path) else {
            continue;
        };
        for sid in graph.file_symbol_ids(fid) {
            for edge in graph.outgoing_edges(sid) {
                if edge.line != *call_line
                    || !matches!(edge.kind, EdgeKind::Calls | EdgeKind::TestedBy)
                {
                    continue;
                }
                let Some(target) = graph.symbol(edge.target) else {
                    continue;
                };
                if target.name != *callee_name {
                    continue;
                }
                let Some(target_path) = graph.file_path(target.file_id) else {
                    continue;
                };
                let key = (target_path.to_owned(), target.name.to_owned());
                if let Some((sink_line, sink_name)) = sink_funcs.get(&key) {
                    if seen.insert((src_path.clone(), *call_line, sink_name.clone())) {
                        findings.push(AuditFinding {
                            rule_id: "FCG-TAINT-002".to_owned(),
                            severity: AuditSeverity::High,
                            category: AuditCategory::Taint,
                            file_path: src_path.clone(),
                            line: *call_line,
                            col: 1,
                            symbol: caller_sym.clone(),
                            message: format!(
                                "tainted argument flows into `{callee_name}` -> sink `{sink_name}`"
                            ),
                            trace: vec![
                                format!("{src_path}:{call_line} ({caller_sym})"),
                                format!("{target_path}:{sink_line} ({callee_name} -> {sink_name})"),
                            ],
                            lsp_verified: false,
                            lsp_type: None,
                        });
                    }
                }
            }
        }
    }
}

fn detect_lock_order_cycles(
    lock_orders: &[(String, String, String, u32)],
    findings: &mut Vec<AuditFinding>,
) {
    let mut edges: HashMap<(&str, &str), (&str, u32)> = HashMap::new();
    for (a, b, file, line) in lock_orders {
        if a != b {
            edges
                .entry((a.as_str(), b.as_str()))
                .or_insert((file.as_str(), *line));
        }
    }
    let mut reported: HashSet<(&str, &str)> = HashSet::new();
    for (&(a, b), &(file_a, line_a)) in &edges {
        if let Some(&(file_b, line_b)) = edges.get(&(b, a)) {
            let pair = if a < b { (a, b) } else { (b, a) };
            if reported.insert(pair) {
                findings.push(AuditFinding {
                    rule_id: "FCG-CONC-001".to_owned(),
                    severity: AuditSeverity::High,
                    category: AuditCategory::Concurrency,
                    file_path: file_a.to_owned(),
                    line: line_a,
                    col: 1,
                    symbol: format!("{a} <-> {b}"),
                    message: format!(
                        "inconsistent lock acquisition order: `{a}` -> `{b}` here vs `{b}` -> `{a}` at {file_b}:{line_b}"
                    ),
                    trace: vec![
                        format!("{file_a}:{line_a} ({a} -> {b})"),
                        format!("{file_b}:{line_b} ({b} -> {a})"),
                    ],
                    lsp_verified: false,
                    lsp_type: None,
                });
            }
        }
    }
}

/// Formats an [`AuditReport`] into a compact, token-budgeted CLI/agent briefing.
pub fn format_audit(report: &AuditReport, max_tokens: usize) -> String {
    let header = format!(
        "# fcg_audit files_scanned={} findings={} truncated={}",
        report.files_scanned,
        report.findings.len(),
        report.truncated
    );
    let mut w = BudgetedWriter::new(&header, max_tokens);
    if report.findings.is_empty() {
        let _ = w.push_line("  (no findings)");
        return w.finish(None);
    }
    for f in &report.findings {
        let verified = if f.lsp_verified { " [lsp]" } else { "" };
        let line = format!(
            "  {} {} | {}:{} ({}) | {}{verified}",
            f.severity.as_str(),
            f.rule_id,
            f.file_path,
            f.line,
            f.symbol,
            f.message
        );
        if !w.push_line(&line) {
            return w.finish(Some("narrow with --path-prefix or raise --max-tokens"));
        }
        for step in &f.trace {
            if !w.push_line(&format!("    -> {step}")) {
                return w.finish(Some("narrow with --path-prefix or raise --max-tokens"));
            }
        }
    }
    w.finish(None)
}
