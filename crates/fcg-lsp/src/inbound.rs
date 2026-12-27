//! Everything a language server sends: responses, its own requests and notifications.

use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::ChildStdout;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use serde_json::{json, Value};

use crate::error::LspError;
use crate::framing::{read_lsp_frame, MAX_FRAME_BYTES};
use crate::outbound::Outbox;
use crate::security::{file_uri_to_path, sanitize_text};

/// Maximum number of distinct files tracked in the published-diagnostics cache per server.
const MAX_DIAGNOSTIC_FILES: usize = 512;

/// Maximum diagnostics retained per file.
const MAX_DIAGNOSTICS_PER_FILE: usize = 200;

pub(crate) type PendingMap = HashMap<u64, mpsc::SyncSender<Result<Value, LspError>>>;

/// Bounded in-memory cache of `textDocument/publishDiagnostics` notifications.
#[derive(Default)]
pub(crate) struct DiagnosticsStore {
    by_path: HashMap<PathBuf, Vec<Value>>,
    generations: HashMap<PathBuf, u64>,
    versions: HashMap<PathBuf, Option<i64>>,
    dirty: HashSet<PathBuf>,
}

impl DiagnosticsStore {
    pub(crate) fn update(&mut self, path: PathBuf, mut items: Vec<Value>, version: Option<i64>) {
        if let (Some(incoming), Some(Some(previous))) = (version, self.versions.get(&path)) {
            if incoming < *previous {
                return;
            }
        }
        if items.len() > MAX_DIAGNOSTICS_PER_FILE {
            items.truncate(MAX_DIAGNOSTICS_PER_FILE);
        }
        if !self.by_path.contains_key(&path) && self.by_path.len() >= MAX_DIAGNOSTIC_FILES {
            if let Some(evict_key) = self.by_path.keys().next().cloned() {
                self.by_path.remove(&evict_key);
                self.generations.remove(&evict_key);
                self.versions.remove(&evict_key);
                self.dirty.remove(&evict_key);
            }
        }
        let next_gen = self
            .generations
            .get(&path)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        self.generations.insert(path.clone(), next_gen);
        self.dirty.insert(path.clone());
        self.versions.insert(path.clone(), version);
        self.by_path.insert(path, items);
    }

    pub(crate) fn drain_changes(&mut self) -> Vec<(PathBuf, Option<i64>, Vec<Value>)> {
        std::mem::take(&mut self.dirty)
            .into_iter()
            .map(|path| {
                let items = self.get(&path);
                let version = self.versions.get(&path).copied().flatten();
                (path, version, items)
            })
            .collect()
    }

    pub(crate) fn forget(&mut self, path: &Path) {
        self.dirty.remove(path);
        self.versions.remove(path);
        self.generations.remove(path);
        self.by_path.remove(path);
    }

    pub(crate) fn get(&self, path: &Path) -> Vec<Value> {
        self.by_path.get(path).cloned().unwrap_or_default()
    }

    /// Whether the cached list can describe `document_version`. A server that sends no version
    /// gets the benefit of the doubt.
    pub(crate) fn covers(&self, path: &Path, document_version: i64) -> bool {
        let published = self.versions.get(path).copied().flatten();
        published.is_none_or(|v| v >= document_version)
    }

    pub(crate) fn generation(&self, path: &Path) -> u64 {
        self.generations.get(path).copied().unwrap_or(0)
    }
}

/// Tracks active `$/progress` work-done tokens reported by the language server.
#[derive(Default)]
pub(crate) struct ProgressState {
    pub(crate) active_tokens: HashSet<String>,
}

impl ProgressState {
    pub(crate) fn handle(&mut self, params: &Value) {
        let Some(token_val) = params.get("token") else {
            return;
        };
        let token = match token_val {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return,
        };
        match params.pointer("/value/kind").and_then(Value::as_str) {
            Some("begin") => {
                self.active_tokens.insert(token);
            }
            Some("end") => {
                self.active_tokens.remove(&token);
            }
            _ => {}
        }
    }
}

/// State the reader thread shares with the client.
pub(crate) struct Inbound {
    pub(crate) outbox: Outbox,
    pub(crate) pending: Arc<Mutex<PendingMap>>,
    pub(crate) diagnostics: Arc<(Mutex<DiagnosticsStore>, Condvar)>,
    pub(crate) progress: Arc<Mutex<ProgressState>>,
    pub(crate) closed: Arc<AtomicBool>,
}

impl Inbound {
    /// Dispatches `stdout` until it closes, then fails whatever is still waiting.
    pub(crate) fn spawn(
        self,
        thread_name: String,
        stdout: ChildStdout,
    ) -> std::io::Result<JoinHandle<()>> {
        std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                while let Ok(Some(msg)) = read_lsp_frame(&mut reader, MAX_FRAME_BYTES) {
                    dispatch_incoming(
                        &msg,
                        &self.outbox,
                        &self.pending,
                        &self.diagnostics,
                        &self.progress,
                    );
                }
                self.closed.store(true, Ordering::SeqCst);
                self.diagnostics.1.notify_all();
                fail_all_pending(&self.pending);
            })
    }
}

fn dispatch_incoming(
    msg: &Value,
    outbox: &Outbox,
    pending: &Arc<Mutex<PendingMap>>,
    diagnostics: &Arc<(Mutex<DiagnosticsStore>, Condvar)>,
    progress: &Arc<Mutex<ProgressState>>,
) {
    let has_method = msg.get("method").and_then(Value::as_str);
    let has_id = msg.get("id").filter(|v| !v.is_null());

    match (has_method, has_id) {
        (None, Some(id_val)) => {
            let Some(id) = id_val.as_u64() else {
                return;
            };
            let sender = pending.lock().ok().and_then(|mut map| map.remove(&id));
            if let Some(tx) = sender {
                let outcome = if let Some(err) = msg.get("error") {
                    let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32603);
                    let message = err
                        .get("message")
                        .and_then(Value::as_str)
                        .map(sanitize_text)
                        .unwrap_or_else(|| "unknown LSP error".to_owned());
                    Err(LspError::RpcError { code, message })
                } else {
                    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                };
                let _ = tx.send(outcome);
            }
        }
        (Some(method), Some(id_val)) => {
            let reply = handle_server_request(method, id_val, msg.get("params"));
            outbox.post(reply);
        }
        (Some("$/progress"), None) => {
            if let Some(params) = msg.get("params") {
                if let Ok(mut state) = progress.lock() {
                    state.handle(params);
                }
            }
        }
        (Some("textDocument/publishDiagnostics"), None) => {
            if let Some(params) = msg.get("params") {
                if let Some(uri) = params.get("uri").and_then(Value::as_str) {
                    if let Some(raw_path) = file_uri_to_path(uri) {
                        let canonical = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
                        let items = params
                            .get("diagnostics")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if let Ok(mut store) = diagnostics.0.lock() {
                            store.update(
                                canonical,
                                items,
                                params.get("version").and_then(Value::as_i64),
                            );
                            diagnostics.1.notify_all();
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn handle_server_request(method: &str, id: &Value, params: Option<&Value>) -> Value {
    match method {
        "workspace/applyEdit" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "applied": false,
                "failureReason": "fcg-lsp is strictly read-only"
            }
        }),
        "window/workDoneProgress/create"
        | "workspace/diagnostic/refresh"
        | "client/registerCapability"
        | "client/unregisterCapability" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": Value::Null
        }),
        "workspace/configuration" => {
            let count = params
                .and_then(|p| p.get("items"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
                .min(256);
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": vec![Value::Null; count]
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": "method not supported by read-only fcg-lsp client"
            }
        }),
    }
}

pub(crate) fn fail_all_pending(pending: &Arc<Mutex<PendingMap>>) {
    if let Ok(mut map) = pending.lock() {
        for (_, tx) in map.drain() {
            let _ = tx.send(Err(LspError::ServerClosed));
        }
    }
}
