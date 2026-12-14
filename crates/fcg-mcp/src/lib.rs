use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use fcg_core::budget::estimate_tokens;
use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FcgError, FindKind, SliceEntry};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};

const SERVER_NAME: &str = "fast-code-graph";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL_VERSION: &str = "2024-11-05";
const WATCH_DEBOUNCE: Duration = Duration::from_millis(250);
const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MIN_MCP_TOKENS: usize = 64;
const MAX_MCP_TOKENS: usize = 32_000;

type SliceSessionCache = HashMap<(String, u32, u32), (u64, usize)>;

struct WatcherGuard {
    stop: Arc<AtomicBool>,
    _watcher: RecommendedWatcher,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for WatcherGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn is_relevant_watch_event(event: &notify::Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    event.paths.iter().any(|p| !is_ignored_watch_path(p))
}

fn is_ignored_watch_path(path: &Path) -> bool {
    let mut saw_git = false;
    for comp in path.components() {
        let Component::Normal(os) = comp else {
            continue;
        };
        let Some(name) = os.to_str() else {
            continue;
        };
        if saw_git {
            // Allow HEAD / refs changes (branch switches, commits) to trigger re-sync;
            // ignore noisy git internals like objects/index.lock/logs.
            return !matches!(name, "HEAD" | "refs");
        }
        if name == ".git" {
            saw_git = true;
            continue;
        }
        if matches!(
            name,
            ".fcg"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | ".next"
                | ".nuxt"
                | "__pycache__"
                | ".venv"
                | "venv"
                | ".turbo"
                | ".cache"
        ) {
            return true;
        }
    }
    saw_git
}

fn start_background_watcher(engine: Arc<Engine>) -> Option<WatcherGuard> {
    let (tx, rx) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res {
            if is_relevant_watch_event(&event) {
                let _ = tx.send(());
            }
        }
    })
    .ok()?;

    if watcher
        .watch(&engine.paths().repo_root, RecursiveMode::Recursive)
        .is_err()
    {
        return None;
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut dirty_since: Option<Instant> = None;
        while !stop_bg.load(Ordering::Relaxed) {
            let wait = match dirty_since {
                Some(t) => WATCH_DEBOUNCE.saturating_sub(t.elapsed()),
                None => Duration::from_millis(250),
            };
            match rx.recv_timeout(wait) {
                Ok(()) => {
                    dirty_since = Some(Instant::now());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(t) = dirty_since {
                        if t.elapsed() >= WATCH_DEBOUNCE {
                            let _ = engine.sync();
                            dirty_since = None;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    Some(WatcherGuard {
        stop,
        _watcher: watcher,
        handle: Some(handle),
    })
}

/// Runs a foreground OS file watcher (`fcg watch`) that keeps the worktree index continuously fresh.
pub fn watch_repo(repo_root: &Path) -> Result<(), FcgError> {
    let engine = Arc::new(Engine::open(repo_root)?);
    let initial = engine.sync()?;
    println!(
        "fcg watch: watching {} ({} files, {} symbols, {} edges in {} ms; Ctrl-C to stop)",
        engine.paths().repo_root.display(),
        initial.files_indexed,
        initial.symbols_indexed,
        initial.edges_indexed,
        initial.elapsed_ms,
    );

    let (tx, rx) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res {
            if is_relevant_watch_event(&event) {
                let _ = tx.send(());
            }
        }
    })
    .map_err(|e| FcgError::InvalidInput(format!("failed to start OS file watcher: {e}")))?;

    watcher
        .watch(&engine.paths().repo_root, RecursiveMode::Recursive)
        .map_err(|e| FcgError::InvalidInput(format!("failed to watch repository: {e}")))?;

    let mut dirty_since: Option<Instant> = None;
    loop {
        let wait = match dirty_since {
            Some(t) => WATCH_DEBOUNCE.saturating_sub(t.elapsed()),
            None => Duration::from_secs(60),
        };
        match rx.recv_timeout(wait) {
            Ok(()) => {
                dirty_since = Some(Instant::now());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(t) = dirty_since {
                    if t.elapsed() >= WATCH_DEBOUNCE {
                        match engine.sync() {
                            Ok(stats) if stats.files_hashed > 0 || stats.cas_misses > 0 => {
                                println!(
                                    "fcg watch: synced {} files ({} changed, {} symbols, {} edges) in {} ms",
                                    stats.files_indexed,
                                    stats.files_hashed,
                                    stats.symbols_indexed,
                                    stats.edges_indexed,
                                    stats.elapsed_ms,
                                );
                            }
                            Ok(_) => {}
                            Err(err) => eprintln!("fcg watch sync error: {err}"),
                        }
                        dirty_since = None;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}

/// Runs the JSON-RPC 2.0 MCP server over stdin/stdout (newline-delimited JSON) with a
/// non-blocking cold-start background indexer and a debounced OS file watcher.
pub fn serve_stdio(repo_root: &Path) -> Result<(), FcgError> {
    let engine = Arc::new(Engine::open(repo_root)?);
    if !engine.is_indexed() {
        let bg_engine = Arc::clone(&engine);
        let _ = thread::Builder::new()
            .name("fcg-initial-index".to_owned())
            .spawn(move || {
                let _ = bg_engine.sync();
            });
    }
    let _watcher = start_background_watcher(Arc::clone(&engine));
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut out = stdout.lock();
    let mut seen_slices = SliceSessionCache::new();
    let mut line_buf: Vec<u8> = Vec::with_capacity(1024);

    loop {
        line_buf.clear();
        match read_bounded_line(&mut reader, &mut line_buf, MAX_RPC_LINE_BYTES)? {
            LineRead::Eof => break,
            LineRead::Oversized => continue,
            LineRead::Line => {}
        }
        let Ok(line) = std::str::from_utf8(&line_buf) else {
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(resp) = handle_request(&engine, &mut seen_slices, &req) {
            let serialized = serde_json::to_string(&resp).unwrap_or_default();
            writeln!(out, "{serialized}")?;
            out.flush()?;
        }
    }
    Ok(())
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

fn parse_max_tokens(args: &Value, default_val: usize) -> usize {
    args.get("maxTokens")
        .and_then(Value::as_u64)
        .map_or(default_val, |v| {
            usize::try_from(v).unwrap_or(MAX_MCP_TOKENS)
        })
        .clamp(MIN_MCP_TOKENS, MAX_MCP_TOKENS)
}

fn handle_request(
    engine: &Engine,
    seen_slices: &mut SliceSessionCache,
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
        "tools/list" => Ok(json!({ "tools": tool_definitions(engine) })),
        "tools/call" => handle_tool_call(engine, seen_slices, req.get("params")),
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

fn handle_tool_call(
    engine: &Engine,
    seen_slices: &mut SliceSessionCache,
    params: Option<&Value>,
) -> Result<Value, (i64, String)> {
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
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_find_tokens);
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
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_outline_tokens);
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
            let bundle = args.get("bundle").and_then(Value::as_bool).unwrap_or(false);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_impact_tokens);
            let (hits, hidden_tests) = engine
                .impact(target, direction, hops, include_tests)
                .map_err(|e| (-32000, format!("impact error: {e}")))?;
            if bundle {
                let slices = if target.starts_with("git:") {
                    Vec::new()
                } else {
                    engine.slice(&[target.to_owned()], 2).unwrap_or_default()
                };
                if as_json {
                    serde_json::to_string_pretty(&json!({
                        "target": target,
                        "slices": slices,
                        "hits": hits,
                        "hidden_tests": hidden_tests,
                    }))
                    .unwrap_or_default()
                } else if slices.is_empty() {
                    engine.format_impact(target, hops, &hits, hidden_tests, max_tokens)
                } else {
                    let slice_budget = (max_tokens * 55 / 100).max(128);
                    let slice_txt = format_slice_deduped(&slices, slice_budget, seen_slices);
                    let impact_budget = max_tokens
                        .saturating_sub(estimate_tokens(&slice_txt))
                        .max(128);
                    let impact_txt =
                        engine.format_impact(target, hops, &hits, hidden_tests, impact_budget);
                    format!("{slice_txt}\n{impact_txt}")
                }
            } else if as_json {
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
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_slice_tokens);
            let slices = engine
                .slice(&spans, context_lines)
                .map_err(|e| (-32000, format!("slice error: {e}")))?;
            if as_json {
                serde_json::to_string_pretty(&slices).unwrap_or_default()
            } else {
                format_slice_deduped(&slices, max_tokens, seen_slices)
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
            "description": "Ranked blast radius (callers/callees/importers) for a symbol, file, or git diff ref. Pass bundle=true to include the target definition body in one call.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Symbol name, repo-relative path, or git:<ref>." },
                    "direction": { "type": "string", "enum": ["callers", "callees", "both"], "default": "callers" },
                    "hops": { "type": "integer", "default": 2, "minimum": 1, "maximum": 4 },
                    "includeTests": { "type": "boolean", "default": mcp.include_tests_by_default },
                    "bundle": { "type": "boolean", "default": false, "description": "Include target symbol definition body alongside impact graph." },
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

fn format_slice_deduped(
    slices: &[SliceEntry],
    max_tokens: usize,
    seen_slices: &mut SliceSessionCache,
) -> String {
    let mut out = String::new();
    let mut omitted = 0usize;
    for s in slices {
        let key = (s.path.clone(), s.line_start, s.line_end);
        let fp = (fnv1a_64_bytes(s.content.as_bytes()), s.content.len());
        let block = if seen_slices.get(&key) == Some(&fp) {
            format!(
                "--- {}:{}-{} (unchanged; already shown earlier in session) ---\n",
                s.path, s.line_start, s.line_end
            )
        } else {
            format!(
                "--- {}:{}-{} ---\n{}",
                s.path, s.line_start, s.line_end, s.content
            )
        };
        if !out.is_empty() && estimate_tokens(&out) + estimate_tokens(&block) > max_tokens {
            omitted += 1;
            continue;
        }
        seen_slices.insert(key, fp);
        out.push_str(&block);
    }
    if omitted > 0 {
        out.push_str(&format!("# omitted: {omitted} spans (raise maxTokens)\n"));
    }
    out
}

fn fnv1a_64_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_session_dedup_detects_unchanged_and_edited_spans() {
        let mut cache = SliceSessionCache::new();
        let entry_v1 = vec![SliceEntry {
            span: "src/lib.rs:1-3".to_owned(),
            path: "src/lib.rs".to_owned(),
            line_start: 1,
            line_end: 3,
            content: "   1 | pub fn hello() {}\n".to_owned(),
        }];
        let first = format_slice_deduped(&entry_v1, 1200, &mut cache);
        assert!(first.contains("pub fn hello()"));

        let second = format_slice_deduped(&entry_v1, 1200, &mut cache);
        assert!(second.contains("unchanged; already shown earlier in session"));
        assert!(!second.contains("pub fn hello()"));

        let entry_v2 = vec![SliceEntry {
            span: "src/lib.rs:1-3".to_owned(),
            path: "src/lib.rs".to_owned(),
            line_start: 1,
            line_end: 3,
            content: "   1 | pub fn hello_v2() {}\n".to_owned(),
        }];
        let third = format_slice_deduped(&entry_v2, 1200, &mut cache);
        assert!(third.contains("pub fn hello_v2()"));
    }

    #[test]
    fn impact_bundle_returns_definition_and_callers_with_session_dedup() {
        let dir = std::env::temp_dir().join(format!(
            "fcg-mcp-bundle-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let src_dir = dir.join("src");
        std::fs::create_dir_all(&src_dir).expect("create temp repo");
        std::fs::write(
            src_dir.join("lib.rs"),
            "pub fn target_fn() -> i32 {\n    42\n}\n\npub fn caller_fn() -> i32 {\n    target_fn()\n}\n",
        )
        .expect("write lib.rs");

        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let mut cache = SliceSessionCache::new();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "fcg_impact",
                "arguments": {
                    "target": "target_fn",
                    "direction": "both",
                    "bundle": true
                }
            }
        });

        let resp1 = handle_request(&engine, &mut cache, &req).expect("first response");
        let text1 = resp1["result"]["content"][0]["text"]
            .as_str()
            .expect("text1");
        assert!(text1.contains("pub fn target_fn()"), "text1={text1}");
        assert!(text1.contains("# fcg_impact"), "text1={text1}");
        assert!(text1.contains("caller_fn"), "text1={text1}");

        let resp2 = handle_request(&engine, &mut cache, &req).expect("second response");
        let text2 = resp2["result"]["content"][0]["text"]
            .as_str()
            .expect("text2");
        assert!(
            text2.contains("unchanged; already shown earlier in session"),
            "text2={text2}"
        );
        assert!(text2.contains("caller_fn"), "text2={text2}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
