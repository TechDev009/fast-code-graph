use crate::broker::workspace::{Dependents, Workspace};
use std::io::{self, BufReader};
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::broker::{LspBroker, LspBrokerConfig};
use crate::error::LspError;
use crate::framing::{read_jsonl_frame, write_jsonl_frame, MAX_FRAME_BYTES};
use crate::security::canonicalize_root;
use crate::translate::{CallDirection, TypeDirection};

/// Runs a newline-delimited JSON-RPC 2.0 stdio server backed by `LspBroker`.
///
/// Designed for Runrail Desktop (`FcgPool`-style persistent worker) and Runrail Core (TS/Bun).
pub fn serve_stdio(root: &Path) -> Result<(), LspError> {
    serve_with_graph(root, |_, _| Vec::new())
}

pub fn serve_with_graph(root: &Path, dependents: Dependents) -> Result<(), LspError> {
    let canonical_root = canonicalize_root(root)?;
    let mut workspace: Option<Workspace> = None;
    let broker = Arc::new(LspBroker::with_user_config(LspBrokerConfig::default()));

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());

    while let Some(req) = read_jsonl_frame(&mut reader, MAX_FRAME_BYTES)? {
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        if method == "exit" {
            break;
        }

        let result = (|| match method {
            "lsp/workspaceClose" => {
                if let Some(ws) = &workspace {
                    ws.rpc(&canonical_root, "lsp/workspaceDiagnostics", &params)?;
                }
                drop(workspace.take());
                Ok(Value::Null)
            }
            "lsp/workspaceOpen"
            | "lsp/workspaceDiagnostics"
            | "lsp/filesChanged"
            | "lsp/didOpen"
            | "lsp/didSave"
            | "lsp/didChange"
            | "lsp/didClose" => {
                if method == "lsp/workspaceOpen" && workspace.is_none() {
                    workspace = Some(Workspace::start(
                        &canonical_root,
                        broker.clone(),
                        &params,
                        dependents,
                    )?);
                }
                workspace
                    .as_ref()
                    .ok_or_else(|| LspError::Protocol("workspace is closed".into()))?
                    .rpc(&canonical_root, method, &params)
            }
            _ => handle_rpc(&broker, &canonical_root, method, &params),
        })();
        let response = match result {
            Ok(result) => {
                if method == "shutdown" {
                    if let Some(req_id) = id {
                        write_jsonl_frame(
                            &mut stdout.lock(),
                            &json!({ "jsonrpc": "2.0", "id": req_id, "result": result }),
                        )?;
                    }
                    break;
                }
                id.map(|req_id| json!({ "jsonrpc": "2.0", "id": req_id, "result": result }))
            }
            Err(err) => id.map(|req_id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {
                        "code": -32000,
                        "message": err.to_string(),
                        "data": { "code": err.code() }
                    }
                })
            }),
        };

        if let Some(payload) = response {
            write_jsonl_frame(&mut stdout.lock(), &payload)?;
        }
    }

    drop(workspace);
    broker.shutdown_all();
    Ok(())
}

fn handle_rpc(
    broker: &LspBroker,
    canonical_root: &Path,
    method: &str,
    params: &Value,
) -> Result<Value, LspError> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": "1.0",
            "serverInfo": {
                "name": "fcg-lsp",
                "version": env!("CARGO_PKG_VERSION")
            },
            "capabilities": {
                "readOnly": true,
                "methods": [
                    "lsp/workspaceOpen","lsp/workspaceClose","lsp/workspaceDiagnostics",
                    "lsp/filesChanged","lsp/didOpen","lsp/didChange","lsp/didSave","lsp/didClose",
                    "lsp/status",
                    "lsp/definition",
                    "lsp/implementations",
                    "lsp/references",
                    "lsp/hover",
                    "lsp/diagnostics",
                    "lsp/completion",
                    "lsp/signature_help",
                    "lsp/formatting",
                    "lsp/code_actions",
                    "lsp/symbols",
                    "lsp/call_hierarchy",
                    "lsp/type_hierarchy",
                    "lsp/renamePreview"
                ]
            }
        })),
        "shutdown" => {
            broker.shutdown_all();
            Ok(Value::Null)
        }
        "lsp/status" => {
            let status = broker.status(canonical_root)?;
            Ok(serde_json::to_value(status)?)
        }
        "lsp/definition" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let limit = opt_usize(params, "limit", 25).min(200);
            let locs = broker.definition(canonical_root, Path::new(file), line, col, limit)?;
            Ok(serde_json::to_value(locs)?)
        }
        "lsp/implementations" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let limit = opt_usize(params, "limit", 50).min(500);
            let locs = broker.implementations(canonical_root, Path::new(file), line, col, limit)?;
            Ok(serde_json::to_value(locs)?)
        }
        "lsp/references" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let include_decl = params
                .get("includeDeclaration")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let limit = opt_usize(params, "limit", 50).min(500);
            let locs = broker.references(
                canonical_root,
                Path::new(file),
                line,
                col,
                include_decl,
                limit,
            )?;
            Ok(serde_json::to_value(locs)?)
        }
        "lsp/hover" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let hover = broker.hover(canonical_root, Path::new(file), line, col)?;
            Ok(serde_json::to_value(hover)?)
        }
        "lsp/diagnostics" => {
            let file = req_str(params, "path")?;
            let severity = params.get("severity").and_then(Value::as_str);
            let text_override = params.get("text").and_then(Value::as_str);
            let limit = opt_usize(params, "limit", 100).min(500);
            let diags = broker.diagnostics_with_text(
                canonical_root,
                Path::new(file),
                severity,
                limit,
                text_override,
            )?;
            Ok(serde_json::to_value(diags)?)
        }
        "lsp/completion" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let text_override = params.get("text").and_then(Value::as_str);
            let limit = opt_usize(params, "limit", 60).min(200);
            let items = broker.completion(
                canonical_root,
                Path::new(file),
                line,
                col,
                limit,
                text_override,
            )?;
            Ok(serde_json::to_value(items)?)
        }
        "lsp/signature_help" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let text_override = params.get("text").and_then(Value::as_str);
            let help =
                broker.signature_help(canonical_root, Path::new(file), line, col, text_override)?;
            Ok(serde_json::to_value(help)?)
        }
        "lsp/formatting" => {
            let file = req_str(params, "path")?;
            let tab_size = params
                .get("tabSize")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(2);
            let insert_spaces = params
                .get("insertSpaces")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let text_override = params.get("text").and_then(Value::as_str);
            let edits = broker.formatting(
                canonical_root,
                Path::new(file),
                tab_size,
                insert_spaces,
                text_override,
            )?;
            Ok(serde_json::to_value(edits)?)
        }
        "lsp/code_actions" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let end_line = params
                .get("endLine")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(line);
            let end_col = params
                .get("endCol")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(col);
            let limit = opt_usize(params, "limit", 20).min(100);
            let text_override = params.get("text").and_then(Value::as_str);
            let actions = broker.code_actions(
                canonical_root,
                Path::new(file),
                line,
                col,
                end_line,
                end_col,
                limit,
                text_override,
            )?;
            Ok(serde_json::to_value(actions)?)
        }
        "lsp/symbols" => {
            let file = req_str(params, "path")?;
            let limit = opt_usize(params, "limit", 100).min(500);
            let syms = broker.symbols(canonical_root, Path::new(file), limit)?;
            Ok(serde_json::to_value(syms)?)
        }
        "lsp/call_hierarchy" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let direction = params
                .get("direction")
                .and_then(Value::as_str)
                .map(CallDirection::parse)
                .unwrap_or(CallDirection::Incoming);
            let limit = opt_usize(params, "limit", 50).min(200);
            let edges = broker.call_hierarchy(
                canonical_root,
                Path::new(file),
                line,
                col,
                direction,
                limit,
            )?;
            Ok(serde_json::to_value(edges)?)
        }
        "lsp/type_hierarchy" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let direction = params
                .get("direction")
                .and_then(Value::as_str)
                .map(TypeDirection::parse)
                .unwrap_or(TypeDirection::Supertypes);
            let limit = opt_usize(params, "limit", 50).min(200);
            let items = broker.type_hierarchy(
                canonical_root,
                Path::new(file),
                line,
                col,
                direction,
                limit,
            )?;
            Ok(serde_json::to_value(items)?)
        }
        "lsp/renamePreview" => {
            let file = req_str(params, "path")?;
            let line = req_u32(params, "line")?;
            let col = req_u32(params, "col")?;
            let new_name = req_str(params, "newName")?;
            // Strictly read-only preview over stdio JSON-RPC (apply = false).
            let preview =
                broker.rename(canonical_root, Path::new(file), line, col, new_name, false)?;
            Ok(serde_json::to_value(preview)?)
        }
        other => Err(LspError::Protocol(format!("unknown method: {other}"))),
    }
}

fn req_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, LspError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| LspError::InvalidPath(format!("missing required string parameter `{key}`")))
}

fn req_u32(params: &Value, key: &str) -> Result<u32, LspError> {
    let v = params
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| LspError::Protocol(format!("missing required integer parameter `{key}`")))?;
    u32::try_from(v).map_err(|_| LspError::Protocol(format!("parameter `{key}` out of u32 range")))
}

fn opt_usize(params: &Value, key: &str, default: usize) -> usize {
    params
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(default)
        .max(1)
}
