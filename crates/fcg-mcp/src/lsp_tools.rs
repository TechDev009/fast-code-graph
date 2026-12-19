use std::path::Path;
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

pub(crate) fn handle_edit_symbol(
    engine: &Engine,
    allow_edits: bool,
    seen_slices: &mut SliceSessionCache,
    args: &Value,
    as_json: bool,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_edits(allow_edits, "fcg_edit_symbol")?;
    let target = args
        .get("target")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: target".to_owned()))?;
    let op_str = args
        .get("op")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: op".to_owned()))?;
    let op = match op_str {
        "replace" => fcg_core::edit::SymbolEditOp::Replace,
        "insert_before" => fcg_core::edit::SymbolEditOp::InsertBefore,
        "insert_after" => fcg_core::edit::SymbolEditOp::InsertAfter,
        "delete" => fcg_core::edit::SymbolEditOp::Delete,
        other => {
            return Err((
                -32602,
                format!(
                    "Invalid op `{other}` (expected replace|insert_before|insert_after|delete)"
                ),
            ))
        }
    };
    let body = args.get("body").and_then(Value::as_str);
    let expected_hash = args.get("expectedHash").and_then(Value::as_str);
    let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
    let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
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
        serde_json::to_string_pretty(&res).unwrap_or_default()
    } else {
        let mode = if res.applied { "applied" } else { "preview" };
        format!(
            "edit {} ({mode}): {}#{} (L{}-L{}, {} -> {})\n{}",
            res.op,
            res.path,
            res.symbol,
            res.line_start,
            res.line_end,
            &res.old_hash[..12.min(res.old_hash.len())],
            &res.new_hash[..12.min(res.new_hash.len())],
            res.diff
        )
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
