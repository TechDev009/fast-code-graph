use std::io::{self, BufRead, Write};
use std::path::Path;

use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FcgError, FindKind};
use serde_json::{json, Value};

const SERVER_NAME: &str = "fast-code-graph";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL_VERSION: &str = "2024-11-05";

/// Runs the JSON-RPC 2.0 MCP server over stdin/stdout (newline-delimited JSON).
pub fn serve_stdio(repo_root: &Path) -> Result<(), FcgError> {
    let engine = Engine::open(repo_root)?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(resp) = handle_request(&engine, &req) {
            let serialized = serde_json::to_string(&resp).unwrap_or_default();
            writeln!(out, "{serialized}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn handle_request(engine: &Engine, req: &Value) -> Option<Value> {
    let method = req.get("method")?.as_str()?;
    let id = req.get("id")?.clone();

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": SERVER_NAME,
                "version": SERVER_VERSION
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions(engine) })),
        "tools/call" => handle_tool_call(engine, req.get("params")),
        _ => Err((-32601, format!("Method not found: {method}"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    })
}

fn handle_tool_call(engine: &Engine, params: Option<&Value>) -> Result<Value, (i64, String)> {
    let params = params.ok_or((-32602, "Missing params".to_owned()))?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing tool name".to_owned()))?;
    let args = params.get("arguments").unwrap_or(&Value::Null);
    let as_json = args.get("json").and_then(Value::as_bool).unwrap_or(false);
    let mcp_cfg = &engine.config().mcp;

    let text = match name {
        "fcg_status" => {
            let status = engine
                .status()
                .map_err(|e| (-32000, format!("status error: {e}")))?;
            if as_json {
                serde_json::to_string_pretty(&status).unwrap_or_default()
            } else {
                let total_kb = (status.cas_db_bytes
                    + status.manifest_db_bytes
                    + status.graph_csr_bytes
                    + status.trigram_idx_bytes
                    + status.bm25_idx_bytes)
                    / 1024;
                format!(
                    "# fcg_status worktree={} git={}\nfiles={} cas_blobs={} total_kb={} (cas={}KB graph={}KB trigram={}KB bm25={}KB)\ncas={}",
                    status.worktree_id,
                    status.is_git_repo,
                    status.indexed_files,
                    status.cas_blobs,
                    total_kb,
                    status.cas_db_bytes / 1024,
                    status.graph_csr_bytes / 1024,
                    status.trigram_idx_bytes / 1024,
                    status.bm25_idx_bytes / 1024,
                    status.cas_db_path
                )
            }
        }
        "fcg_find" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: query".to_owned()))?;
            let kind = match args.get("kind").and_then(Value::as_str).unwrap_or("all") {
                "symbol" => FindKind::Symbol,
                "file" => FindKind::File,
                "text" => FindKind::Text,
                _ => FindKind::All,
            };
            let path_prefix = args.get("pathPrefix").and_then(Value::as_str);
            let max_tokens = args
                .get("maxTokens")
                .and_then(Value::as_u64)
                .map_or(mcp_cfg.default_find_tokens, |v| v as usize);
            let hits = engine
                .find(query, kind, path_prefix)
                .map_err(|e| (-32000, format!("find error: {e}")))?;
            if as_json {
                serde_json::to_string_pretty(&hits).unwrap_or_default()
            } else {
                engine.format_find(query, &hits, max_tokens)
            }
        }
        "fcg_outline" => {
            let paths: Vec<String> = args
                .get("paths")
                .and_then(Value::as_array)
                .ok_or((-32602, "Missing required array: paths".to_owned()))?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .take(10)
                .collect();
            let depth =
                u8::try_from(args.get("depth").and_then(Value::as_u64).unwrap_or(1)).unwrap_or(1);
            let max_tokens = args
                .get("maxTokens")
                .and_then(Value::as_u64)
                .map_or(mcp_cfg.default_outline_tokens, |v| v as usize);
            let entries = engine
                .outline(&paths, depth)
                .map_err(|e| (-32000, format!("outline error: {e}")))?;
            if as_json {
                serde_json::to_string_pretty(&entries).unwrap_or_default()
            } else {
                engine.format_outline(&entries, max_tokens)
            }
        }
        "fcg_impact" => {
            let target = args
                .get("target")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: target".to_owned()))?;
            let direction = match args
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("callers")
            {
                "callees" => ImpactDirection::Callees,
                "both" => ImpactDirection::Both,
                _ => ImpactDirection::Callers,
            };
            let hops =
                u8::try_from(args.get("hops").and_then(Value::as_u64).unwrap_or(2)).unwrap_or(2);
            let include_tests = args
                .get("includeTests")
                .and_then(Value::as_bool)
                .unwrap_or(mcp_cfg.include_tests_by_default);
            let max_tokens = args
                .get("maxTokens")
                .and_then(Value::as_u64)
                .map_or(mcp_cfg.default_impact_tokens, |v| v as usize);
            let (hits, hidden_tests) = engine
                .impact(target, direction, hops, include_tests)
                .map_err(|e| (-32000, format!("impact error: {e}")))?;
            if as_json {
                serde_json::to_string_pretty(&hits).unwrap_or_default()
            } else {
                engine.format_impact(target, hops, &hits, hidden_tests, max_tokens)
            }
        }
        "fcg_slice" => {
            let spans: Vec<String> = args
                .get("spans")
                .and_then(Value::as_array)
                .ok_or((-32602, "Missing required array: spans".to_owned()))?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .take(8)
                .collect();
            let context_lines = u32::try_from(
                args.get("contextLines")
                    .and_then(Value::as_u64)
                    .unwrap_or(2),
            )
            .unwrap_or(2);
            let max_tokens = args
                .get("maxTokens")
                .and_then(Value::as_u64)
                .map_or(mcp_cfg.default_slice_tokens, |v| v as usize);
            let slices = engine
                .slice(&spans, context_lines)
                .map_err(|e| (-32000, format!("slice error: {e}")))?;
            if as_json {
                serde_json::to_string_pretty(&slices).unwrap_or_default()
            } else {
                engine.format_slice(&slices, max_tokens)
            }
        }
        _ => return Err((-32602, format!("Unknown tool: {name}"))),
    };

    Ok(json!({
        "content": [{ "type": "text", "text": text }]
    }))
}

fn read_only_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn tool_definitions(engine: &Engine) -> Value {
    let ann = read_only_annotations();
    let mcp = &engine.config().mcp;
    json!([
        {
            "name": "fcg_find",
            "description": "Hybrid symbol + trigram full-text search across all indexed text files with a hard token budget.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Symbol name, path fragment, or literal text to search." },
                    "kind": { "type": "string", "enum": ["all", "symbol", "file", "text"], "default": "all" },
                    "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                    "maxTokens": { "type": "integer", "default": mcp.default_find_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["query"]
            }
        },
        {
            "name": "fcg_outline",
            "description": "Return compact file skeletons (signatures and line ranges only, no bodies) for 1-10 files.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 10 },
                    "depth": { "type": "integer", "enum": [1, 2], "default": 1 },
                    "maxTokens": { "type": "integer", "default": mcp.default_outline_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["paths"]
            }
        },
        {
            "name": "fcg_impact",
            "description": "Ranked blast radius (callers/callees/importers) for a symbol, file, or git diff ref.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Symbol name, repo-relative path, or git:<ref>." },
                    "direction": { "type": "string", "enum": ["callers", "callees", "both"], "default": "callers" },
                    "hops": { "type": "integer", "default": 2, "minimum": 1, "maximum": 4 },
                    "includeTests": { "type": "boolean", "default": mcp.include_tests_by_default },
                    "maxTokens": { "type": "integer", "default": mcp.default_impact_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["target"]
            }
        },
        {
            "name": "fcg_slice",
            "description": "Read exact line spans (path:start-end, path:line, path#SymbolName, or bare SymbolName) for 1-8 locations instead of full files.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "spans": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 8 },
                    "contextLines": { "type": "integer", "default": 2, "minimum": 0, "maximum": 10 },
                    "maxTokens": { "type": "integer", "default": mcp.default_slice_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["spans"]
            }
        },
        {
            "name": "fcg_status",
            "description": "Show worktree ID, shared CAS path, indexed file count, and index size on disk.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "json": { "type": "boolean", "default": false }
                }
            }
        }
    ])
}
