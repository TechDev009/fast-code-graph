use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use fcg_core::budget::{
    enforce_token_budget, estimate_tokens, format_slice_block_truncated, max_bytes_for_tokens,
    truncate_utf8_to_bytes,
};
use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, ExploreResult, FcgError, FindKind, SliceEntry};
use notify::{EventKind, RecursiveMode, Watcher};
use serde::Serialize;
use serde_json::{json, Value};

const SERVER_NAME: &str = "fast-code-graph";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL_VERSION: &str = "2024-11-05";
const WATCH_DEBOUNCE: Duration = Duration::from_millis(250);
const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MIN_MCP_TOKENS: usize = 64;
const MAX_MCP_TOKENS: usize = 32_000;
const MAX_BANNER_PENDING_FILES: usize = 8;
const MAX_TRACKED_PENDING_FILES: usize = 2_048;
const MAX_SLICE_SESSION_CACHE: usize = 65_536;
const MCP_WORKER_THREAD_CAP: usize = 4;
const WATCHER_STANDBY_POLL: Duration = Duration::from_secs(1);
const WATCHER_PENDING_FILE: &str = "watcher.pending";
const MAX_PENDING_FILE_BYTES: u64 = 256 * 1024;
const FAST_SYNC_MAX_PENDING: usize = 4;

/// Per-file cache of already-shown line numbers -> FNV-1a hash of the raw line text,
/// with an O(1) running count of cached lines for bounded eviction.
#[derive(Default)]
struct SliceSessionCache {
    files: HashMap<String, HashMap<u32, u64>>,
    total_lines: usize,
}

impl SliceSessionCache {
    fn new() -> Self {
        Self::default()
    }

    fn get(&self, path: &str) -> Option<&HashMap<u32, u64>> {
        self.files.get(path)
    }

    fn remove(&mut self, path: &str) {
        if let Some(removed) = self.files.remove(path) {
            self.total_lines = self.total_lines.saturating_sub(removed.len());
        }
    }

    fn clear(&mut self) {
        self.files.clear();
        self.total_lines = 0;
    }

    fn insert_lines(&mut self, path: &str, lines: &[(u32, u64, &str)]) {
        if self.total_lines.saturating_add(lines.len()) > MAX_SLICE_SESSION_CACHE {
            self.clear();
        }
        let entry = self.files.entry(path.to_owned()).or_default();
        for &(line_no, hash, _) in lines {
            if entry.insert(line_no, hash).is_none() {
                self.total_lines = self.total_lines.saturating_add(1);
            }
        }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
struct FreshnessSnapshot {
    state: &'static str,
    initial_indexing: bool,
    syncing: bool,
    pending_count: usize,
    pending_files: Vec<String>,
    generation: u64,
    last_sync_ms: Option<u64>,
    last_sync_error: Option<String>,
}

#[derive(Debug, Default)]
struct FreshnessInner {
    initial_indexing: bool,
    syncing: bool,
    pending_files: BTreeSet<String>,
    pending_overflow: usize,
    dirty_seq: u64,
    generation: u64,
    last_sync_ms: Option<u64>,
    last_sync_error: Option<String>,
    remote: RemotePending,
}

/// Pending-file state the watcher leader publishes for standby processes to display.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct RemotePending {
    syncing: bool,
    files: BTreeSet<String>,
    overflow: usize,
}

#[derive(Debug, Clone, Default)]
struct FreshnessState {
    inner: Arc<Mutex<FreshnessInner>>,
}

impl FreshnessState {
    fn set_initial_indexing(&self, active: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.initial_indexing = active;
        }
    }

    fn record_pending(&self, rel_paths: &[String]) {
        if let Ok(mut g) = self.inner.lock() {
            g.dirty_seq = g.dirty_seq.saturating_add(1);
            for p in rel_paths {
                if g.pending_files.contains(p) {
                    continue;
                }
                if g.pending_files.len() < MAX_TRACKED_PENDING_FILES {
                    g.pending_files.insert(p.clone());
                } else {
                    g.pending_overflow = g.pending_overflow.saturating_add(1);
                }
            }
        }
    }

    /// Marks a sync in progress and returns the `dirty_seq` snapshot so files modified
    /// concurrently during `engine.sync()` are not erroneously cleared when the sync completes.
    fn mark_sync_started(&self) -> u64 {
        if let Ok(mut g) = self.inner.lock() {
            g.syncing = true;
            g.dirty_seq
        } else {
            0
        }
    }

    fn mark_sync_succeeded(&self, started_seq: u64, elapsed_ms: u64) {
        if let Ok(mut g) = self.inner.lock() {
            g.syncing = false;
            g.initial_indexing = false;
            if g.dirty_seq == started_seq {
                g.pending_files.clear();
                g.pending_overflow = 0;
            }
            g.generation = g.generation.saturating_add(1);
            g.last_sync_ms = Some(elapsed_ms);
            g.last_sync_error = None;
        }
    }

    fn mark_sync_failed(&self, err: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.syncing = false;
            g.initial_indexing = false;
            g.last_sync_error = Some(err);
        }
    }

    fn publish_token(&self) -> Option<(u64, u64, bool, usize)> {
        let g = self.inner.lock().ok()?;
        Some((g.dirty_seq, g.generation, g.syncing, g.pending_files.len()))
    }

    fn export_pending(&self) -> RemotePending {
        let Ok(g) = self.inner.lock() else {
            return RemotePending::default();
        };
        RemotePending {
            syncing: g.syncing,
            files: g.pending_files.clone(),
            overflow: g.pending_overflow,
        }
    }

    fn set_remote(&self, remote: RemotePending) {
        if let Ok(mut g) = self.inner.lock() {
            g.remote = remote;
        }
    }

    fn snapshot(&self) -> FreshnessSnapshot {
        let Ok(g) = self.inner.lock() else {
            return FreshnessSnapshot {
                state: "unknown",
                ..FreshnessSnapshot::default()
            };
        };
        let all_pending: BTreeSet<&String> = g
            .pending_files
            .iter()
            .chain(g.remote.files.iter())
            .collect();
        let total_pending = all_pending
            .len()
            .saturating_add(g.pending_overflow)
            .saturating_add(g.remote.overflow);
        let syncing = g.syncing || g.remote.syncing;
        let state = if g.initial_indexing {
            "initial_indexing"
        } else if syncing || total_pending > 0 {
            "syncing"
        } else if g.last_sync_error.is_some() {
            "error"
        } else {
            "fresh"
        };
        FreshnessSnapshot {
            state,
            initial_indexing: g.initial_indexing,
            syncing,
            pending_count: total_pending,
            pending_files: all_pending
                .into_iter()
                .take(MAX_BANNER_PENDING_FILES)
                .cloned()
                .collect(),
            generation: g.generation,
            last_sync_ms: g.last_sync_ms,
            last_sync_error: g.last_sync_error.clone(),
        }
    }

    fn banner(&self) -> Option<String> {
        let snap = self.snapshot();
        if snap.initial_indexing {
            return Some(
                "⚠️ Index freshness: initial background index build in progress — results may be incomplete.\n"
                    .to_owned(),
            );
        }
        if snap.syncing || snap.pending_count > 0 {
            if snap.pending_files.is_empty() {
                return Some(
                    "⚠️ Index freshness: background sync in progress — recently edited files may be stale.\n"
                        .to_owned(),
                );
            }
            let extra = snap.pending_count.saturating_sub(snap.pending_files.len());
            let mut list = snap.pending_files.join(", ");
            if extra > 0 {
                list.push_str(&format!(" (+{extra} more)"));
            }
            return Some(format!(
                "⚠️ Index freshness: {} pending file(s) syncing ({list}) — results touching these files may be stale; read them directly if just edited.\n",
                snap.pending_count
            ));
        }
        if let Some(err) = snap.last_sync_error {
            return Some(format!(
                "⚠️ Index freshness: last background sync failed ({err}) — results may be stale.\n"
            ));
        }
        None
    }
}

struct WatcherGuard {
    stop: Arc<AtomicBool>,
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

fn try_acquire_watcher_lock(worktree_dir: &Path) -> Option<File> {
    fs::create_dir_all(worktree_dir).ok()?;
    let lock_path = worktree_dir.join("watcher.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(_) => None,
    }
}

/// Lets standby processes show the leader's pending files. An idle leader removes the file.
fn publish_pending(worktree_dir: &Path, pending: &RemotePending) {
    let path = worktree_dir.join(WATCHER_PENDING_FILE);
    if !pending.syncing && pending.files.is_empty() && pending.overflow == 0 {
        let _ = fs::remove_file(&path);
        return;
    }
    let mut body = format!(
        "syncing {}\noverflow {}\n",
        u8::from(pending.syncing),
        pending.overflow
    );
    for file in pending.files.iter().filter(|f| !f.contains('\n')) {
        body.push_str(file);
        body.push('\n');
    }
    let tmp = worktree_dir.join(format!("{WATCHER_PENDING_FILE}.tmp"));
    if fs::write(&tmp, body).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

fn parse_pending(body: &str) -> RemotePending {
    let mut lines = body.lines();
    let syncing = lines.next().is_some_and(|l| l.trim() == "syncing 1");
    let overflow = lines
        .next()
        .and_then(|l| l.strip_prefix("overflow "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    RemotePending {
        syncing,
        overflow,
        files: lines
            .take(MAX_TRACKED_PENDING_FILES)
            .map(str::to_owned)
            .collect(),
    }
}

type PendingFileStamp = (Option<std::time::SystemTime>, u64);

/// Mirrors the leader's published state into `freshness`; `seen` skips unchanged reads.
fn poll_leader_pending(
    worktree_dir: &Path,
    freshness: &FreshnessState,
    seen: &mut Option<PendingFileStamp>,
) {
    let path = worktree_dir.join(WATCHER_PENDING_FILE);
    let Ok(meta) = fs::metadata(&path) else {
        if seen.take().is_some() {
            freshness.set_remote(RemotePending::default());
        }
        return;
    };
    let stamp = (meta.modified().ok(), meta.len());
    if *seen == Some(stamp) {
        return;
    }
    if meta.len() > MAX_PENDING_FILE_BYTES {
        return;
    }
    if let Ok(body) = fs::read_to_string(&path) {
        freshness.set_remote(parse_pending(&body));
        *seen = Some(stamp);
    }
}

fn is_relevant_watch_event(repo_root: &Path, event: &notify::Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    event
        .paths
        .iter()
        .any(|p| !is_ignored_watch_path(repo_root, p))
}

fn extract_relevant_rel_paths(repo_root: &Path, event: &notify::Event) -> Vec<String> {
    let mut out = Vec::new();
    for p in &event.paths {
        if is_ignored_watch_path(repo_root, p) {
            continue;
        }
        let rel = p
            .strip_prefix(repo_root)
            .ok()
            .and_then(|r| r.to_str())
            .map(|s| s.replace('\\', "/"));
        if let Some(r) = rel {
            if !r.is_empty() {
                out.push(r);
            }
        }
    }
    out
}

/// Judged relative to the repo, so a checkout under a `build/` parent is still watched.
fn is_ignored_watch_path(repo_root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(repo_root).ok();
    let mut saw_git = false;
    for comp in rel.unwrap_or(path).components() {
        let Component::Normal(os) = comp else {
            continue;
        };
        if saw_git {
            // Allow HEAD / refs changes (branch switches, commits) to trigger re-sync;
            // ignore noisy git internals like objects/index.lock/logs.
            return !matches!(os.to_str(), Some("HEAD" | "refs"));
        }
        saw_git = os == ".git";
    }
    saw_git || rel.is_some_and(|rel| fcg_core::walker::is_pruned_rel_path(repo_root, rel))
}

fn start_background_watcher(
    engine: Arc<Engine>,
    freshness: FreshnessState,
) -> Option<WatcherGuard> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let handle = thread::Builder::new()
        .name("fcg-mcp-watcher".to_owned())
        .spawn(move || {
            let worktree_dir = engine.paths().worktree_dir.clone();
            let mut lock_file: Option<File> = None;
            let mut seen_pending: Option<PendingFileStamp> = None;
            while !stop_bg.load(Ordering::Relaxed) {
                lock_file = try_acquire_watcher_lock(&worktree_dir);
                if lock_file.is_some() {
                    break;
                }
                poll_leader_pending(&worktree_dir, &freshness, &mut seen_pending);
                let deadline = Instant::now() + WATCHER_STANDBY_POLL;
                while !stop_bg.load(Ordering::Relaxed) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(250));
                }
            }
            let Some(_leader_lock) = lock_file else {
                return;
            };
            freshness.set_remote(RemotePending::default());

            let (tx, rx) = mpsc::channel::<()>();
            let repo_root = engine.paths().repo_root.clone();
            let freshness_cb = freshness.clone();
            let Ok(mut watcher) =
                notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                    if let Ok(event) = res {
                        if is_relevant_watch_event(&repo_root, &event) {
                            let rels = extract_relevant_rel_paths(&repo_root, &event);
                            if !rels.is_empty() {
                                freshness_cb.record_pending(&rels);
                            }
                            let _ = tx.send(());
                        }
                    }
                })
            else {
                return;
            };

            if watcher
                .watch(&engine.paths().repo_root, RecursiveMode::Recursive)
                .is_err()
            {
                return;
            }

            let mut dirty_since: Option<Instant> = None;
            let mut published = None;
            let mut publish = |freshness: &FreshnessState| {
                let token = freshness.publish_token();
                if token != published {
                    publish_pending(&worktree_dir, &freshness.export_pending());
                    published = token;
                }
            };
            while !stop_bg.load(Ordering::Relaxed) {
                publish(&freshness);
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
                                let seq = freshness.mark_sync_started();
                                publish(&freshness);
                                match engine.sync() {
                                    Ok(stats) => {
                                        freshness.mark_sync_succeeded(seq, stats.elapsed_ms)
                                    }
                                    Err(err) => freshness.mark_sync_failed(err.to_string()),
                                }
                                dirty_since = None;
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            publish_pending(&worktree_dir, &RemotePending::default());
        })
        .ok()?;

    Some(WatcherGuard {
        stop,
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

    let event_root = repo_root.to_path_buf();
    let (tx, rx) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res {
            if is_relevant_watch_event(&event_root, &event) {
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

/// Configuration options for the MCP stdio server.
#[derive(Debug, Clone, Copy, Default)]
pub struct McpServeOptions {
    /// Expose only the unified `fcg_explore` tool.
    pub explore_only: bool,
    /// Opt-in flag to expose `fcg_edit_symbol`, `fcg_lsp_rename`, `fcg_lsp_definition`, and `fcg_lsp_diagnostics`.
    pub allow_edits: bool,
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
        if let Some(resp) = handle_request_with_options(
            &engine,
            &freshness,
            opts,
            &mut seen_slices,
            &lsp_broker,
            &req,
        ) {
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

#[cfg(test)]
fn handle_request(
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
        },
        seen_slices,
        &lsp_broker,
        req,
    )
}

fn handle_request_with_options(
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
            opts.allow_edits,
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

/// When 1..=FAST_SYNC_MAX_PENDING files are pending from the watcher and at least one
/// actually exists on disk with an mtime newer than `manifest.bin`, trigger an immediate
/// lightweight sync so post-edit MCP queries return fresh results without waiting for debounce.
fn maybe_fast_sync(engine: &Engine, freshness: &FreshnessState) {
    let snap = freshness.snapshot();
    if snap.initial_indexing
        || snap.syncing
        || !(1..=FAST_SYNC_MAX_PENDING).contains(&snap.pending_count)
    {
        return;
    }
    let Ok(manifest_mtime) = fs::metadata(&engine.paths().manifest_path).and_then(|m| m.modified())
    else {
        return;
    };
    let root = &engine.paths().repo_root;
    let any_newer = snap.pending_files.iter().any(|rel| {
        fs::metadata(root.join(rel))
            .and_then(|m| m.modified())
            .is_ok_and(|mt| mt > manifest_mtime)
    });
    if !any_newer {
        return;
    }
    let seq = freshness.mark_sync_started();
    match engine.sync() {
        Ok(stats) => freshness.mark_sync_succeeded(seq, stats.elapsed_ms),
        Err(err) => freshness.mark_sync_failed(err.to_string()),
    }
}

fn handle_tool_call(
    engine: &Engine,
    freshness: &FreshnessState,
    allow_edits: bool,
    seen_slices: &mut SliceSessionCache,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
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
    if name != "fcg_status" {
        maybe_fast_sync(engine, freshness);
    }
    let fresh_snap = freshness.snapshot();
    let banner = if !as_json && name != "fcg_status" {
        freshness.banner()
    } else {
        None
    };
    let banner_tokens = banner.as_deref().map_or(0, estimate_tokens);

    let (body, enforced_text_budget): (String, Option<usize>) = match name {
        "fcg_status" => {
            let status = engine
                .status()
                .map_err(|e| (-32000, format!("status error: {e}")))?;
            if as_json {
                (
                    serde_json::to_string_pretty(&json!({
                        "status": status,
                        "freshness": fresh_snap,
                    }))
                    .unwrap_or_default(),
                    None,
                )
            } else {
                let total_kb = (status.cas_db_bytes
                    + status.manifest_db_bytes
                    + status.graph_csr_bytes
                    + status.trigram_idx_bytes
                    + status.bm25_idx_bytes)
                    / 1024;
                (
                    format!(
                        "# fcg_status worktree={} git={}\nfiles={} cas_blobs={} total_kb={} (cas={}KB graph={}KB trigram={}KB bm25={}KB)\nfreshness={} pending={} generation={}\ncas={}",
                        status.worktree_id,
                        status.is_git_repo,
                        status.indexed_files,
                        status.cas_blobs,
                        total_kb,
                        status.cas_db_bytes / 1024,
                        status.graph_csr_bytes / 1024,
                        status.trigram_idx_bytes / 1024,
                        status.bm25_idx_bytes / 1024,
                        fresh_snap.state,
                        fresh_snap.pending_count,
                        fresh_snap.generation,
                        status.cas_db_path
                    ),
                    None,
                )
            }
        }
        "fcg_explore" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: query".to_owned()))?;
            let path_prefix = args.get("pathPrefix").and_then(Value::as_str);
            let max_entries =
                usize::try_from(args.get("maxEntries").and_then(Value::as_u64).unwrap_or(4))
                    .unwrap_or(4);
            let hops =
                u8::try_from(args.get("hops").and_then(Value::as_u64).unwrap_or(2)).unwrap_or(2);
            let include_tests = args
                .get("includeTests")
                .and_then(Value::as_bool)
                .unwrap_or(mcp_cfg.include_tests_by_default);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_explore_tokens);
            let result = engine
                .explore(query, path_prefix, max_entries, hops, include_tests)
                .map_err(|e| (-32000, format!("explore error: {e}")))?;
            if as_json {
                (
                    format_explore_json_budgeted(&result, &fresh_snap, max_tokens),
                    None,
                )
            } else {
                let body_budget = max_tokens.saturating_sub(banner_tokens);
                (
                    engine.format_explore_with_slices(&result, body_budget, |slices, budget| {
                        format_slice_deduped(slices, budget, seen_slices)
                    }),
                    Some(max_tokens),
                )
            }
        }
        "fcg_find" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: query".to_owned()))?;
            let kind_str = args.get("kind").and_then(Value::as_str).unwrap_or("all");
            let path_prefix = args.get("pathPrefix").and_then(Value::as_str);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .map(|v| v.clamp(1, 500));
            let exact = args.get("exact").and_then(Value::as_bool).unwrap_or(false);
            let compact = args.get("compact").and_then(Value::as_bool).unwrap_or(true);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_find_tokens);
            if kind_str == "refs" {
                let report = engine
                    .references(
                        query,
                        path_prefix,
                        fcg_core::refs::RefAccessFilter::All,
                        limit.unwrap_or(50),
                    )
                    .map_err(|e| (-32000, format!("refs error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "hits",
                            &report.hits,
                            json!({
                                "target": report.target,
                                "total": report.total,
                                "writes": report.writes,
                                "reads": report.reads,
                                "decls": report.decls,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        fcg_core::refs::format_references(&report, body_budget),
                        Some(max_tokens),
                    )
                }
            } else {
                let kind = match kind_str {
                    "symbol" => FindKind::Symbol,
                    "file" => FindKind::File,
                    "text" => FindKind::Text,
                    _ => FindKind::All,
                };
                let opts = fcg_core::FindOptions { exact, limit };
                let hits = engine
                    .find_with_options(query, kind, path_prefix, opts)
                    .map_err(|e| (-32000, format!("find error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "hits",
                            &hits,
                            json!({ "query": query, "total": hits.len() }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        engine.format_find_with_options(query, &hits, body_budget, compact),
                        Some(max_tokens),
                    )
                }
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
            let compact = args.get("compact").and_then(Value::as_bool).unwrap_or(true);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_outline_tokens);
            let entries = engine
                .outline(&paths, depth)
                .map_err(|e| (-32000, format!("outline error: {e}")))?;
            if as_json {
                (
                    format_list_json_budgeted(
                        "entries",
                        &entries,
                        json!({ "total": entries.len() }),
                        &fresh_snap,
                        max_tokens,
                    ),
                    None,
                )
            } else {
                let body_budget = max_tokens.saturating_sub(banner_tokens);
                (
                    engine.format_outline_with_options(&entries, body_budget, compact),
                    Some(max_tokens),
                )
            }
        }
        "fcg_impact" => {
            let target = args
                .get("target")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: target".to_owned()))?;
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_impact_tokens);
            if target == "overlap"
                || target.starts_with("overlap:")
                || target.starts_with("worktree:")
            {
                let raw_peer = target
                    .strip_prefix("overlap:")
                    .or_else(|| target.strip_prefix("worktree:"))
                    .unwrap_or("all");
                let peer_filter = if raw_peer.is_empty() || raw_peer.eq_ignore_ascii_case("all") {
                    None
                } else {
                    Some(raw_peer)
                };
                let include_tests = args
                    .get("includeTests")
                    .and_then(Value::as_bool)
                    .unwrap_or(mcp_cfg.include_tests_by_default);
                let report = engine
                    .overlap(peer_filter, include_tests)
                    .map_err(|e| (-32000, format!("overlap error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "peers",
                            &report.peers,
                            json!({
                                "current_worktree_id": report.current_worktree_id,
                                "peers_checked": report.peers_checked,
                                "total_collisions": report.total_collisions,
                                "semantic_collisions": report.semantic_collisions,
                                "signature_collisions": report.signature_collisions,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        fcg_core::overlap::format_overlap(&report, body_budget),
                        Some(max_tokens),
                    )
                }
            } else {
                let direction = match args
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("callers")
                {
                    "callees" => ImpactDirection::Callees,
                    "both" => ImpactDirection::Both,
                    _ => ImpactDirection::Callers,
                };
                let hops = u8::try_from(args.get("hops").and_then(Value::as_u64).unwrap_or(2))
                    .unwrap_or(2);
                let include_tests = args
                    .get("includeTests")
                    .and_then(Value::as_bool)
                    .unwrap_or(mcp_cfg.include_tests_by_default);
                let bundle = args.get("bundle").and_then(Value::as_bool).unwrap_or(false);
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
                        (
                            format_impact_bundle_json_budgeted(
                                target,
                                &slices,
                                &hits,
                                hidden_tests,
                                &fresh_snap,
                                max_tokens,
                            ),
                            None,
                        )
                    } else {
                        let body_budget = max_tokens.saturating_sub(banner_tokens);
                        let formatted = if slices.is_empty() {
                            engine.format_impact(target, hops, &hits, hidden_tests, body_budget)
                        } else {
                            let slice_budget = (body_budget * 55 / 100).min(body_budget);
                            let slice_txt =
                                format_slice_deduped(&slices, slice_budget, seen_slices);
                            let impact_budget =
                                body_budget.saturating_sub(estimate_tokens(&slice_txt));
                            if impact_budget > 24 {
                                let impact_txt = engine.format_impact(
                                    target,
                                    hops,
                                    &hits,
                                    hidden_tests,
                                    impact_budget,
                                );
                                format!("{slice_txt}\n{impact_txt}")
                            } else {
                                slice_txt
                            }
                        };
                        (formatted, Some(max_tokens))
                    }
                } else if as_json {
                    (
                        format_list_json_budgeted(
                            "hits",
                            &hits,
                            json!({
                                "target": target,
                                "total": hits.len(),
                                "hidden_tests": hidden_tests,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        engine.format_impact(target, hops, &hits, hidden_tests, body_budget),
                        Some(max_tokens),
                    )
                }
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
            .unwrap_or(2)
            .min(10);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_slice_tokens);
            let all_conflicts = !spans.is_empty()
                && spans
                    .iter()
                    .all(|s| s == "conflicts" || s.starts_with("conflicts:"));
            if all_conflicts {
                let conflict_paths: Vec<String> = spans
                    .iter()
                    .filter_map(|s| s.strip_prefix("conflicts:"))
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect();
                let report = engine
                    .conflicts(&conflict_paths, context_lines)
                    .map_err(|e| (-32000, format!("conflicts error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "files",
                            &report.files,
                            json!({
                                "total_files": report.total_files,
                                "total_hunks": report.total_hunks,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        fcg_core::conflicts::format_conflicts(&report, body_budget),
                        Some(max_tokens),
                    )
                }
            } else if !spans.is_empty()
                && spans.iter().all(|s| s == "diff" || s.starts_with("diff:"))
            {
                let mut git_ref: Option<String> = None;
                let mut diff_paths: Vec<String> = Vec::new();
                let mut summary_mode = false;
                for s in &spans {
                    if let Some(rest) = s.strip_prefix("diff:") {
                        let rest = if rest == "summary" {
                            summary_mode = true;
                            ""
                        } else if let Some(after) = rest.strip_prefix("summary:") {
                            summary_mode = true;
                            after
                        } else {
                            rest
                        };
                        if rest.is_empty() {
                            continue;
                        }
                        if let Some((r, p)) = rest.split_once(':') {
                            if !r.is_empty() {
                                git_ref = Some(r.to_owned());
                            }
                            if !p.is_empty() {
                                diff_paths.push(p.to_owned());
                            }
                        } else if rest.contains('/')
                            || (rest.contains('.') && !rest.contains(".."))
                            || engine.paths().repo_root.join(rest).exists()
                        {
                            diff_paths.push(rest.to_owned());
                        } else {
                            git_ref = Some(rest.to_owned());
                        }
                    }
                }
                let report = engine
                    .diff_hunks(git_ref.as_deref(), &diff_paths, context_lines)
                    .map_err(|e| (-32000, format!("diff error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "files",
                            &report.files,
                            json!({
                                "git_ref": report.git_ref,
                                "summary": summary_mode,
                                "total_files": report.total_files,
                                "total_hunks": report.total_hunks,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    let formatted = if summary_mode {
                        fcg_core::diff_slice::format_diff_summary(&report, body_budget)
                    } else {
                        fcg_core::diff_slice::format_diff_hunks(&report, body_budget)
                    };
                    (formatted, Some(max_tokens))
                }
            } else {
                let slices = engine
                    .slice(&spans, context_lines)
                    .map_err(|e| (-32000, format!("slice error: {e}")))?;
                if as_json {
                    (
                        format_slices_json_budgeted(&slices, &fresh_snap, max_tokens),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        format_slice_deduped(&slices, body_budget, seen_slices),
                        Some(max_tokens),
                    )
                }
            }
        }
        "fcg_edit_symbol" => {
            if !allow_edits {
                return Err((
                    -32602,
                    "fcg_edit_symbol requires `fcg mcp --allow-edits`".to_owned(),
                ));
            }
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
            (out, None)
        }
        "fcg_lsp_rename" => {
            require_allow_edits(allow_edits, "fcg_lsp_rename")?;
            let (file, line, col) = parse_lsp_position(args)?;
            let new_name = args
                .get("newName")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: newName".to_owned()))?;
            let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
            let broker = lsp_broker.get_or_init(|| {
                fcg_lsp::LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default())
            });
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
            (out, None)
        }
        "fcg_lsp_definition" => {
            require_allow_edits(allow_edits, "fcg_lsp_definition")?;
            let (file, line, col) = parse_lsp_position(args)?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(25)
                .clamp(1, 200);
            let broker = lsp_broker.get_or_init(|| {
                fcg_lsp::LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default())
            });
            let locs = broker
                .definition(&engine.paths().repo_root, Path::new(file), line, col, limit)
                .map_err(|e| (-32000, format!("[{}] {e}", e.code())))?;
            let out = if as_json {
                serde_json::to_string_pretty(&locs).unwrap_or_default()
            } else {
                fcg_lsp::format_locations(&format!("definition {file}:{line}:{col}"), &locs)
            };
            (out, None)
        }
        "fcg_lsp_diagnostics" => {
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
            let broker = lsp_broker.get_or_init(|| {
                fcg_lsp::LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default())
            });
            let diags = broker
                .diagnostics(&engine.paths().repo_root, Path::new(file), severity, limit)
                .map_err(|e| (-32000, format!("[{}] {e}", e.code())))?;
            let out = if as_json {
                serde_json::to_string_pretty(&diags).unwrap_or_default()
            } else {
                fcg_lsp::format_diagnostics(file, &diags)
            };
            (out, None)
        }
        _ => return Err((-32602, format!("Unknown tool: {name}"))),
    };

    let combined = if let Some(b) = banner {
        format!("{b}{body}")
    } else {
        body
    };
    let text = match enforced_text_budget {
        Some(budget) => enforce_token_budget(&combined, budget),
        None => combined,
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

fn edit_annotations() -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": true,
        "idempotentHint": false,
        "openWorldHint": false
    })
}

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

fn opt_in_edit_tool_definitions() -> [Value; 4] {
    let edit_ann = edit_annotations();
    let ro_ann = read_only_annotations();
    [
        json!({
            "name": "fcg_edit_symbol",
            "description": "AST-bounded symbolic edit (replace, insert_before, insert_after, delete) for `path#Symbol` or unique `Symbol` with tree-sitter syntax gate and blake3 stale-hash guard. Defaults to read-only diff preview (`apply: false`).",
            "annotations": edit_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target symbol (`path#Symbol` or unique `Symbol`)." },
                    "op": { "type": "string", "enum": ["replace", "insert_before", "insert_after", "delete"] },
                    "body": { "type": "string", "description": "Replacement or inserted source text (required except for delete)." },
                    "expectedHash": { "type": "string", "description": "Optional blake3 file hash guard." },
                    "force": { "type": "boolean", "default": false, "description": "Allow delete even when incoming graph references exist." },
                    "apply": { "type": "boolean", "default": false, "description": "Write atomically to disk when true; preview diff only when false." },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["target", "op"]
            }
        }),
        json!({
            "name": "fcg_lsp_rename",
            "description": "Semantic cross-file LSP rename at 1-indexed (line, col) with all-or-nothing in-memory preflight and canonical root jail. Defaults to read-only diff preview (`apply: false`).",
            "annotations": edit_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "line": { "type": "integer", "minimum": 1 },
                    "col": { "type": "integer", "minimum": 1, "default": 1 },
                    "newName": { "type": "string", "description": "New identifier name." },
                    "apply": { "type": "boolean", "default": false, "description": "Commit all preflighted file edits atomically when true; preview only when false." },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["path", "line", "newName"]
            }
        }),
        json!({
            "name": "fcg_lsp_definition",
            "description": "Semantic LSP go-to-definition at 1-indexed (line, col) using the user-configured language server.",
            "annotations": ro_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "line": { "type": "integer", "minimum": 1 },
                    "col": { "type": "integer", "minimum": 1, "default": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 25 },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["path", "line"]
            }
        }),
        json!({
            "name": "fcg_lsp_diagnostics",
            "description": "Semantic LSP diagnostics (errors/warnings/info/hints) for a workspace-relative file using the user-configured language server.",
            "annotations": ro_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "severity": { "type": "string", "enum": ["all", "error", "warning", "info", "hint"], "default": "all" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["path"]
            }
        }),
    ]
}

fn tool_definitions(engine: &Engine, opts: McpServeOptions) -> Value {
    let ann = read_only_annotations();
    let mcp = &engine.config().mcp;
    let explore_tool = json!({
        "name": "fcg_explore",
        "description": "Single-call code exploration: takes a natural-language question, concept, or symbol name and returns ranked entry points, session-deduped code snippets, and related callers/callees in one token-budgeted response. maxTokens is a ceiling (unused budget costs 0 tokens); raise maxTokens (up to 32000) if any span is truncated or omitted.",
        "annotations": ann,
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Natural-language question, concept, or symbol name to explore." },
                "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                "maxEntries": { "type": "integer", "default": 4, "minimum": 1, "maximum": 8 },
                "hops": { "type": "integer", "default": 2, "minimum": 1, "maximum": 3 },
                "includeTests": { "type": "boolean", "default": mcp.include_tests_by_default },
                "maxTokens": { "type": "integer", "default": mcp.default_explore_tokens, "minimum": 64, "maximum": 32000, "description": "Upper token ceiling (only used as needed; raise up to 32000 for larger function bodies or more spans)." },
                "json": { "type": "boolean", "default": false }
            },
            "required": ["query"]
        }
    });

    if opts.explore_only {
        let mut tools = vec![explore_tool];
        if opts.allow_edits {
            tools.extend(opt_in_edit_tool_definitions());
        }
        return Value::Array(tools);
    }

    let mut tools = json!([
        explore_tool,
        {
            "name": "fcg_find",
            "description": "Hybrid symbol + trigram full-text search across all indexed text files with a hard token budget.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Symbol name, path fragment, or literal text to search." },
                    "kind": { "type": "string", "enum": ["all", "symbol", "file", "text", "refs"], "default": "all" },
                    "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
                    "exact": { "type": "boolean", "default": false },
                    "compact": { "type": "boolean", "default": true },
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
                    "compact": { "type": "boolean", "default": true },
                    "maxTokens": { "type": "integer", "default": mcp.default_outline_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["paths"]
            }
        },
        {
            "name": "fcg_impact",
            "description": "Ranked blast radius (callers/callees/importers) for a symbol, file, git diff ref, or sibling worktree overlap (`overlap:all`, `overlap:<id>`, `worktree:<id>`). Pass bundle=true to include the target definition body in one call.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Symbol name, repo-relative path, git:<ref>, or overlap:all / overlap:<worktree_id>." },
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
            "description": "Read exact line spans (path:start-end, path:line, path#SymbolName, bare SymbolName, conflicts:<path>, diff[:<ref>]:<path>, or diff:summary[:<ref>]) for 1-8 locations instead of full files.",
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
            "description": "Show worktree ID, shared CAS path, indexed file count, freshness state, and index size on disk.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "json": { "type": "boolean", "default": false }
                }
            }
        }
    ]);
    if opts.allow_edits {
        if let Some(arr) = tools.as_array_mut() {
            arr.extend(opt_in_edit_tool_definitions());
        }
    }
    tools
}

fn parse_numbered_slice_lines(content: &str, fallback_start: u32) -> Vec<(u32, u64, &str)> {
    content
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let line_no = line
                .find("| ")
                .and_then(|pos| line[..pos].trim().parse::<u32>().ok())
                .unwrap_or_else(|| fallback_start.saturating_add(u32::try_from(i).unwrap_or(0)));
            (line_no, fnv1a_64_bytes(line.as_bytes()), line)
        })
        .collect()
}

fn cache_slice_lines(seen_slices: &mut SliceSessionCache, path: &str, lines: &[(u32, u64, &str)]) {
    seen_slices.insert_lines(path, lines);
}

fn build_delta_slice_body(
    parsed: &[(u32, u64, &str)],
    file_cache: Option<&HashMap<u32, u64>>,
) -> (String, bool) {
    let Some(cache) = file_cache else {
        let raw: String = parsed.iter().map(|(_, _, l)| format!("{l}\n")).collect();
        return (fcg_core::dedent_and_collapse_slice(&raw), false);
    };
    let flags: Vec<bool> = parsed
        .iter()
        .map(|&(ln, h, _)| cache.get(&ln) == Some(&h))
        .collect();
    if !flags.is_empty() && flags.iter().all(|&c| c) {
        return (String::new(), true);
    }
    if flags.iter().all(|&c| !c) {
        let raw: String = parsed.iter().map(|(_, _, l)| format!("{l}\n")).collect();
        return (fcg_core::dedent_and_collapse_slice(&raw), false);
    }
    // Partial overlap: collapse contiguous cached runs of >= 3 lines into a marker.
    let mut out = String::new();
    let mut i = 0usize;
    while i < parsed.len() {
        if flags[i] {
            let run_start = i;
            while i < parsed.len() && flags[i] {
                i += 1;
            }
            if i - run_start >= 3 {
                let first_ln = parsed[run_start].0;
                let last_ln = parsed[i - 1].0;
                out.push_str(&format!(
                    "// ... lines {first_ln}-{last_ln} unchanged (already shown) ...\n"
                ));
            } else {
                for &(_, _, line) in &parsed[run_start..i] {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        } else {
            let run_start = i;
            while i < parsed.len() && !flags[i] {
                i += 1;
            }
            let chunk: String = parsed[run_start..i]
                .iter()
                .map(|(_, _, l)| format!("{l}\n"))
                .collect();
            out.push_str(&fcg_core::dedent_and_collapse_slice(&chunk));
        }
    }
    (out, false)
}

fn format_slice_deduped(
    slices: &[SliceEntry],
    max_tokens: usize,
    seen_slices: &mut SliceSessionCache,
) -> String {
    const OMITTED_RESERVE_TOKENS: usize = 14;
    let mut out = String::new();
    let mut omitted = 0usize;
    for (idx, s) in slices.iter().enumerate() {
        let has_more = idx + 1 < slices.len();
        let parsed = parse_numbered_slice_lines(&s.content, s.line_start);
        let (body, all_cached) = build_delta_slice_body(&parsed, seen_slices.get(&s.path));
        let header = format!("--- {}:{}-{} ---\n", s.path, s.line_start, s.line_end);
        let block = if all_cached {
            format!(
                "--- {}:{}-{} (unchanged; already shown earlier in session) ---\n",
                s.path, s.line_start, s.line_end
            )
        } else {
            format!("{header}{body}")
        };
        let reserve = if has_more || omitted > 0 {
            OMITTED_RESERVE_TOKENS
        } else {
            0
        };
        let usable = max_tokens.saturating_sub(reserve);
        let used = estimate_tokens(&out);
        let block_tok = estimate_tokens(&block);
        if used.saturating_add(block_tok) > usable {
            if out.is_empty() && !all_cached {
                let (trimmed, was_truncated) = format_slice_block_truncated(&header, &body, usable);
                if !was_truncated {
                    cache_slice_lines(seen_slices, &s.path, &parsed);
                }
                out.push_str(&trimmed);
                continue;
            }
            omitted += 1;
            continue;
        }
        if !all_cached {
            cache_slice_lines(seen_slices, &s.path, &parsed);
        }
        out.push_str(&block);
    }
    if omitted > 0 {
        let note = format!("# omitted: {omitted} spans (raise --max-tokens / maxTokens)\n");
        if estimate_tokens(&out) + estimate_tokens(&note) <= max_tokens {
            out.push_str(&note);
        }
    }
    enforce_token_budget(&out, max_tokens)
}

fn freshness_value_for_budget(fresh: &FreshnessSnapshot, max_bytes: usize) -> Value {
    let mut snap = fresh.clone();
    if serde_json::to_string(&snap).map_or(0, |s| s.len()) > max_bytes / 3 {
        snap.pending_files.clear();
        if let Some(ref err) = snap.last_sync_error {
            if err.len() > 48 {
                snap.last_sync_error = Some(format!("{}...", truncate_utf8_to_bytes(err, 44)));
            }
        }
    }
    let full = serde_json::to_value(&snap).unwrap_or(Value::Null);
    if serde_json::to_string(&full).map_or(usize::MAX, |s| s.len()) <= max_bytes / 3 {
        return full;
    }
    // Ultra-compact freshness object for small budgets (e.g., maxTokens = 64).
    let mut compact = serde_json::Map::new();
    compact.insert("state".to_owned(), json!(snap.state));
    compact.insert("pending_count".to_owned(), json!(snap.pending_count));
    compact.insert("generation".to_owned(), json!(snap.generation));
    if let Some(err) = snap.last_sync_error {
        let short_err = if err.len() > 24 {
            format!("{}...", truncate_utf8_to_bytes(&err, 20))
        } else {
            err
        };
        compact.insert("last_sync_error".to_owned(), json!(short_err));
    }
    Value::Object(compact)
}

fn clip_json_text_field(s: &str, max_raw_bytes: usize) -> (String, bool) {
    if max_raw_bytes == 0 {
        return (String::new(), !s.is_empty());
    }
    let escaped_len = serde_json::to_string(s).map_or(s.len() + 2, |j| j.len());
    if escaped_len <= max_raw_bytes {
        return (s.to_owned(), false);
    }
    // Binary search largest UTF-8 prefix whose JSON-encoded form + "..." fits in max_raw_bytes.
    let mut lo = 0usize;
    let mut hi = s.len().min(max_raw_bytes);
    let mut best = String::new();
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let cand = format!("{}...", truncate_utf8_to_bytes(s, mid));
        let len = serde_json::to_string(&cand).map_or(usize::MAX, |j| j.len());
        if len <= max_raw_bytes {
            best = cand;
            lo = mid.saturating_add(1);
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    (best, true)
}

/// Hard invariant guard for JSON MCP responses: guarantees valid JSON strictly within `max_tokens`.
fn finalize_budgeted_json(mut obj: serde_json::Map<String, Value>, max_tokens: usize) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let out = serde_json::to_string(&Value::Object(obj.clone())).unwrap_or_default();
    if out.len() <= max_bytes {
        return out;
    }
    // Progressively shrink echoed query/target fields if metadata alone exceeded max_bytes.
    for key in ["query", "target"] {
        if let Some(Value::String(val)) = obj.get(key).cloned() {
            let cur_len = serde_json::to_string(&Value::Object(obj.clone())).map_or(0, |s| s.len());
            if cur_len > max_bytes {
                let excess = cur_len - max_bytes;
                let cur_field_len = serde_json::to_string(&val).map_or(val.len() + 2, |s| s.len());
                let target_field_len = cur_field_len.saturating_sub(excess + 4);
                let (clipped, _) = clip_json_text_field(&val, target_field_len);
                obj.insert(key.to_owned(), Value::String(clipped));
                obj.insert("truncated".to_owned(), Value::Bool(true));
            }
        }
    }
    let out2 = serde_json::to_string(&Value::Object(obj.clone())).unwrap_or_default();
    if out2.len() <= max_bytes {
        return out2;
    }
    // Last-resort minimal valid JSON envelope preserving freshness state and truncation flag.
    let fresh_state = obj
        .get("freshness")
        .and_then(|f| f.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let fresh_pending = obj
        .get("freshness")
        .and_then(|f| f.get("pending_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    serde_json::to_string(&json!({
        "truncated": true,
        "freshness": { "state": fresh_state, "pending_count": fresh_pending }
    }))
    .unwrap_or_default()
}

fn truncate_slice_entry_for_json(slice: &SliceEntry, max_item_bytes: usize) -> Option<SliceEntry> {
    let full_len = serde_json::to_string(slice).map_or(usize::MAX, |s| s.len());
    if full_len <= max_item_bytes {
        return Some(slice.clone());
    }
    let mut probe = slice.clone();
    probe.content = String::new();
    let base_len = serde_json::to_string(&probe).map_or(usize::MAX, |s| s.len());
    if base_len.saturating_add(4) > max_item_bytes {
        return None;
    }
    // Binary search for the largest UTF-8 prefix of `slice.content` whose JSON serialization fits.
    let mut lo = 0usize;
    let mut hi = slice
        .content
        .len()
        .min(max_item_bytes.saturating_sub(base_len));
    let mut best = String::new();
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let prefix = truncate_utf8_to_bytes(&slice.content, mid);
        let cand_content = format!("{prefix}...");
        probe.content = cand_content;
        let len = serde_json::to_string(&probe).map_or(usize::MAX, |s| s.len());
        if len <= max_item_bytes {
            best = probe.content.clone();
            lo = mid.saturating_add(1);
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    probe.content = best;
    Some(probe)
}

fn budget_json_items<T: Serialize>(items: &[T], budget_bytes: usize) -> (Vec<Value>, usize) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let Ok(val) = serde_json::to_value(item) else {
            continue;
        };
        let item_len = serde_json::to_string(&val).map_or(usize::MAX, |s| s.len());
        let sep = usize::from(!kept.is_empty());
        if used.saturating_add(sep).saturating_add(item_len) > budget_bytes {
            return (kept, items.len().saturating_sub(idx));
        }
        used = used.saturating_add(sep).saturating_add(item_len);
        kept.push(val);
    }
    (kept, 0)
}

fn budget_json_slices(
    slices: &[SliceEntry],
    budget_bytes: usize,
) -> (Vec<SliceEntry>, usize, bool) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    let mut content_truncated = false;
    for (idx, slice) in slices.iter().enumerate() {
        let item_len = serde_json::to_string(slice).map_or(usize::MAX, |s| s.len());
        let sep = usize::from(!kept.is_empty());
        if used.saturating_add(sep).saturating_add(item_len) <= budget_bytes {
            used = used.saturating_add(sep).saturating_add(item_len);
            kept.push(slice.clone());
            continue;
        }
        if kept.is_empty() {
            if let Some(clipped) = truncate_slice_entry_for_json(slice, budget_bytes) {
                kept.push(clipped);
                content_truncated = true;
                return (
                    kept,
                    slices.len().saturating_sub(idx + 1),
                    content_truncated,
                );
            }
        }
        return (kept, slices.len().saturating_sub(idx), content_truncated);
    }
    (kept, 0, content_truncated)
}

fn format_list_json_budgeted<T: Serialize>(
    field: &str,
    items: &[T],
    extra_fields: Value,
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let max_meta_str = (max_bytes / 4).min(160);

    let mut base = match extra_fields {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let mut meta_clipped = false;
    for key in ["query", "target"] {
        if let Some(Value::String(s)) = base.get(key).cloned() {
            let (clipped, did_clip) = clip_json_text_field(&s, max_meta_str);
            if did_clip {
                base.insert(key.to_owned(), Value::String(clipped));
                meta_clipped = true;
            }
        }
    }
    base.insert(field.to_owned(), Value::Array(Vec::new()));
    base.insert("truncated".to_owned(), Value::Bool(true));
    base.insert("omitted".to_owned(), json!(items.len()));
    base.insert("freshness".to_owned(), fresh_val);
    let overhead = serde_json::to_string(&Value::Object(base.clone())).map_or(0, |s| s.len());
    let item_budget = max_bytes.saturating_sub(overhead);
    let (kept, omitted) = budget_json_items(items, item_budget);

    base.insert(field.to_owned(), Value::Array(kept));
    base.insert(
        "truncated".to_owned(),
        Value::Bool(meta_clipped || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
}

fn format_slices_json_budgeted(
    slices: &[SliceEntry],
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let mut base = serde_json::Map::new();
    base.insert("slices".to_owned(), Value::Array(Vec::new()));
    base.insert("total".to_owned(), json!(slices.len()));
    base.insert("truncated".to_owned(), Value::Bool(true));
    base.insert("omitted".to_owned(), json!(slices.len()));
    base.insert("freshness".to_owned(), fresh_val);
    let overhead = serde_json::to_string(&Value::Object(base.clone())).map_or(0, |s| s.len());
    let slice_budget = max_bytes.saturating_sub(overhead);
    let (kept, omitted, content_truncated) = budget_json_slices(slices, slice_budget);

    base.insert(
        "slices".to_owned(),
        serde_json::to_value(kept).unwrap_or(Value::Array(Vec::new())),
    );
    base.insert(
        "truncated".to_owned(),
        Value::Bool(content_truncated || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
}

fn init_budgeted_envelope(
    extra: &[(&str, Value)],
    hidden_tests: usize,
    total_items: usize,
    fresh_val: Value,
    max_bytes: usize,
) -> (serde_json::Map<String, Value>, usize) {
    let mut base = serde_json::Map::new();
    for (k, v) in extra {
        base.insert((*k).to_owned(), v.clone());
    }
    base.insert("hidden_tests".to_owned(), json!(hidden_tests));
    base.insert("truncated".to_owned(), Value::Bool(true));
    base.insert("omitted".to_owned(), json!(total_items));
    base.insert("freshness".to_owned(), fresh_val);
    let overhead = serde_json::to_string(&Value::Object(base.clone())).map_or(0, |s| s.len());
    let avail = max_bytes.saturating_sub(overhead);
    (base, avail)
}

fn format_impact_bundle_json_budgeted(
    target: &str,
    slices: &[SliceEntry],
    hits: &[fcg_core::graph::ImpactHit],
    hidden_tests: usize,
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let (target_fit, target_clipped) = clip_json_text_field(target, (max_bytes / 4).min(160));
    let total_items = slices.len().saturating_add(hits.len());

    let (mut base, avail) = init_budgeted_envelope(
        &[
            ("target", Value::String(target_fit)),
            ("slices", Value::Array(Vec::new())),
            ("hits", Value::Array(Vec::new())),
            ("total", json!(hits.len())),
        ],
        hidden_tests,
        total_items,
        fresh_val,
        max_bytes,
    );
    let slice_budget = avail * 55 / 100;
    let (kept_slices, omitted_slices, slice_clipped) = budget_json_slices(slices, slice_budget);
    let slices_used = serde_json::to_string(&kept_slices).map_or(2, |s| s.len().saturating_sub(2));
    let hits_budget = avail.saturating_sub(slices_used);
    let (kept_hits, omitted_hits) = budget_json_items(hits, hits_budget);
    let omitted = omitted_slices.saturating_add(omitted_hits);

    base.insert(
        "slices".to_owned(),
        serde_json::to_value(kept_slices).unwrap_or(Value::Array(Vec::new())),
    );
    base.insert("hits".to_owned(), Value::Array(kept_hits));
    base.insert(
        "truncated".to_owned(),
        Value::Bool(target_clipped || slice_clipped || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
}

fn format_explore_json_budgeted(
    result: &ExploreResult,
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let (query_fit, query_clipped) = clip_json_text_field(&result.query, (max_bytes / 4).min(160));
    let total_items = result
        .entries
        .len()
        .saturating_add(result.slices.len())
        .saturating_add(result.related.len());

    let (mut base, avail) = init_budgeted_envelope(
        &[
            ("query", Value::String(query_fit)),
            ("entries", Value::Array(Vec::new())),
            ("slices", Value::Array(Vec::new())),
            ("related", Value::Array(Vec::new())),
        ],
        result.hidden_tests,
        total_items,
        fresh_val,
        max_bytes,
    );

    let entry_budget = avail * 30 / 100;
    let (kept_entries, omitted_entries) = budget_json_items(&result.entries, entry_budget);
    let entries_used =
        serde_json::to_string(&kept_entries).map_or(2, |s| s.len().saturating_sub(2));

    let rem_after_entries = avail.saturating_sub(entries_used);
    let slice_budget = if result.related.is_empty() {
        rem_after_entries
    } else {
        rem_after_entries * 65 / 100
    };
    let (kept_slices, omitted_slices, slice_clipped) =
        budget_json_slices(&result.slices, slice_budget);
    let slices_used = serde_json::to_string(&kept_slices).map_or(2, |s| s.len().saturating_sub(2));

    let rel_budget = rem_after_entries.saturating_sub(slices_used);
    let (kept_related, omitted_related) = budget_json_items(&result.related, rel_budget);

    let omitted = omitted_entries
        .saturating_add(omitted_slices)
        .saturating_add(omitted_related);

    base.insert("entries".to_owned(), Value::Array(kept_entries));
    base.insert(
        "slices".to_owned(),
        serde_json::to_value(kept_slices).unwrap_or(Value::Array(Vec::new())),
    );
    base.insert("related".to_owned(), Value::Array(kept_related));
    base.insert(
        "truncated".to_owned(),
        Value::Bool(query_clipped || slice_clipped || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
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

    fn make_temp_repo(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fcg-mcp-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let src_dir = dir.join("src");
        std::fs::create_dir_all(&src_dir).expect("create temp repo");
        std::fs::write(
            src_dir.join("lib.rs"),
            "pub fn target_fn() -> i32 {\n    42\n}\n\npub fn caller_fn() -> i32 {\n    target_fn()\n}\n\npub fn validate_session_token(tok: &str) -> bool {\n    !tok.is_empty()\n}\n\npub fn authenticate_request(tok: &str) -> bool {\n    validate_session_token(tok)\n}\n",
        )
        .expect("write lib.rs");
        dir
    }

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
    fn slice_session_dedup_handles_subsets_and_overlaps() {
        let mut cache = SliceSessionCache::new();
        let wide = vec![SliceEntry {
            span: "src/app.rs:1-6".to_owned(),
            path: "src/app.rs".to_owned(),
            line_start: 1,
            line_end: 6,
            content: "   1 |         fn a() {}\n   2 |         fn b() {}\n   3 |         fn c() {}\n   4 |         fn d() {}\n   5 |         fn e() {}\n   6 |         fn f() {}\n".to_owned(),
        }];
        let first = format_slice_deduped(&wide, 1200, &mut cache);
        // Common 8-space indent is stripped while keeping line numbers.
        assert!(first.contains("   1 | fn a() {}"), "first={first}");

        // Strict subset 2-4 is fully deduplicated.
        let subset = vec![SliceEntry {
            span: "src/app.rs:2-4".to_owned(),
            path: "src/app.rs".to_owned(),
            line_start: 2,
            line_end: 4,
            content:
                "   2 |         fn b() {}\n   3 |         fn c() {}\n   4 |         fn d() {}\n"
                    .to_owned(),
        }];
        let sub_out = format_slice_deduped(&subset, 1200, &mut cache);
        assert!(
            sub_out.contains("unchanged; already shown earlier in session"),
            "sub_out={sub_out}"
        );

        // Partial overlap 4-8 collapses 4-6 and emits only 7-8.
        let overlap = vec![SliceEntry {
            span: "src/app.rs:4-8".to_owned(),
            path: "src/app.rs".to_owned(),
            line_start: 4,
            line_end: 8,
            content: "   4 |         fn d() {}\n   5 |         fn e() {}\n   6 |         fn f() {}\n   7 |         fn g() {}\n   8 |         fn h() {}\n".to_owned(),
        }];
        let ov_out = format_slice_deduped(&overlap, 1200, &mut cache);
        assert!(
            ov_out.contains("lines 4-6 unchanged (already shown)"),
            "ov_out={ov_out}"
        );
        assert!(ov_out.contains("fn g() {}"), "ov_out={ov_out}");
        assert!(ov_out.contains("fn h() {}"), "ov_out={ov_out}");
        assert!(!ov_out.contains("fn d() {}"), "ov_out={ov_out}");
    }

    #[test]
    fn impact_bundle_returns_definition_and_callers_with_session_dedup() {
        let dir = make_temp_repo("bundle");
        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let freshness = FreshnessState::default();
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

        let resp1 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp1");
        let text1 = resp1["result"]["content"][0]["text"]
            .as_str()
            .expect("text1");
        assert!(text1.contains("pub fn target_fn()"), "text1={text1}");
        assert!(text1.contains("# fcg_impact"), "text1={text1}");
        assert!(text1.contains("caller_fn"), "text1={text1}");

        let resp2 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp2");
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

    #[test]
    fn freshness_banner_warns_on_pending_files_and_clears_after_sync() {
        let dir = make_temp_repo("freshness");
        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let freshness = FreshnessState::default();
        assert!(freshness.banner().is_none());

        freshness.record_pending(&["src/auth.ts".to_owned(), "src/session.ts".to_owned()]);
        let banner = freshness.banner().expect("banner expected");
        assert!(banner.contains("2 pending file(s)"), "banner={banner}");
        assert!(banner.contains("src/auth.ts"), "banner={banner}");
        assert!(banner.contains("src/session.ts"), "banner={banner}");

        let mut cache = SliceSessionCache::new();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "fcg_find",
                "arguments": { "query": "target_fn" }
            }
        });
        let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
        let text = resp["result"]["content"][0]["text"].as_str().expect("text");
        assert!(text.starts_with("⚠️ Index freshness:"), "text={text}");

        let seq = freshness.mark_sync_started();
        freshness.mark_sync_succeeded(seq, 12);
        assert!(freshness.banner().is_none());
        assert_eq!(freshness.snapshot().generation, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standby_mirrors_the_leaders_pending_files() {
        let dir = std::env::temp_dir().join(format!(
            "fcg_pending_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let leader = FreshnessState::default();
        let standby = FreshnessState::default();
        let mut seen = None;

        poll_leader_pending(&dir, &standby, &mut seen);
        assert!(standby.banner().is_none());

        leader.record_pending(&["src/auth.ts".to_owned(), "src/db.ts".to_owned()]);
        publish_pending(&dir, &leader.export_pending());
        poll_leader_pending(&dir, &standby, &mut seen);
        let banner = standby.banner().expect("banner");
        assert!(banner.contains("2 pending file(s)"), "banner={banner}");
        assert!(banner.contains("src/auth.ts"), "banner={banner}");

        let seq = leader.mark_sync_started();
        leader.mark_sync_succeeded(seq, 5);
        publish_pending(&dir, &leader.export_pending());
        poll_leader_pending(&dir, &standby, &mut seen);
        assert!(standby.banner().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explore_handles_natural_language_queries_with_dedup_and_explore_only_mode() {
        let dir = make_temp_repo("explore");
        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let freshness = FreshnessState::default();
        let mut cache = SliceSessionCache::new();

        // explore_only=true exposes only 1 tool (`fcg_explore`)
        let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let list_resp =
            handle_request(&engine, &freshness, true, &mut cache, &list_req).expect("list");
        let tools = list_resp["result"]["tools"].as_array().expect("tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "fcg_explore");

        // Natural-language question finds session token validation + caller in one call
        let req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "fcg_explore",
                "arguments": {
                    "query": "how does session token validation work?"
                }
            }
        });
        let resp1 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp1");
        let text1 = resp1["result"]["content"][0]["text"]
            .as_str()
            .expect("text1");
        assert!(text1.contains("# fcg_explore"), "text1={text1}");
        assert!(text1.contains("validate_session_token"), "text1={text1}");
        assert!(text1.contains("authenticate_request"), "text1={text1}");

        // Second identical call deduplicates already-shown code spans
        let resp2 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp2");
        let text2 = resp2["result"]["content"][0]["text"]
            .as_str()
            .expect("text2");
        assert!(
            text2.contains("unchanged; already shown earlier in session"),
            "text2={text2}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_strictly_enforces_token_budget_on_long_single_line_and_banner() {
        let dir = make_temp_repo("longline");
        let long_line = format!("export const BIG_PAYLOAD = \"{}\";\n", "x".repeat(8_000));
        std::fs::write(dir.join("src/minified.js"), &long_line).expect("write minified.js");

        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let freshness = FreshnessState::default();
        freshness.record_pending(&["src/minified.js".to_owned()]);
        let mut cache = SliceSessionCache::new();

        // 1. Text mode with freshness banner + 8KB single-line file under 128-token budget
        let slice_req = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "fcg_slice",
                "arguments": {
                    "spans": ["src/minified.js:1"],
                    "maxTokens": 128
                }
            }
        });
        let resp =
            handle_request(&engine, &freshness, false, &mut cache, &slice_req).expect("slice resp");
        let text = resp["result"]["content"][0]["text"].as_str().expect("text");
        assert!(
            estimate_tokens(text) <= 128,
            "expected <= 128 tokens, got {} tokens:\n{text}",
            estimate_tokens(text)
        );
        assert!(text.starts_with("⚠️ Index freshness:"), "expected banner");

        // 2. JSON mode with 8KB single-line file under 128-token budget: valid JSON, includes freshness, <= 128 tokens
        let json_slice_req = json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "fcg_slice",
                "arguments": {
                    "spans": ["src/minified.js:1"],
                    "maxTokens": 128,
                    "json": true
                }
            }
        });
        let jresp = handle_request(&engine, &freshness, false, &mut cache, &json_slice_req)
            .expect("json slice resp");
        let jtext = jresp["result"]["content"][0]["text"]
            .as_str()
            .expect("jtext");
        assert!(
            estimate_tokens(jtext) <= 128,
            "expected JSON <= 128 tokens, got {} tokens: {jtext}",
            estimate_tokens(jtext)
        );
        let parsed: Value = serde_json::from_str(jtext).expect("valid JSON");
        assert_eq!(parsed["truncated"], Value::Bool(true));
        assert_eq!(parsed["freshness"]["state"], "syncing");
        assert_eq!(parsed["freshness"]["pending_count"], 1);

        // 3. fcg_find / fcg_explore JSON responses also carry structured freshness and obey maxTokens
        for (tool, args) in [
            (
                "fcg_find",
                json!({ "query": "target_fn", "maxTokens": 128, "json": true }),
            ),
            (
                "fcg_explore",
                json!({ "query": "validate_session_token", "maxTokens": 256, "json": true }),
            ),
        ] {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let r = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
            let t = r["result"]["content"][0]["text"].as_str().expect("text");
            let budget = args["maxTokens"].as_u64().unwrap() as usize;
            assert!(
                estimate_tokens(t) <= budget,
                "{tool} JSON exceeded {budget} tokens (got {}): {t}",
                estimate_tokens(t)
            );
            let v: Value = serde_json::from_str(t).expect("valid JSON");
            assert_eq!(v["freshness"]["state"], "syncing");
            assert_eq!(v["freshness"]["pending_count"], 1);
            assert!(v.get("truncated").is_some());
            assert!(v.get("omitted").is_some());
        }

        // 4. Tight 64-token budget and 128-token long-query budget in fcg_explore / fcg_find JSON mode
        let long_query = format!("validate_session_token {}", "context ".repeat(120));
        for (tool, args) in [
            (
                "fcg_explore",
                json!({ "query": "validate_session_token", "maxTokens": 64, "json": true }),
            ),
            (
                "fcg_explore",
                json!({ "query": long_query, "maxTokens": 128, "json": true }),
            ),
            (
                "fcg_find",
                json!({ "query": long_query, "maxTokens": 64, "json": true }),
            ),
        ] {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let r = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
            let t = r["result"]["content"][0]["text"].as_str().expect("text");
            let budget = args["maxTokens"].as_u64().unwrap() as usize;
            assert!(
                estimate_tokens(t) <= budget,
                "{tool} JSON exceeded {budget} tokens (got {} tokens, {} bytes): {t}",
                estimate_tokens(t),
                t.len()
            );
            let v: Value = serde_json::from_str(t).expect("valid JSON");
            assert_eq!(v["freshness"]["state"], "syncing");
            assert_eq!(v["freshness"]["pending_count"], 1);
            assert_eq!(v["truncated"], Value::Bool(true));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_one_watcher_lock_holder_per_worktree() {
        let dir = std::env::temp_dir().join(format!(
            "fcg_watcher_lock_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir(&dir).expect("create temp dir");
        let first = try_acquire_watcher_lock(&dir);
        assert!(first.is_some(), "first watcher should acquire lock");
        let second = try_acquire_watcher_lock(&dir);
        assert!(
            second.is_none(),
            "second watcher on same worktree must stay on standby"
        );
        drop(first);
        let promoted = try_acquire_watcher_lock(&dir);
        assert!(
            promoted.is_some(),
            "standby watcher should promote once leader drops"
        );
        drop(promoted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn allow_edits_is_opt_in_and_defaults_to_preview() {
        let dir = make_temp_repo("allow_edits");
        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let freshness = FreshnessState::default();
        let mut cache = SliceSessionCache::new();

        // Default mode: strictly 6 read-only tools and rejects opt-in edit/LSP tools
        let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let default_list =
            handle_request(&engine, &freshness, false, &mut cache, &list_req).expect("list");
        let default_tools = default_list["result"]["tools"].as_array().expect("tools");
        assert_eq!(default_tools.len(), 6);

        let edit_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "fcg_edit_symbol",
                "arguments": {
                    "target": "src/lib.rs#target_fn",
                    "op": "replace",
                    "body": "pub fn target_fn() -> i32 {\n    99\n}"
                }
            }
        });
        for blocked_req in [
            edit_req.clone(),
            json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "fcg_lsp_definition",
                    "arguments": { "path": "src/lib.rs", "line": 1 }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "fcg_lsp_diagnostics",
                    "arguments": { "path": "src/lib.rs" }
                }
            }),
        ] {
            let blocked = handle_request(&engine, &freshness, false, &mut cache, &blocked_req)
                .expect("blocked");
            assert!(blocked.get("error").is_some(), "expected error: {blocked}");
        }

        // Opt-in mode: 10 tools, preview does not modify disk, apply=true commits atomically
        let opts = McpServeOptions {
            explore_only: false,
            allow_edits: true,
        };
        let lsp_broker = OnceLock::new();
        let opt_list = handle_request_with_options(
            &engine,
            &freshness,
            opts,
            &mut cache,
            &lsp_broker,
            &list_req,
        )
        .expect("opt list");
        let opt_tools = opt_list["result"]["tools"].as_array().expect("opt tools");
        assert_eq!(opt_tools.len(), 10);

        let preview = handle_request_with_options(
            &engine,
            &freshness,
            opts,
            &mut cache,
            &lsp_broker,
            &edit_req,
        )
        .expect("preview");
        let preview_txt = preview["result"]["content"][0]["text"]
            .as_str()
            .expect("preview text");
        assert!(preview_txt.contains("(preview)"), "preview={preview_txt}");
        assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
            .unwrap()
            .contains("42"));

        let apply_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "fcg_edit_symbol",
                "arguments": {
                    "target": "src/lib.rs#target_fn",
                    "op": "replace",
                    "body": "pub fn target_fn() -> i32 {\n    99\n}",
                    "apply": true
                }
            }
        });
        let applied = handle_request_with_options(
            &engine,
            &freshness,
            opts,
            &mut cache,
            &lsp_broker,
            &apply_req,
        )
        .expect("applied");
        let applied_txt = applied["result"]["content"][0]["text"]
            .as_str()
            .expect("applied text");
        assert!(applied_txt.contains("(applied)"), "applied={applied_txt}");
        assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
            .unwrap()
            .contains("99"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_overlap_and_diff_summary_preserve_6_tool_schema_and_budgeted_json() {
        let dir = make_temp_repo("overlap_diff_mcp");
        let git_cmd = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .current_dir(&dir)
                .args(args)
                .status()
                .expect("git");
            assert!(st.success(), "git {args:?} failed");
        };
        git_cmd(&["init", "-b", "main"]);
        git_cmd(&["config", "user.email", "test@fcg.local"]);
        git_cmd(&["config", "user.name", "FCG Test"]);
        git_cmd(&["add", "."]);
        git_cmd(&["commit", "-m", "init"]);

        // Edit src/lib.rs so diff:summary has a modified symbol.
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn target_fn() -> i32 {\n    100\n}\n\npub fn caller_fn() -> i32 {\n    target_fn()\n}\n",
        )
        .expect("edit lib.rs");

        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let freshness = FreshnessState::default();
        let mut cache = SliceSessionCache::new();

        // 1. Default schema stays strictly 6 tools.
        let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let list_resp =
            handle_request(&engine, &freshness, false, &mut cache, &list_req).expect("list");
        assert_eq!(list_resp["result"]["tools"].as_array().unwrap().len(), 6);

        // 2. fcg_impact target="overlap:all" works in both text and budgeted JSON modes.
        for as_json in [false, true] {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "fcg_impact",
                    "arguments": { "target": "overlap:all", "maxTokens": 256, "json": as_json }
                }
            });
            let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
            let text = resp["result"]["content"][0]["text"].as_str().expect("text");
            assert!(estimate_tokens(text) <= 256, "exceeded budget: {text}");
            if as_json {
                let v: Value = serde_json::from_str(text).expect("valid overlap JSON");
                assert_eq!(v["peers_checked"], 0);
                assert!(v.get("freshness").is_some());
            } else {
                assert!(text.contains("# fcg_overlap"), "text={text}");
            }
        }

        // 3. fcg_slice spans=["diff:summary:HEAD"] returns compact symbol summary + valid JSON.
        for as_json in [false, true] {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "fcg_slice",
                    "arguments": { "spans": ["diff:summary:HEAD"], "maxTokens": 256, "json": as_json }
                }
            });
            let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
            let text = resp["result"]["content"][0]["text"].as_str().expect("text");
            assert!(estimate_tokens(text) <= 256, "exceeded budget: {text}");
            if as_json {
                let v: Value = serde_json::from_str(text).expect("valid diff summary JSON");
                assert_eq!(v["summary"], Value::Bool(true));
                assert_eq!(v["total_files"], 1);
            } else {
                assert!(text.contains("# fcg_diff_summary"), "text={text}");
                assert!(text.contains("target_fn"), "text={text}");
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outline_defaults_to_compact_and_saves_tokens() {
        let dir = make_temp_repo("outline_compact");
        let engine = Engine::open(&dir).expect("open engine");
        engine.sync().expect("sync repo");

        let freshness = FreshnessState::default();
        let mut cache = SliceSessionCache::new();

        let compact_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "fcg_outline",
                "arguments": { "paths": ["src/lib.rs"] }
            }
        });
        let full_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "fcg_outline",
                "arguments": { "paths": ["src/lib.rs"], "compact": false }
            }
        });
        let compact_resp =
            handle_request(&engine, &freshness, false, &mut cache, &compact_req).expect("compact");
        let full_resp =
            handle_request(&engine, &freshness, false, &mut cache, &full_req).expect("full");

        let compact_txt = compact_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("compact text");
        let full_txt = full_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("full text");

        assert!(
            compact_txt.contains("fn: target_fn, caller_fn"),
            "compact={compact_txt}"
        );
        assert!(!compact_txt.contains("-> i32"), "compact={compact_txt}");
        assert!(
            full_txt.contains("pub fn target_fn() -> i32"),
            "full={full_txt}"
        );
        assert!(
            estimate_tokens(compact_txt) < estimate_tokens(full_txt),
            "expected compact ({}) < full ({})",
            estimate_tokens(compact_txt),
            estimate_tokens(full_txt)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
