use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use fcg_core::edit::{
    BatchEditRequest, BatchEditResult, SymbolEditOp, SymbolEditRequest, SymbolEditResult,
    MAX_BATCH_JSON_BYTES,
};
use fcg_core::{Engine, FcgError};
use fcg_lsp::{SpeculativeCheckReport, VirtualEdit};

use crate::edit_lsp::{
    collect_diff_filtered_diagnostics, format_check_diagnostics, parse_hunk_new_ranges,
    print_with_optional_diagnostics, run_cli_speculative_gate, CheckReport,
};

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
        /// Run in-memory speculative LSP typechecking before writing; blocks --apply on new errors.
        #[arg(long)]
        verify_lsp: bool,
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
        #[arg(long)]
        verify_lsp: bool,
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
        #[arg(long)]
        verify_lsp: bool,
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
        /// Apply even when --verify-lsp reports new errors (independent of --force).
        #[arg(long)]
        force_verify: bool,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        check: bool,
        #[arg(long)]
        verify_lsp: bool,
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
        /// Run in-memory speculative LSP typechecking before writing; blocks --apply on new errors.
        #[arg(long)]
        verify_lsp: bool,
        /// Apply even when --verify-lsp reports new errors.
        #[arg(long)]
        force_verify: bool,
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
            verify_lsp,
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
                false,
                apply,
                check,
                verify_lsp,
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
            verify_lsp,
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
                false,
                apply,
                check,
                verify_lsp,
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
            verify_lsp,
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
                false,
                apply,
                check,
                verify_lsp,
                json,
            )
        }
        EditAction::Delete {
            target,
            expected_hash,
            force,
            force_verify,
            apply,
            check,
            verify_lsp,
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
            force_verify,
            apply,
            check,
            verify_lsp,
            json,
        ),
        EditAction::Batch {
            file,
            apply,
            check,
            verify_lsp,
            force_verify,
            path,
            json,
        } => exec_batch(
            &path,
            no_sync,
            &file,
            apply,
            check,
            verify_lsp,
            force_verify,
            json,
        ),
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
    force_verify: bool,
    apply: bool,
    check: bool,
    verify_lsp: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let verify_report = if verify_lsp {
        let preview = engine.preview_edit_buffer(SymbolEditRequest {
            target,
            op,
            body: body.as_deref(),
            expected_hash: expected_hash.as_deref(),
            force,
            apply: false,
        })?;
        let edits = [VirtualEdit {
            path: PathBuf::from(preview.rel_path),
            proposed_text: preview.proposed_text,
        }];
        Some(run_cli_speculative_gate(
            &engine.paths().repo_root,
            &edits,
            &preview.caller_files,
            apply,
            force_verify,
        )?)
    } else {
        None
    };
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
        verify_report.as_ref(),
        as_json,
    );
    Ok(())
}

// 1:1 mapping from CLI batch flags.
#[allow(clippy::too_many_arguments)]
fn exec_batch(
    repo: &Path,
    no_sync: bool,
    file: &str,
    apply: bool,
    check: bool,
    verify_lsp: bool,
    force_verify: bool,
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
    let verify_report = if verify_lsp {
        let preview = engine.preview_batch_buffers(BatchEditRequest {
            ops: req.ops.clone(),
            apply: false,
        })?;
        let edits: Vec<VirtualEdit> = preview
            .files
            .into_iter()
            .map(|(rel_path, proposed_text)| VirtualEdit {
                path: PathBuf::from(rel_path),
                proposed_text,
            })
            .collect();
        Some(run_cli_speculative_gate(
            &engine.paths().repo_root,
            &edits,
            &preview.caller_files,
            apply,
            force_verify,
        )?)
    } else {
        None
    };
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
        verify_report.as_ref(),
        as_json,
    );
    Ok(())
}

// Shared single-file and batch edit output emitter.
#[allow(clippy::too_many_arguments)]
fn emit_edit_output(
    engine: &Engine,
    op: &str,
    mut json_val: Option<serde_json::Value>,
    rendered: String,
    baseline: usize,
    apply: bool,
    check: bool,
    diagnostics: Option<&CheckReport>,
    verify_report: Option<&SpeculativeCheckReport>,
    as_json: bool,
) {
    if as_json {
        if let (Some(rep), Some(serde_json::Value::Object(map))) = (verify_report, &mut json_val) {
            if let Ok(v) = serde_json::to_value(rep) {
                map.insert("verify_lsp".to_owned(), v);
            }
        }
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
        if let Some(rep) = verify_report {
            let status = if rep.passed { "PASSED" } else { "FAILED" };
            println!(
                "lsp verify: {status} (new_errors={}, baseline_errors={}, files_checked={})",
                rep.new_errors.len(),
                rep.baseline_errors,
                rep.files_checked.len()
            );
            for caveat in rep.caveats() {
                println!("  {caveat}");
            }
        }
        if let Some(diags) = diagnostics {
            print!("{}", format_check_diagnostics(diags));
        } else if check && !apply {
            println!("lsp check: skipped (pass --apply to run diagnostics on disk)");
        }
    }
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
