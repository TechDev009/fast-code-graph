use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::LspError;
use crate::inbound::{fail_all_pending, DiagnosticsStore, Inbound, PendingMap, ProgressState};
use crate::outbound::Outbox;
use crate::process::LspProcess;
use crate::registry::ServerSpec;
use crate::security::{path_to_file_uri, sanitize_text};

/// Maximum source file size synchronized to an LSP server (4 MiB).
const MAX_DOCUMENT_BYTES: u64 = 4 * 1024 * 1024;

/// Longest a notification may wait for the server to read it.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Startup window for the server's first progress notification to reach the reader thread.
const INITIAL_PROGRESS_GRACE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
struct OpenDocState {
    version: i32,
    hash: [u8; 32],
}

/// Stateful JSON-RPC 2.0 client for a single supervised language server process.
pub struct LspClient {
    server_name: String,
    process: Mutex<LspProcess>,
    outbox: Outbox,
    pending: Arc<Mutex<PendingMap>>,
    diagnostics: Arc<(Mutex<DiagnosticsStore>, Condvar)>,
    progress: Arc<Mutex<ProgressState>>,
    initial_progress_check_pending: AtomicBool,
    open_docs: Mutex<HashMap<PathBuf, OpenDocState>>,
    next_id: AtomicU64,
    shutdown_started: AtomicBool,
    closed: Arc<AtomicBool>,
    server_version: Option<String>,
    supports_pull_diagnostics: bool,
    last_used: Mutex<Instant>,
    _reader_thread: Option<JoinHandle<()>>,
}

impl LspClient {
    /// Spawns and initializes a language server for `project_root`.
    pub fn start(
        bin: &Path,
        spec: &ServerSpec,
        project_root: &Path,
        init_timeout: Duration,
    ) -> Result<Self, LspError> {
        let init_options = crate::trust::initialization_options(
            spec.language,
            bin,
            project_root,
            crate::trust::workspace_trusted(),
        )?;
        let (process, stdin, stdout) = LspProcess::spawn(bin, spec, project_root)?;
        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
        let diagnostics: Arc<(Mutex<DiagnosticsStore>, Condvar)> =
            Arc::new((Mutex::new(DiagnosticsStore::default()), Condvar::new()));
        let closed = Arc::new(AtomicBool::new(false));

        let progress: Arc<Mutex<ProgressState>> = Arc::new(Mutex::new(ProgressState::default()));

        let outbox = Outbox::start(format!("fcg-lsp-write-{}", spec.server_name), stdin)?;
        let reader_thread = Inbound {
            outbox: outbox.clone(),
            pending: Arc::clone(&pending),
            diagnostics: Arc::clone(&diagnostics),
            progress: Arc::clone(&progress),
            closed: Arc::clone(&closed),
        }
        .spawn(format!("fcg-lsp-read-{}", spec.server_name), stdout)?;

        let mut client = Self {
            server_name: spec.server_name.clone(),
            process: Mutex::new(process),
            outbox,
            pending,
            diagnostics,
            progress,
            initial_progress_check_pending: AtomicBool::new(true),
            open_docs: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            shutdown_started: AtomicBool::new(false),
            closed,
            server_version: None,
            supports_pull_diagnostics: false,
            last_used: Mutex::new(Instant::now()),
            _reader_thread: Some(reader_thread),
        };

        client.initialize(project_root, init_options, init_timeout)?;
        Ok(client)
    }

    fn initialize(
        &mut self,
        project_root: &Path,
        init_options: Option<Value>,
        timeout: Duration,
    ) -> Result<(), LspError> {
        let root_uri = path_to_file_uri(project_root)?;
        let root_name = project_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workspace".to_owned());

        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": {
                "name": "fcg-lsp",
                "version": env!("CARGO_PKG_VERSION")
            },
            "rootUri": root_uri,
            "workspaceFolders": [{
                "uri": root_uri,
                "name": root_name
            }],
            "capabilities": {
                "window": {
                    "workDoneProgress": true
                },
                "workspace": {
                    "applyEdit": false,
                    "workspaceFolders": true
                },
                "textDocument": {
                    "synchronization": {
                        "dynamicRegistration": false,
                        "didSave": false
                    },
                    "hover": {
                        "contentFormat": ["markdown", "plaintext"]
                    },
                    "definition": {
                        "linkSupport": true
                    },
                    "typeDefinition": {
                        "linkSupport": true
                    },
                    "implementation": {
                        "linkSupport": true
                    },
                    "references": {},
                    "documentSymbol": {
                        "hierarchicalDocumentSymbolSupport": true
                    },
                    "callHierarchy": {},
                    "typeHierarchy": {},
                    "completion": {
                        "completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["markdown", "plaintext"]
                        }
                    },
                    "signatureHelp": {
                        "signatureInformation": {
                            "documentationFormat": ["markdown", "plaintext"],
                            "parameterInformation": {
                                "labelOffsetSupport": true
                            },
                            "activeParameterSupport": true
                        }
                    },
                    "formatting": {},
                    "codeAction": {
                        "codeActionLiteralSupport": {
                            "codeActionKind": {
                                "valueSet": [
                                    "quickfix",
                                    "refactor",
                                    "source",
                                    "source.organizeImports",
                                    "source.fixAll"
                                ]
                            }
                        },
                        "isPreferredSupport": true
                    },
                    "publishDiagnostics": {},
                    "diagnostic": {}
                }
            }
        });

        if let (Some(options), Some(obj)) = (init_options, params.as_object_mut()) {
            obj.insert("initializationOptions".to_owned(), options);
        }

        let result = match self.request("initialize", params, timeout) {
            Ok(res) => res,
            Err(LspError::ServerClosed) => {
                let tail = sanitize_text(&self.stderr_snapshot());
                let tail = tail.trim();
                if tail.is_empty() {
                    return Err(LspError::ServerClosed);
                }
                let snippet: String = tail
                    .lines()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" | ");
                return Err(LspError::Protocol(format!(
                    "{} exited during initialize: {snippet}",
                    self.server_name
                )));
            }
            Err(err) => return Err(err),
        };
        self.server_version = result
            .pointer("/serverInfo/version")
            .and_then(Value::as_str)
            .map(sanitize_text);
        self.supports_pull_diagnostics = result
            .pointer("/capabilities/diagnosticProvider")
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));

        self.notify("initialized", json!({}))?;
        Ok(())
    }

    /// Returns the server name (e.g. `rust-analyzer`).
    pub fn server_name(&self) -> &str {
        &self.server_name
    }

    /// Returns the server version reported during `initialize`, if any.
    pub fn server_version(&self) -> Option<&str> {
        self.server_version.as_deref()
    }

    /// Returns `true` if the server has active `$/progress` work items (e.g. indexing).
    pub fn is_indexing(&self) -> bool {
        self.progress
            .lock()
            .map(|p| !p.active_tokens.is_empty())
            .unwrap_or(false)
    }

    /// Waits up to `timeout` for active `$/progress` indexing tokens to finish.
    /// On the first check, allows the initial progress notification to reach the reader thread.
    /// Returns `true` if the server is idle/ready, `false` if still indexing at deadline.
    pub fn wait_until_ready(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        let initial_check = self
            .initial_progress_check_pending
            .swap(false, Ordering::SeqCst);
        if initial_check && !self.is_indexing() {
            let grace_deadline = deadline.min(Instant::now() + INITIAL_PROGRESS_GRACE);
            while Instant::now() < grace_deadline {
                if self.closed.load(Ordering::SeqCst) {
                    return false;
                }
                if self.is_indexing() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if !self.is_indexing() {
            return true;
        }
        while Instant::now() < deadline {
            if self.closed.load(Ordering::SeqCst) {
                return false;
            }
            if !self.is_indexing() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        !self.is_indexing()
    }

    /// Returns `true` if the server advertises LSP 3.17 pull diagnostics (`textDocument/diagnostic`).
    pub fn supports_pull_diagnostics(&self) -> bool {
        self.supports_pull_diagnostics
    }

    /// Returns `true` if the reader is still active and the OS process is running.
    pub fn is_alive(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        self.process
            .lock()
            .map(|mut p| p.is_alive())
            .unwrap_or(false)
    }

    /// Returns the timestamp of the last completed request.
    pub fn last_used(&self) -> Instant {
        self.last_used
            .lock()
            .map(|t| *t)
            .unwrap_or_else(|_| Instant::now())
    }

    fn touch(&self) {
        if let Ok(mut guard) = self.last_used.lock() {
            *guard = Instant::now();
        }
    }

    /// Sends a JSON-RPC request and waits up to `timeout` for the matching response.
    pub fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(LspError::ServerClosed);
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::sync_channel::<Result<Value, LspError>>(1);
        {
            let mut map = self.pending.lock().map_err(|_| LspError::LockPoisoned)?;
            map.insert(id, tx);
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });

        let deadline = Instant::now() + timeout;
        if let Err(err) = self.write(method, payload, timeout) {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&id);
            }
            return Err(err);
        }

        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(res) => {
                self.touch();
                res
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&id);
                }
                self.outbox.post(json!({
                    "jsonrpc": "2.0",
                    "method": "$/cancelRequest",
                    "params": { "id": id }
                }));
                Err(LspError::Timeout {
                    method: method.to_owned(),
                    timeout_ms: timeout.as_millis() as u64,
                })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(LspError::ServerClosed),
        }
    }

    /// Sends a JSON-RPC notification (no response expected).
    pub fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(LspError::ServerClosed);
        }
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        });
        self.write(method, payload, WRITE_TIMEOUT)?;
        self.touch();
        Ok(())
    }

    /// A server that stops reading is killed: its stream may hold half a frame.
    fn write(&self, method: &str, payload: Value, timeout: Duration) -> Result<(), LspError> {
        let result = self.outbox.send(payload, method, timeout);
        if matches!(result, Err(LspError::Timeout { .. })) {
            self.closed.store(true, Ordering::SeqCst);
            if let Ok(mut process) = self.process.lock() {
                process.terminate();
            }
            fail_all_pending(&self.pending);
            self.diagnostics.1.notify_all();
        }
        result
    }

    /// Ensures `canonical_path` is opened and up-to-date on the language server, preferring
    /// an optional in-memory `text_override` buffer (never written to disk) when provided.
    /// Returns `(uri, doc_changed)` where `doc_changed` is `true` if `didOpen`/`didChange` was sent.
    pub fn ensure_document_synced_with_content(
        &self,
        canonical_path: &Path,
        language_id: &str,
        text_override: Option<&str>,
    ) -> Result<(String, bool), LspError> {
        let uri = path_to_file_uri(canonical_path)?;
        let owned_text;
        let text: &str = match text_override {
            Some(buf) => {
                if buf.len() as u64 > MAX_DOCUMENT_BYTES {
                    return Err(LspError::FrameTooLarge {
                        limit: MAX_DOCUMENT_BYTES as usize,
                    });
                }
                buf
            }
            None => {
                let file = std::fs::File::open(canonical_path)?;
                let mut buf = Vec::new();
                file.take(MAX_DOCUMENT_BYTES + 1).read_to_end(&mut buf)?;
                if buf.len() as u64 > MAX_DOCUMENT_BYTES {
                    return Err(LspError::FrameTooLarge {
                        limit: MAX_DOCUMENT_BYTES as usize,
                    });
                }
                owned_text = String::from_utf8(buf)
                    .map_err(|_| LspError::InvalidPath("file is not valid UTF-8".into()))?;
                &owned_text
            }
        };
        let hash = *blake3::hash(text.as_bytes()).as_bytes();

        let action = {
            let mut docs = self.open_docs.lock().map_err(|_| LspError::LockPoisoned)?;
            match docs.get_mut(canonical_path) {
                None => {
                    docs.insert(
                        canonical_path.to_path_buf(),
                        OpenDocState { version: 1, hash },
                    );
                    Some((true, 1))
                }
                Some(state) if state.hash != hash => {
                    state.version = state.version.saturating_add(1);
                    state.hash = hash;
                    Some((false, state.version))
                }
                Some(_) => None,
            }
        };

        let mut changed = false;
        if let Some((is_open, version)) = action {
            changed = true;
            if is_open {
                self.notify(
                    "textDocument/didOpen",
                    json!({
                        "textDocument": {
                            "uri": uri,
                            "languageId": language_id,
                            "version": version,
                            "text": text
                        }
                    }),
                )?;
            } else {
                self.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {
                            "uri": uri,
                            "version": version
                        },
                        "contentChanges": [{ "text": text }]
                    }),
                )?;
            }
        }

        Ok((uri, changed))
    }

    /// Returns the monotonic `publishDiagnostics` generation counter for `canonical_path`.
    pub fn diagnostics_generation(&self, canonical_path: &Path) -> u64 {
        self.diagnostics
            .0
            .lock()
            .map(|store| store.generation(canonical_path))
            .unwrap_or(0)
    }

    /// Waits up to `timeout` for a new `publishDiagnostics` notification newer than `prev_gen`,
    /// returning the latest cached diagnostics for `canonical_path`.
    pub fn wait_for_diagnostics_after(
        &self,
        canonical_path: &Path,
        prev_gen: u64,
        timeout: Duration,
    ) -> Vec<Value> {
        self.wait_for_diagnostics_after_checked(canonical_path, prev_gen, timeout)
            .0
    }

    /// Like [`Self::wait_for_diagnostics_after`], also reporting whether a notification newer than
    /// `prev_gen` actually arrived. An empty list with `false` means "no answer", not "no errors".
    pub fn wait_for_diagnostics_after_checked(
        &self,
        canonical_path: &Path,
        prev_gen: u64,
        timeout: Duration,
    ) -> (Vec<Value>, bool) {
        let (lock, cvar) = &*self.diagnostics;
        let Ok(mut store) = lock.lock() else {
            return (Vec::new(), false);
        };
        let deadline = Instant::now() + timeout;
        while store.generation(canonical_path) <= prev_gen && !self.closed.load(Ordering::SeqCst) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match cvar.wait_timeout(store, remaining) {
                Ok((guard, wait_res)) => {
                    store = guard;
                    if wait_res.timed_out() {
                        break;
                    }
                }
                Err(_) => return (Vec::new(), false),
            }
        }
        let fresh = store.generation(canonical_path) > prev_gen;
        (store.get(canonical_path), fresh)
    }

    /// Returns cached `publishDiagnostics` items for `canonical_path`.
    pub fn cached_diagnostics(&self, canonical_path: &Path) -> Vec<Value> {
        self.diagnostics
            .0
            .lock()
            .map(|store| store.get(canonical_path))
            .unwrap_or_default()
    }

    /// Returns a bounded snapshot of recent server stderr for troubleshooting.
    pub fn stderr_snapshot(&self) -> String {
        self.process
            .lock()
            .map(|p| p.stderr_snapshot())
            .unwrap_or_default()
    }

    /// Performs a polite LSP `shutdown` + `exit` handshake, then terminates the process group.
    /// Guarded so concurrent callers never race or double-terminate.
    pub fn shutdown(&self) {
        if self.shutdown_started.swap(true, Ordering::SeqCst) {
            return;
        }
        if !self.closed.load(Ordering::SeqCst) {
            let _ = self.request("shutdown", Value::Null, Duration::from_millis(1200));
            let _ = self.notify("exit", Value::Null);
            self.closed.store(true, Ordering::SeqCst);
            self.diagnostics.1.notify_all();
        }
        if let Ok(mut proc_guard) = self.process.lock() {
            proc_guard.terminate();
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}
