use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use fcg_core::Engine;
use serde_json::Value;

use crate::slice_cache::SliceSessionCache;

fn require_allow_edits(allow_edits: bool, tool: &str) -> Result<(), (i64, String)> {
    if allow_edits {
        Ok(())
    } else {
        Err((-32602, format!("{tool} requires `fcg mcp --allow-edits`")))
    }
}

fn parse_lsp_position(args: &Value) -> Result<(&str, u32, u32), (i64, String)> {
    let file = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: path".to_owned()))?;
    let line = args
        .get("line")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or((-32602, "Missing required integer field: line".to_owned()))?;
    let col = args
        .get("col")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(1);
    Ok((file, line, col))
}

fn get_broker(lsp_broker: &OnceLock<fcg_lsp::LspBroker>) -> &fcg_lsp::LspBroker {
    lsp_broker
        .get_or_init(|| fcg_lsp::LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default()))
}

fn parse_edit_op(op_str: &str) -> Result<fcg_core::edit::SymbolEditOp, (i64, String)> {
    fcg_core::edit::SymbolEditOp::parse(op_str).map_err(|e| (-32602, e.to_string()))
}

fn format_lsp_verify_summary(rep: &fcg_lsp::SpeculativeCheckReport) -> String {
    let status = if rep.passed { "PASSED" } else { "FAILED" };
    let mut out = format!(
        "\nlsp_verify: {status} (new_errors={}, baseline_errors={}, files_checked={})",
        rep.new_errors.len(),
        rep.baseline_errors,
        rep.files_checked.len()
    );
    for caveat in rep.caveats() {
        out.push_str(&format!("\n  {caveat}"));
    }
    for d in rep.new_errors.iter().take(12) {
        let code = d
            .code
            .as_deref()
            .map(|c| format!(" [{c}]"))
            .unwrap_or_default();
        out.push_str(&format!(
            "\n  {}:{}:{} {}{code}: {}",
            d.path, d.line, d.col, d.severity, d.message
        ));
    }
    out
}

fn run_speculative_gate(
    broker: &fcg_lsp::LspBroker,
    repo_root: &Path,
    edits: &[fcg_lsp::VirtualEdit],
    callers: &[String],
    apply: bool,
    force_verify: bool,
) -> Result<fcg_lsp::SpeculativeCheckReport, (i64, String)> {
    let caller_paths: Vec<PathBuf> = callers.iter().map(PathBuf::from).collect();
    let rep = fcg_lsp::check_speculative_edits(broker, repo_root, edits, &caller_paths)
        .map_err(|e| (-32000, format!("verifyLsp error [{}]: {e}", e.code())))?;
    if rep.blocks_apply(apply, force_verify) {
        return Err((
            -32000,
            format!(
                "verifyLsp blocked apply before writing to disk ({} new error(s); pass forceVerify=true to override){}",
                rep.new_errors.len(),
                format_lsp_verify_summary(&rep)
            ),
        ));
    }
    Ok(rep)
}

fn render_edit_json<T: serde::Serialize>(
    res: &T,
    verify_report: Option<&fcg_lsp::SpeculativeCheckReport>,
) -> String {
    let mut val = serde_json::to_value(res).unwrap_or(Value::Null);
    if let (Some(rep), Some(map)) = (verify_report, val.as_object_mut()) {
        map.insert(
            "verifyLsp".to_owned(),
            serde_json::to_value(rep).unwrap_or(Value::Null),
        );
    }
    serde_json::to_string_pretty(&val).unwrap_or_default()
}

#[derive(Clone, Copy)]
struct EditFlags {
    force: bool,
    force_verify: bool,
    apply: bool,
    verify_lsp: bool,
    as_json: bool,
}

pub(crate) fn handle_edit_symbol(
    engine: &Engine,
    allow_edits: bool,
    seen_slices: &mut SliceSessionCache,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
    args: &Value,
    as_json: bool,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_edits(allow_edits, "fcg_edit_symbol")?;
    let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
    let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
    let force_verify = args
        .get("forceVerify")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let verify_lsp = args
        .get("verifyLsp")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let flags = EditFlags {
        force,
        force_verify,
        apply,
        verify_lsp,
        as_json,
    };

    if let Some(raw_ops) = args.get("ops").and_then(Value::as_array) {
        return handle_edit_batch(engine, seen_slices, lsp_broker, raw_ops, flags);
    }

    let target = args
        .get("target")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: target (or ops)".to_owned()))?;
    let op_str = args
        .get("op")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: op (or ops)".to_owned()))?;
    let op = parse_edit_op(op_str)?;
    let body = args.get("body").and_then(Value::as_str);
    let expected_hash = args.get("expectedHash").and_then(Value::as_str);

    let verify_report = if verify_lsp {
        let preview = engine
            .preview_edit_buffer(fcg_core::edit::SymbolEditRequest {
                target,
                op,
                body,
                expected_hash,
                force,
                apply: false,
            })
            .map_err(|e| (-32000, format!("edit error: {e}")))?;
        let broker = get_broker(lsp_broker);
        Some(run_speculative_gate(
            broker,
            &engine.paths().repo_root,
            &[fcg_lsp::VirtualEdit {
                path: PathBuf::from(preview.rel_path),
                proposed_text: preview.proposed_text,
            }],
            &preview.caller_files,
            apply,
            force_verify,
        )?)
    } else {
        None
    };

    let res = engine
        .edit_symbol(fcg_core::edit::SymbolEditRequest {
            target,
            op,
            body,
            expected_hash,
            force,
            apply,
        })
        .map_err(|e| (-32000, format!("edit error: {e}")))?;
    if res.applied {
        seen_slices.remove(&res.path);
    }
    let out = if as_json {
        render_edit_json(&res, verify_report.as_ref())
    } else {
        let mode = if res.applied { "applied" } else { "preview" };
        let mut s = format!(
            "edit {} ({mode}): {}#{} (L{}-L{}, {} -> {})\n{}",
            res.op,
            res.path,
            res.symbol,
            res.line_start,
            res.line_end,
            &res.old_hash[..12.min(res.old_hash.len())],
            &res.new_hash[..12.min(res.new_hash.len())],
            res.diff
        );
        if let Some(ref rep) = verify_report {
            s.push_str(&format_lsp_verify_summary(rep));
        }
        s
    };
    Ok((out, None))
}

fn handle_edit_batch(
    engine: &Engine,
    seen_slices: &mut SliceSessionCache,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
    raw_ops: &[Value],
    flags: EditFlags,
) -> Result<(String, Option<usize>), (i64, String)> {
    let mut ops = Vec::with_capacity(raw_ops.len());
    for item in raw_ops {
        let target = item
            .get("target")
            .and_then(Value::as_str)
            .ok_or((-32602, "Batch op missing required field: target".to_owned()))?
            .to_owned();
        let op_str = item
            .get("op")
            .and_then(Value::as_str)
            .ok_or((-32602, "Batch op missing required field: op".to_owned()))?;
        ops.push(fcg_core::edit::BatchEditOp {
            target,
            op: parse_edit_op(op_str)?,
            body: item.get("body").and_then(Value::as_str).map(str::to_owned),
            expected_hash: item
                .get("expectedHash")
                .and_then(Value::as_str)
                .map(str::to_owned),
            force: item
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(flags.force),
        });
    }

    let verify_report = if flags.verify_lsp {
        let preview = engine
            .preview_batch_buffers(fcg_core::edit::BatchEditRequest {
                ops: ops.clone(),
                apply: false,
            })
            .map_err(|e| (-32000, format!("edit batch error: {e}")))?;
        let virtual_edits: Vec<fcg_lsp::VirtualEdit> = preview
            .files
            .into_iter()
            .map(|(rel_path, proposed_text)| fcg_lsp::VirtualEdit {
                path: PathBuf::from(rel_path),
                proposed_text,
            })
            .collect();
        let broker = get_broker(lsp_broker);
        Some(run_speculative_gate(
            broker,
            &engine.paths().repo_root,
            &virtual_edits,
            &preview.caller_files,
            flags.apply,
            flags.force_verify,
        )?)
    } else {
        None
    };

    let res = engine
        .edit_batch(fcg_core::edit::BatchEditRequest {
            ops,
            apply: flags.apply,
        })
        .map_err(|e| (-32000, format!("edit batch error: {e}")))?;
    if res.applied {
        for f in &res.files {
            seen_slices.remove(&f.path);
        }
    }
    let out = if flags.as_json {
        render_edit_json(&res, verify_report.as_ref())
    } else {
        let mode = if res.applied { "applied" } else { "preview" };
        let mut s = format!(
            "edit batch ({mode}): {} op(s) across {} file(s)",
            res.total_ops,
            res.files.len()
        );
        for f in &res.files {
            s.push_str(&format!(
                "\n## {} ({} op(s), {} -> {})\n{}",
                f.path,
                f.ops_count,
                &f.old_hash[..12.min(f.old_hash.len())],
                &f.new_hash[..12.min(f.new_hash.len())],
                f.diff
            ));
        }
        if let Some(ref rep) = verify_report {
            s.push_str(&format_lsp_verify_summary(rep));
        }
        s
    };
    Ok((out, None))
}

pub(crate) fn handle_lsp_rename(
    engine: &Engine,
    allow_edits: bool,
    seen_slices: &mut SliceSessionCache,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
    args: &Value,
    as_json: bool,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_edits(allow_edits, "fcg_lsp_rename")?;
    let (file, line, col) = parse_lsp_position(args)?;
    let new_name = args
        .get("newName")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: newName".to_owned()))?;
    let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
    let broker = get_broker(lsp_broker);
    let res = broker
        .rename(
            &engine.paths().repo_root,
            Path::new(file),
            line,
            col,
            new_name,
            apply,
        )
        .map_err(|e| (-32000, format!("[{}] {e}", e.code())))?;
    if res.applied {
        for f in &res.files {
            seen_slices.remove(&f.path);
        }
        let _ = engine.sync();
    }
    let out = if as_json {
        serde_json::to_string_pretty(&res).unwrap_or_default()
    } else {
        fcg_lsp::format_rename(&res)
    };
    Ok((out, None))
}

pub(crate) fn handle_lsp_definition(
    engine: &Engine,
    allow_edits: bool,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
    args: &Value,
    as_json: bool,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_edits(allow_edits, "fcg_lsp_definition")?;
    let (file, line, col) = parse_lsp_position(args)?;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(25)
        .clamp(1, 200);
    let broker = get_broker(lsp_broker);
    let locs = broker
        .definition(&engine.paths().repo_root, Path::new(file), line, col, limit)
        .map_err(|e| (-32000, format!("[{}] {e}", e.code())))?;
    let out = if as_json {
        serde_json::to_string_pretty(&locs).unwrap_or_default()
    } else {
        fcg_lsp::format_locations(&format!("definition {file}:{line}:{col}"), &locs)
    };
    Ok((out, None))
}

pub(crate) fn handle_lsp_diagnostics(
    engine: &Engine,
    allow_edits: bool,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
    args: &Value,
    as_json: bool,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_edits(allow_edits, "fcg_lsp_diagnostics")?;
    let file = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: path".to_owned()))?;
    let severity = args.get("severity").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let broker = get_broker(lsp_broker);
    let diags = broker
        .diagnostics(&engine.paths().repo_root, Path::new(file), severity, limit)
        .map_err(|e| (-32000, format!("[{}] {e}", e.code())))?;
    let out = if as_json {
        serde_json::to_string_pretty(&diags).unwrap_or_default()
    } else {
        fcg_lsp::format_diagnostics(file, &diags)
    };
    Ok((out, None))
}
