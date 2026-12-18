use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Subcommand;
use fcg_core::edit::{
    BatchEditRequest, BatchEditResult, SymbolEditOp, SymbolEditRequest, SymbolEditResult,
    MAX_BATCH_JSON_BYTES,
};
use fcg_core::{Engine, FcgError};
use fcg_lsp::{LspBroker, LspBrokerConfig, LspDiagnostic};

const CHECK_CONTEXT_LINES: u32 = 3;
const CHECK_DIAG_LIMIT: usize = 50;

#[derive(Debug, Subcommand)]
pub enum EditAction {
    /// Replace a symbol's entire AST span (`path#Symbol` or unique `Symbol`).
    Replace {
        /// Target symbol (`path#Symbol` or unique `Symbol`).
        target: String,
        /// Replacement source text (or use `--body-file` / `--stdin`).
        #[arg(long)]
        body: Option<String>,
        /// Read replacement source text from a file.
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Read replacement source text from stdin.
        #[arg(long)]
        stdin: bool,
        /// Optional blake3 file hash guard (rejects edit if file changed since read).
        #[arg(long)]
        expected_hash: Option<String>,
        /// Commit the edit atomically to disk (defaults to read-only diff preview).
        #[arg(long)]
        apply: bool,
        /// After applying, run diff-filtered LSP diagnostics on the edited span(s).
        #[arg(long)]
        check: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Insert source text immediately before a symbol (`path#Symbol` or unique `Symbol`).
    InsertBefore {
        target: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        expected_hash: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        check: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Insert source text immediately after a symbol (`path#Symbol` or unique `Symbol`).
    InsertAfter {
        target: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        expected_hash: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        check: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Delete a symbol's entire AST span (`path#Symbol` or unique `Symbol`).
    Delete {
        target: String,
        #[arg(long)]
        expected_hash: Option<String>,
        /// Override safe-delete check when incoming graph references exist.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        check: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Apply a declarative JSON batch of symbolic edits atomically (`<file>` or `-` for stdin).
    Batch {
        /// Path to JSON batch request file, or `-` to read from stdin.
        file: String,
        /// Commit all validated edits atomically (defaults to read-only diff preview).
        #[arg(long)]
        apply: bool,
        /// After applying, run diff-filtered LSP diagnostics on the edited span(s).
        #[arg(long)]
        check: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

pub fn run_edit(action: EditAction, no_sync: bool) -> Result<(), FcgError> {
    match action {
        EditAction::Replace {
            target,
            body,
            body_file,
            stdin,
            expected_hash,
            apply,
            check,
            path,
            json,
        } => {
            let content = resolve_body(body, body_file.as_deref(), stdin)?;
            exec_edit(
                &path,
                no_sync,
                SymbolEditOp::Replace,
                &target,
                Some(content),
                expected_hash,
                false,
                apply,
                check,
                json,
            )
        }
        EditAction::InsertBefore {
            target,
            body,
            body_file,
            stdin,
            expected_hash,
            apply,
            check,
            path,
            json,
        } => {
            let content = resolve_body(body, body_file.as_deref(), stdin)?;
            exec_edit(
                &path,
                no_sync,
                SymbolEditOp::InsertBefore,
                &target,
                Some(content),
                expected_hash,
                false,
                apply,
                check,
                json,
            )
        }
        EditAction::InsertAfter {
            target,
            body,
            body_file,
            stdin,
            expected_hash,
            apply,
            check,
            path,
            json,
        } => {
            let content = resolve_body(body, body_file.as_deref(), stdin)?;
            exec_edit(
                &path,
                no_sync,
                SymbolEditOp::InsertAfter,
                &target,
                Some(content),
                expected_hash,
                false,
                apply,
                check,
                json,
            )
        }
        EditAction::Delete {
            target,
            expected_hash,
            force,
            apply,
            check,
            path,
            json,
        } => exec_edit(
            &path,
            no_sync,
            SymbolEditOp::Delete,
            &target,
            None,
            expected_hash,
            force,
            apply,
            check,
            json,
        ),
        EditAction::Batch {
            file,
            apply,
            check,
            path,
            json,
        } => exec_batch(&path, no_sync, &file, apply, check, json),
    }
}

fn read_bounded_utf8(path: Option<&Path>, max_bytes: u64, label: &str) -> Result<String, FcgError> {
    let mut buf = Vec::new();
    match path {
        Some(p) => {
            let meta = fs::metadata(p)?;
            if !meta.is_file() {
                return Err(FcgError::InvalidInput(format!(
                    "{label} is not a regular file: {}",
                    p.display()
                )));
            }
            fs::File::open(p)?
                .take(max_bytes + 1)
                .read_to_end(&mut buf)?
        }
        None => io::stdin()
            .lock()
            .take(max_bytes + 1)
            .read_to_end(&mut buf)?,
    };
    if buf.len() as u64 > max_bytes {
        return Err(FcgError::InvalidInput(format!(
            "{label} exceeds {max_bytes} bytes"
        )));
    }
    String::from_utf8(buf)
        .map_err(|_| FcgError::InvalidInput(format!("{label} is not valid UTF-8")))
}

fn resolve_body(
    body: Option<String>,
    body_file: Option<&Path>,
    read_stdin: bool,
) -> Result<String, FcgError> {
    const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;
    if let Some(b) = body {
        return Ok(b);
    }
    if let Some(path) = body_file {
        return read_bounded_utf8(Some(path), MAX_BODY_BYTES, "body file");
    }
    if read_stdin {
        return read_bounded_utf8(None, MAX_BODY_BYTES, "stdin body");
    }
    Err(FcgError::InvalidInput(
        "provide replacement text via --body, --body-file, or --stdin".into(),
    ))
}

// 1:1 mapping from CLI edit subcommand flags.
#[allow(clippy::too_many_arguments)]
fn exec_edit(
    repo: &Path,
    no_sync: bool,
    op: SymbolEditOp,
    target: &str,
    body: Option<String>,
    expected_hash: Option<String>,
    force: bool,
    apply: bool,
    check: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let res = engine.edit_symbol(SymbolEditRequest {
        target,
        op,
        body: body.as_deref(),
        expected_hash: expected_hash.as_deref(),
        force,
        apply,
    })?;
    let diagnostics = if check && apply {
        let targets = vec![(res.path.clone(), parse_hunk_new_ranges(&res.diff))];
        Some(collect_diff_filtered_diagnostics(repo, &targets))
    } else {
        None
    };
    let baseline = crate::baseline_tokens_for_paths(&engine, std::iter::once(res.path.as_str()));
    emit_edit_output(
        &engine,
        "edit",
        serde_json::to_value(&res).ok(),
        format_edit_result(&res),
        baseline,
        apply,
        check,
        diagnostics.as_ref(),
        as_json,
    );
    Ok(())
}

fn exec_batch(
    repo: &Path,
    no_sync: bool,
    file: &str,
    apply: bool,
    check: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let raw = if file == "-" {
        read_bounded_utf8(None, MAX_BATCH_JSON_BYTES as u64, "batch stdin")?
    } else {
        read_bounded_utf8(
            Some(Path::new(file)),
            MAX_BATCH_JSON_BYTES as u64,
            "batch file",
        )?
    };
    let mut req: BatchEditRequest = serde_json::from_str(&raw)
        .map_err(|e| FcgError::InvalidInput(format!("invalid batch JSON: {e}")))?;
    req.apply = apply;
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let res = engine.edit_batch(req)?;
    let diagnostics = if check && apply {
        let targets: Vec<(String, Vec<(u32, u32)>)> = res
            .files
            .iter()
            .map(|f| (f.path.clone(), parse_hunk_new_ranges(&f.diff)))
            .collect();
        Some(collect_diff_filtered_diagnostics(repo, &targets))
    } else {
        None
    };
    let baseline =
        crate::baseline_tokens_for_paths(&engine, res.files.iter().map(|f| f.path.as_str()));
    emit_edit_output(
        &engine,
        "edit_batch",
        serde_json::to_value(&res).ok(),
        format_batch_result(&res),
        baseline,
        apply,
        check,
        diagnostics.as_ref(),
        as_json,
    );
    Ok(())
}

// Shared single-file and batch edit output emitter.
#[allow(clippy::too_many_arguments)]
fn emit_edit_output(
    engine: &Engine,
    op: &str,
    json_val: Option<serde_json::Value>,
    rendered: String,
    baseline: usize,
    apply: bool,
    check: bool,
    diagnostics: Option<&CheckReport>,
    as_json: bool,
) {
    if as_json {
        let emitted = json_val
            .as_ref()
            .and_then(|v| serde_json::to_string_pretty(v).ok())
            .map_or(0, |s| fcg_core::budget::estimate_tokens(&s));
        engine.record_stat(op, emitted, baseline);
        if let Some(val) = json_val {
            print_with_optional_diagnostics(val, diagnostics);
        }
    } else {
        engine.record_stat(op, fcg_core::budget::estimate_tokens(&rendered), baseline);
        print!("{rendered}");
        if let Some(diags) = diagnostics {
            print!("{}", format_check_diagnostics(diags));
        } else if check && !apply {
            println!("lsp check: skipped (pass --apply to run diagnostics on disk)");
        }
    }
}

struct CheckReport {
    diagnostics: Vec<LspDiagnostic>,
    skipped: Vec<String>,
}

fn collect_diff_filtered_diagnostics(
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
fn parse_hunk_new_ranges(diff: &str) -> Vec<(u32, u32)> {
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

fn print_with_optional_diagnostics(mut obj: serde_json::Value, report: Option<&CheckReport>) {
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

fn format_check_diagnostics(report: &CheckReport) -> String {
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

fn format_edit_result(res: &SymbolEditResult) -> String {
    let mode = if res.applied { "applied" } else { "preview" };
    let mut out = format!(
        "edit {} ({mode}): {}#{} (L{}-L{}, {} -> {})\n",
        res.op,
        res.path,
        res.symbol,
        res.line_start,
        res.line_end,
        &res.old_hash[..12.min(res.old_hash.len())],
        &res.new_hash[..12.min(res.new_hash.len())]
    );
    out.push_str(&res.diff);
    out
}

fn format_batch_result(res: &BatchEditResult) -> String {
    let mode = if res.applied { "applied" } else { "preview" };
    let mut out = format!(
        "edit batch ({mode}): {} op(s) across {} file(s)\n",
        res.total_ops,
        res.files.len()
    );
    for f in &res.files {
        out.push_str(&format!(
            "## {} ({} op(s), {} -> {})\n",
            f.path,
            f.ops_count,
            &f.old_hash[..12.min(f.old_hash.len())],
            &f.new_hash[..12.min(f.new_hash.len())]
        ));
        out.push_str(&f.diff);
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
        let multi = "@@ -8,7 +8,14 @@
@@ -78,7 +78,7 @@
";
        assert_eq!(parse_hunk_new_ranges(multi), vec![(8, 21), (85, 91)]);
    }
}
