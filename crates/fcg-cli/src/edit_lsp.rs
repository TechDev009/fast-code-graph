use std::path::{Path, PathBuf};
use std::time::Duration;

use fcg_core::FcgError;
use fcg_lsp::{
    check_speculative_edits, LspBroker, LspBrokerConfig, LspDiagnostic, SpeculativeCheckReport,
    VirtualEdit,
};

const CHECK_CONTEXT_LINES: u32 = 3;
const CHECK_DIAG_LIMIT: usize = 50;

pub(crate) struct CheckReport {
    pub(crate) diagnostics: Vec<LspDiagnostic>,
    pub(crate) skipped: Vec<String>,
}

pub(crate) fn run_cli_speculative_gate(
    repo: &Path,
    edits: &[VirtualEdit],
    callers: &[String],
    apply: bool,
    force_verify: bool,
) -> Result<SpeculativeCheckReport, FcgError> {
    let broker = LspBroker::with_user_config(LspBrokerConfig::default());
    let caller_paths: Vec<PathBuf> = callers.iter().map(PathBuf::from).collect();
    let rep = check_speculative_edits(&broker, repo, edits, &caller_paths)
        .map_err(|e| FcgError::InvalidInput(format!("--verify-lsp failed [{}]: {e}", e.code())))?;
    if rep.blocks_apply(apply, force_verify) {
        return Err(FcgError::InvalidInput(format!(
            "--verify-lsp blocked --apply before writing to disk ({} new error(s))",
            rep.new_errors.len()
        )));
    }
    Ok(rep)
}

pub(crate) fn collect_diff_filtered_diagnostics(
    repo: &Path,
    targets: &[(String, Vec<(u32, u32)>)],
) -> CheckReport {
    let config = LspBrokerConfig {
        init_timeout: Duration::from_secs(10),
        heavy_timeout: Duration::from_secs(8),
        ..LspBrokerConfig::default()
    };
    let broker = LspBroker::with_user_config(config);
    let mut diagnostics = Vec::new();
    let mut skipped = Vec::new();
    for (rel_path, ranges) in targets {
        if ranges.is_empty() {
            continue;
        }
        match broker.diagnostics(repo, Path::new(rel_path), None, CHECK_DIAG_LIMIT) {
            Ok(all) => {
                for d in all {
                    if diag_overlaps_any_range(&d, ranges, CHECK_CONTEXT_LINES) {
                        diagnostics.push(d);
                    }
                }
            }
            Err(err) => {
                skipped.push(format!("{rel_path}: {err}"));
            }
        }
    }
    CheckReport {
        diagnostics,
        skipped,
    }
}

/// Parses hunk new-line ranges from `fcg edit` / `fcg edit --batch` per-op unified hunks
/// (where each hunk header uses pre-edit coordinates, so cumulative line deltas are applied).
pub(crate) fn parse_hunk_new_ranges(diff: &str) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();
    let mut cumulative_delta: i64 = 0;
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            let mut old_count: i64 = 1;
            let mut new_start: Option<i64> = None;
            let mut new_count: i64 = 1;
            for tok in rest.split(' ') {
                if let Some(minus_part) = tok.strip_prefix('-') {
                    if let Some(c) = minus_part.split(',').nth(1) {
                        old_count = c.parse::<i64>().unwrap_or(1);
                    }
                } else if let Some(plus_part) = tok.strip_prefix('+') {
                    let mut parts = plus_part.split(',');
                    new_start = parts.next().and_then(|s| s.parse::<i64>().ok());
                    new_count = parts
                        .next()
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(1);
                }
            }
            if let Some(raw_start) = new_start {
                let shifted_start = (raw_start + cumulative_delta).max(1) as u32;
                let span = new_count.max(1) as u32;
                let end = shifted_start.saturating_add(span.saturating_sub(1));
                ranges.push((shifted_start, end));
                cumulative_delta += new_count - old_count;
            }
        }
    }
    ranges
}

fn diag_overlaps_any_range(diag: &LspDiagnostic, ranges: &[(u32, u32)], context: u32) -> bool {
    let d_start = diag.line;
    let d_end = diag.end_line.max(diag.line);
    ranges.iter().any(|&(r_start, r_end)| {
        let lo = r_start.saturating_sub(context);
        let hi = r_end.saturating_add(context);
        d_start <= hi && d_end >= lo
    })
}

pub(crate) fn print_with_optional_diagnostics(
    mut obj: serde_json::Value,
    report: Option<&CheckReport>,
) {
    if let (Some(rep), Some(map)) = (report, obj.as_object_mut()) {
        if let Ok(diags) = serde_json::to_value(&rep.diagnostics) {
            map.insert("diagnostics".to_owned(), diags);
        }
        if !rep.skipped.is_empty() {
            map.insert(
                "diagnostics_skipped".to_owned(),
                serde_json::json!(rep.skipped),
            );
        }
    }
    println!("{}", serde_json::to_string_pretty(&obj).unwrap_or_default());
}

pub(crate) fn format_check_diagnostics(report: &CheckReport) -> String {
    let mut out = String::new();
    if report.diagnostics.is_empty() && report.skipped.is_empty() {
        out.push_str("lsp check: clean (0 diagnostics in edited range)\n");
        return out;
    }
    if !report.diagnostics.is_empty() {
        out.push_str(&format!(
            "lsp check ({} diagnostic(s) in edited range):\n",
            report.diagnostics.len()
        ));
        for d in &report.diagnostics {
            let code = d
                .code
                .as_deref()
                .map(|c| format!(" [{c}]"))
                .unwrap_or_default();
            out.push_str(&format!(
                "  {}:{}:{} {}{code}: {}\n",
                d.path, d.line, d.col, d.severity, d.message
            ));
        }
    }
    for s in &report.skipped {
        out.push_str(&format!("lsp check skipped ({s})\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunk_parser_and_diagnostic_filter_keep_only_edited_range() {
        let diff = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,4 +12,6 @@\n line\n";
        let ranges = parse_hunk_new_ranges(diff);
        assert_eq!(ranges, vec![(12, 17)]);

        let near = LspDiagnostic {
            path: "src/lib.rs".into(),
            line: 19,
            col: 1,
            end_line: 19,
            end_col: 5,
            severity: "error".into(),
            code: Some("E0308".into()),
            source: Some("rustc".into()),
            message: "mismatched types".into(),
        };
        let far = LspDiagnostic {
            line: 500,
            end_line: 500,
            ..near.clone()
        };
        assert!(diag_overlaps_any_range(&near, &ranges, CHECK_CONTEXT_LINES));
        assert!(!diag_overlaps_any_range(&far, &ranges, CHECK_CONTEXT_LINES));

        // Multi-op same-file diff shifts later hunk start by earlier delta (+7 lines).
        let multi = "@@ -8,7 +8,14 @@\n@@ -78,7 +78,7 @@\n";
        assert_eq!(parse_hunk_new_ranges(multi), vec![(8, 21), (85, 91)]);
    }
}
