use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::thread;

use fcg_core::{Engine, FcgError};
use serde_json::{json, Value};

use crate::freshness::FreshnessState;
use crate::schema::tool_definitions;
use crate::slice_cache::SliceSessionCache;
use crate::tools::handle_tool_call;
use crate::watcher::start_background_watcher;

const SERVER_NAME: &str = "fast-code-graph";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MCP_WORKER_THREAD_CAP: usize = 4;

/// Configuration options for the MCP stdio server.
#[derive(Debug, Clone, Copy, Default)]
pub struct McpServeOptions {
    /// Expose only the unified `fcg_explore` tool.
    pub explore_only: bool,
    /// Opt-in flag to expose `fcg_edit_symbol`, `fcg_lsp_rename`, `fcg_lsp_definition`, and `fcg_lsp_diagnostics`.
    pub allow_edits: bool,
    /// Opt-in flag to expose read-only `fcg_audit`, `fcg_clones`, and `fcg_query`.
    pub allow_analysis: bool,
}

/// Runs the JSON-RPC 2.0 MCP server over stdin/stdout (newline-delimited JSON) with a
/// non-blocking cold-start background indexer and a debounced OS file watcher.
pub fn serve_stdio(repo_root: &Path) -> Result<(), FcgError> {
    let explore_only = std::env::var("FCG_MCP_EXPLORE_ONLY")
        .map(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes"))
        .unwrap_or(false);
    serve_stdio_with_config(
        repo_root,
        McpServeOptions {
            explore_only,
            allow_edits: false,
            allow_analysis: false,
        },
    )
}

/// Runs the MCP stdio server, optionally exposing only `fcg_explore` (`explore_only = true`).
pub fn serve_stdio_with_options(repo_root: &Path, explore_only: bool) -> Result<(), FcgError> {
    serve_stdio_with_config(
        repo_root,
        McpServeOptions {
            explore_only,
            allow_edits: false,
            allow_analysis: false,
        },
    )
}

/// Runs the MCP stdio server with explicit `McpServeOptions`.
pub fn serve_stdio_with_config(repo_root: &Path, opts: McpServeOptions) -> Result<(), FcgError> {
    fcg_core::limit_worker_threads(MCP_WORKER_THREAD_CAP);
    let engine = Arc::new(Engine::open(repo_root)?);
    let freshness = FreshnessState::default();
    if !engine.is_indexed() {
        freshness.set_initial_indexing(true);
        let bg_engine = Arc::clone(&engine);
        let bg_freshness = freshness.clone();
        let _ = thread::Builder::new()
            .name("fcg-initial-index".to_owned())
            .spawn(move || {
                let seq = bg_freshness.mark_sync_started();
                match bg_engine.sync() {
                    Ok(stats) => bg_freshness.mark_sync_succeeded(seq, stats.elapsed_ms),
                    Err(err) => bg_freshness.mark_sync_failed(err.to_string()),
                }
            });
    }
    let _watcher = start_background_watcher(Arc::clone(&engine), freshness.clone());
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut out = stdout.lock();
    let mut seen_slices = SliceSessionCache::new();
    let lsp_broker: OnceLock<fcg_lsp::LspBroker> = OnceLock::new();
    let mut line_buf: Vec<u8> = Vec::with_capacity(1024);

    loop {
        line_buf.clear();
        let reply = match read_bounded_line(&mut reader, &mut line_buf, MAX_RPC_LINE_BYTES)? {
            LineRead::Eof => break,
            LineRead::Oversized => Some(rpc_error_frame(
                -32600,
                &format!("Request exceeds {MAX_RPC_LINE_BYTES} byte limit"),
            )),
            LineRead::Line => match parse_frame(&line_buf) {
                Ok(None) => None,
                Ok(Some(req)) => handle_request_with_options(
                    &engine,
                    &freshness,
                    opts,
                    &mut seen_slices,
                    &lsp_broker,
                    &req,
                ),
                Err(err) => Some(err),
            },
        };
        if let Some(resp) = reply {
            if let Ok(serialized) = serde_json::to_string(&resp) {
                writeln!(out, "{serialized}")?;
                out.flush()?;
            }
        }
    }
    Ok(())
}

/// JSON-RPC error with a null id, for frames whose request id cannot be known.
pub(crate) fn rpc_error_frame(code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": code, "message": message } })
}

/// `Ok(None)` for a blank line; `Err` carries the JSON-RPC error to send back so clients never wait on a dropped frame.
pub(crate) fn parse_frame(bytes: &[u8]) -> Result<Option<Value>, Value> {
    let line = std::str::from_utf8(bytes)
        .map_err(|_| rpc_error_frame(-32700, "Parse error: request is not valid UTF-8"))?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    serde_json::from_str::<Value>(trimmed)
        .map(Some)
        .map_err(|e| rpc_error_frame(-32700, &format!("Parse error: {e}")))
}

enum LineRead {
    Line,
    Oversized,
    Eof,
}

/// Reads a single newline-delimited JSON-RPC frame bounded to `max_bytes` so malformed
/// unbounded input cannot OOM the MCP server.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<LineRead> {
    let mut oversized = false;
    let mut total_read = 0usize;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            return Ok(if total_read == 0 {
                LineRead::Eof
            } else if oversized {
                LineRead::Oversized
            } else {
                LineRead::Line
            });
        }
        let (consume, found_nl) = match avail.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (avail.len(), false),
        };
        total_read += consume;
        if !oversized {
            if out.len() + consume > max_bytes {
                oversized = true;
                out.clear();
            } else {
                out.extend_from_slice(&avail[..consume]);
            }
        }
        reader.consume(consume);
        if found_nl {
            return Ok(if oversized {
                LineRead::Oversized
            } else {
                LineRead::Line
            });
        }
    }
}

#[cfg(test)]
pub(crate) fn handle_request(
    engine: &Engine,
    freshness: &FreshnessState,
    explore_only: bool,
    seen_slices: &mut SliceSessionCache,
    req: &Value,
) -> Option<Value> {
    let lsp_broker = OnceLock::new();
    handle_request_with_options(
        engine,
        freshness,
        McpServeOptions {
            explore_only,
            allow_edits: false,
            allow_analysis: false,
        },
        seen_slices,
        &lsp_broker,
        req,
    )
}

pub(crate) fn handle_request_with_options(
    engine: &Engine,
    freshness: &FreshnessState,
    opts: McpServeOptions,
    seen_slices: &mut SliceSessionCache,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
    req: &Value,
) -> Option<Value> {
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
        "tools/list" => Ok(json!({ "tools": tool_definitions(engine, opts) })),
        "tools/call" => handle_tool_call(
            engine,
            freshness,
            opts,
            seen_slices,
            lsp_broker,
            req.get("params"),
        ),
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
