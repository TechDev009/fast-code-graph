use std::path::{Path, PathBuf};

use fcg_core::edit::{SymbolEditOp, SymbolEditRequest};
use fcg_core::{Engine, FcgError};
use fcg_lsp::security::{is_sensitive_rel_path, read_bounded_utf8, MAX_DOCUMENT_BYTES};
use fcg_lsp::{check_speculative_edits, LspBroker, LspBrokerConfig, VirtualEdit};
use serde_json::json;

use crate::semantic_args::{AuditArgs, ClonesArgs, QueryArgs, VerifyEditArgs};

pub(crate) fn run_verify_edit(args: VerifyEditArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let op = SymbolEditOp::parse(&args.op)?;
    let body_owned = match (args.body, args.body_file) {
        (Some(b), _) => Some(b),
        (None, Some(path)) => Some(
            read_bounded_utf8(&path, MAX_DOCUMENT_BYTES)
                .map_err(|e| FcgError::InvalidInput(e.to_string()))?,
        ),
        (None, None) => None,
    };
    let req = SymbolEditRequest {
        target: &args.target,
        op,
        body: body_owned.as_deref(),
        expected_hash: None,
        force: false,
        apply: false,
    };
    let preview = engine.preview_edit_buffer(req.clone())?;
    let root = engine.paths().repo_root.clone();
    let broker = LspBroker::with_user_config(LspBrokerConfig::default());
    let edits = vec![VirtualEdit {
        path: PathBuf::from(&preview.rel_path),
        proposed_text: preview.proposed_text,
    }];
    let callers: Vec<PathBuf> = preview.caller_files.iter().map(PathBuf::from).collect();
    let report = check_speculative_edits(&broker, &root, &edits, &callers)
        .map_err(|e| FcgError::InvalidInput(e.to_string()))?;

    let mut applied = false;
    if args.apply && report.passed {
        let mut apply_req = req;
        apply_req.apply = true;
        apply_req.expected_hash = Some(&preview.result.old_hash);
        let _ = engine.edit_symbol(apply_req)?;
        applied = true;
    }

    if args.json {
        let payload = json!({
            "passed": report.passed,
            "applied": applied,
            "baseline_errors": report.baseline_errors,
            "proposed_errors": report.proposed_errors,
            "files_checked": report.files_checked,
            "new_errors": report.new_errors,
        });
        let out = serde_json::to_string_pretty(&payload)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "# fcg_verify_edit passed={} applied={} baseline_errors={} proposed_errors={} new_errors={}",
            report.passed,
            applied,
            report.baseline_errors,
            report.proposed_errors,
            report.new_errors.len()
        );
        for err in &report.new_errors {
            println!("  {}:{}:{} {}", err.path, err.line, err.col, err.message);
        }
    }
    if !report.passed {
        return Err(FcgError::InvalidInput(format!(
            "speculative LSP verification rejected edit: {} new error(s)",
            report.new_errors.len()
        )));
    }
    Ok(())
}

pub(crate) fn run_audit_cmd(args: AuditArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let mut report = fcg_core::analyze::run_audit(
        &engine,
        &fcg_core::analyze::AuditOptions {
            path_prefix: args.path_prefix,
            include_tests: args.include_tests,
            limit: args.limit,
        },
    )?;

    if args.verify_lsp && !report.findings.is_empty() {
        let root = engine.paths().repo_root.clone();
        let broker = LspBroker::with_user_config(LspBrokerConfig::default());
        let cap = args.max_lsp.clamp(1, 64);
        for finding in report.findings.iter_mut().take(cap) {
            if is_sensitive_rel_path(&finding.file_path) {
                continue;
            }
            if let Ok(Some(hover)) = broker.hover(
                &root,
                Path::new(&finding.file_path),
                finding.line,
                finding.col.max(1),
            ) {
                let first_line = hover.contents.lines().next().unwrap_or("").trim();
                if !first_line.is_empty() {
                    finding.lsp_verified = true;
                    finding.lsp_type = Some(first_line.chars().take(120).collect());
                }
            }
        }
    }

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "{}",
            fcg_core::analyze::format_audit(&report, args.max_tokens)
        );
    }

    let threshold = match (args.fail_on_high, args.fail_on.as_deref()) {
        (_, Some("medium")) => Some("medium"),
        (true, _) | (_, Some("high")) => Some("high"),
        _ => None,
    };
    if let Some(level) = threshold {
        // Check pre-truncation `highest_severity` so `--limit N` can never hide a policy violation.
        let highest = report
            .highest_severity
            .or_else(|| report.findings.iter().map(|f| f.severity).min());
        let violated = matches!(
            (level, highest),
            ("high", Some(fcg_core::analyze::AuditSeverity::High))
                | (
                    "medium",
                    Some(
                        fcg_core::analyze::AuditSeverity::High
                            | fcg_core::analyze::AuditSeverity::Medium,
                    ),
                )
        );
        if violated {
            return Err(FcgError::InvalidInput(format!(
                "audit failed: one or more findings meet or exceed `{}` severity",
                level.to_ascii_uppercase()
            )));
        }
    }
    Ok(())
}

pub(crate) fn run_clones_cmd(args: ClonesArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let report = fcg_core::clones::find_ast_clones(
        &engine,
        &fcg_core::clones::ClonesOptions {
            path_prefix: args.path_prefix,
            include_tests: args.include_tests,
            min_nodes: args.min_nodes,
            limit: args.limit,
            variant_of: args.variant_of,
        },
    )?;

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "{}",
            fcg_core::clones::format_clones(&report, args.max_tokens)
        );
    }
    Ok(())
}

pub(crate) fn run_query_cmd(args: QueryArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let mut report = fcg_core::struct_query::run_struct_query(
        &engine,
        &fcg_core::struct_query::QueryOptions {
            pattern: args.pattern,
            path_prefix: args.path_prefix,
            include_tests: args.include_tests,
            limit: args.limit,
        },
    )?;

    if let Some(ref where_spec) = args.where_type {
        let (var_raw, expected_type) = where_spec.split_once(':').ok_or_else(|| {
            FcgError::InvalidInput("--where-type must be in `$VAR: TypeSubstring` format".into())
        })?;
        let var_name = var_raw.trim();
        let expected_lower = expected_type.trim().to_ascii_lowercase();
        let root = engine.paths().repo_root.clone();
        let broker = LspBroker::with_user_config(LspBrokerConfig::default());
        let cap = args.max_lsp.clamp(1, 64);

        let mut filtered = Vec::new();
        for mut hit in report.hits.into_iter().take(cap) {
            if is_sensitive_rel_path(&hit.file_path) {
                continue;
            }
            let Some(capture) = hit.captures.iter().find(|c| c.name == var_name) else {
                continue;
            };
            if let Ok(Some(hover)) =
                broker.hover(&root, Path::new(&hit.file_path), capture.line, capture.col)
            {
                if hover
                    .contents
                    .to_ascii_lowercase()
                    .contains(&expected_lower)
                {
                    let first_line = hover.contents.lines().next().unwrap_or("").trim();
                    hit.lsp_type = Some(first_line.chars().take(120).collect());
                    filtered.push(hit);
                }
            }
        }
        report.hits = filtered;
    }

    if let Some(ref template) = args.rewrite {
        let rewrites = fcg_core::struct_query::apply_query_rewrite(
            &engine,
            &report.hits,
            template,
            args.apply,
        )?;
        if args.json {
            let out = serde_json::to_string_pretty(&rewrites)
                .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
            println!("{out}");
        } else {
            println!(
                "# fcg_query_rewrite files={} applied={}",
                rewrites.len(),
                args.apply
            );
            for rw in &rewrites {
                println!("## {} ({} replacement(s))", rw.file_path, rw.replacements);
                println!("{}", rw.preview);
            }
        }
        return Ok(());
    }

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "{}",
            fcg_core::struct_query::format_query(&report, args.max_tokens)
        );
    }
    Ok(())
}
