use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::client::LspClient;
use crate::error::LspError;
use crate::registry::{
    builtin_spec, detect_project_root, resolve_server_binary, LspLanguage, ServerSpec,
};
use crate::rename::{plan_and_optionally_apply_workspace_edit, validate_new_name, LspRenameResult};
use crate::security::{canonicalize_root, is_sensitive_rel_path, resolve_contained_file};
use crate::translate::{
    parse_call_hierarchy, parse_code_actions, parse_completions, parse_diagnostics,
    parse_document_symbols, parse_hover, parse_locations, parse_signature_help, parse_text_edits,
    parse_type_hierarchy, CallDirection, LspCallEdge, LspCodeAction, LspCompletionItem,
    LspDiagnostic, LspHover, LspLocation, LspServerStatus, LspSignatureHelp, LspStatusReport,
    LspSymbol, LspTextEdit, LspTypeHierarchyItem, TypeDirection,
};

/// Configuration knobs for `LspBroker`.
#[derive(Debug, Clone)]
pub struct LspBrokerConfig {
    /// Maximum concurrent running language servers across roots/languages (LRU evicted).
    pub max_servers: usize,
    /// Idle duration before an unused language server is automatically shut down.
    pub idle_ttl: Duration,
    /// Hard deadline for `initialize` handshake.
    pub init_timeout: Duration,
    /// Default hard deadline for point queries (`definition`, `hover`, `symbols`, `call_hierarchy`).
    pub request_timeout: Duration,
    /// Hard deadline for heavier queries (`references`, `diagnostics`).
    pub heavy_timeout: Duration,
    /// Maximum time to wait for active `$/progress` indexing before returning `ServerStillLoading`.
    pub readiness_timeout: Duration,
    /// Consecutive crashes within `circuit_breaker_window` before tripping the breaker.
    pub circuit_breaker_threshold: usize,
    /// Cooldown window for the crash circuit breaker.
    pub circuit_breaker_window: Duration,
}

impl Default for LspBrokerConfig {
    fn default() -> Self {
        Self {
            max_servers: 4,
            idle_ttl: Duration::from_secs(300),
            init_timeout: Duration::from_secs(20),
            request_timeout: Duration::from_secs(5),
            heavy_timeout: Duration::from_secs(15),
            readiness_timeout: Duration::from_secs(10),
            circuit_breaker_threshold: 3,
            circuit_breaker_window: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PoolKey {
    project_root: PathBuf,
    group: LspLanguage,
}

struct PreparedQuery {
    canonical_root: PathBuf,
    canonical_file: PathBuf,
    rel: String,
    uri: String,
    client: Arc<LspClient>,
    key: PoolKey,
    timeout: Duration,
    doc_changed: bool,
    prev_diag_gen: u64,
}

#[derive(Default)]
struct CrashTracker {
    timestamps: Vec<Instant>,
}

impl CrashTracker {
    fn record_failure(&mut self, window: Duration) {
        let now = Instant::now();
        self.timestamps
            .retain(|ts| now.duration_since(*ts) < window);
        self.timestamps.push(now);
    }

    fn is_open(&mut self, threshold: usize, window: Duration) -> bool {
        let now = Instant::now();
        self.timestamps
            .retain(|ts| now.duration_since(*ts) < window);
        self.timestamps.len() >= threshold
    }
}

struct BrokerInner {
    servers: HashMap<PoolKey, Arc<LspClient>>,
    crashes: HashMap<PoolKey, CrashTracker>,
    overrides: HashMap<LspLanguage, ServerSpec>,
    config: LspBrokerConfig,
}

impl BrokerInner {
    fn spec_for(&self, lang: LspLanguage) -> ServerSpec {
        let group = lang.server_group();
        self.overrides
            .get(&group)
            .cloned()
            .unwrap_or_else(|| builtin_spec(group))
    }

    fn reap_idle(&mut self) {
        let now = Instant::now();
        let ttl = self.config.idle_ttl;
        self.servers.retain(|_, client| {
            if Arc::strong_count(client) > 1 {
                return true;
            }
            client.is_alive() && now.duration_since(client.last_used()) < ttl
        });
    }

    fn evict_lru_if_full(&mut self) {
        while self.servers.len() >= self.config.max_servers {
            let oldest = self
                .servers
                .iter()
                .filter(|(_, c)| Arc::strong_count(c) == 1)
                .min_by_key(|(_, c)| c.last_used())
                .map(|(k, _)| k.clone());
            let Some(key) = oldest else {
                break;
            };
            self.servers.remove(&key);
        }
    }
}

/// Multi-language, multi-root read-only LSP broker with LRU eviction, idle reaping,
/// hard per-request deadlines, and a crash circuit-breaker.
pub struct LspBroker {
    inner: Mutex<BrokerInner>,
}

impl Default for LspBroker {
    fn default() -> Self {
        Self::new(LspBrokerConfig::default())
    }
}

impl LspBroker {
    /// Creates a new broker with the supplied configuration.
    pub fn new(config: LspBrokerConfig) -> Self {
        Self {
            inner: Mutex::new(BrokerInner {
                servers: HashMap::new(),
                crashes: HashMap::new(),
                overrides: HashMap::new(),
                config: LspBrokerConfig {
                    max_servers: config.max_servers.max(1),
                    ..config
                },
            }),
        }
    }

    /// Creates a new broker and applies validated overrides from the user-owned
    /// `~/.config/fcg/lsp.toml` (never from untrusted repository files).
    pub fn with_user_config(config: LspBrokerConfig) -> Self {
        let broker = Self::new(config);
        for spec in crate::user_config::load_user_specs() {
            let _ = broker.register_spec(spec);
        }
        broker
    }

    /// Registers a custom `ServerSpec` override for a language group.
    pub fn register_spec(&self, spec: ServerSpec) -> Result<(), LspError> {
        let mut inner = self.inner.lock().map_err(|_| LspError::LockPoisoned)?;
        inner.overrides.insert(spec.language.server_group(), spec);
        Ok(())
    }

    /// Returns availability and runtime status of all built-in language servers for `root`.
    pub fn status(&self, root: &Path) -> Result<LspStatusReport, LspError> {
        let canonical_root = canonicalize_root(root)?;
        let mut inner = self.inner.lock().map_err(|_| LspError::LockPoisoned)?;
        inner.reap_idle();

        let threshold = inner.config.circuit_breaker_threshold;
        let window = inner.config.circuit_breaker_window;
        let max_servers = inner.config.max_servers;
        let active_servers = inner.servers.len();

        let groups = LspLanguage::ALL_SERVER_GROUPS;

        let mut servers = Vec::with_capacity(groups.len());
        for &group in groups {
            let spec = inner.spec_for(group);
            let bin = resolve_server_binary(&spec);
            let running_client = inner
                .servers
                .iter()
                .find(|(k, _)| k.group == group && k.project_root.starts_with(&canonical_root))
                .map(|(_, c)| Arc::clone(c));
            let unhealthy = inner.crashes.iter_mut().any(|(k, tracker)| {
                k.group == group
                    && k.project_root.starts_with(&canonical_root)
                    && tracker.is_open(threshold, window)
            });

            servers.push(LspServerStatus {
                language: group,
                server_name: spec.server_name,
                available: bin.is_some(),
                running: running_client.is_some(),
                binary_path: bin.as_ref().map(|p| p.to_string_lossy().into_owned()),
                server_version: running_client
                    .as_ref()
                    .and_then(|c| c.server_version().map(str::to_owned)),
                install_hint: if bin.is_none() {
                    Some(spec.install_hint)
                } else {
                    None
                },
                unhealthy,
            });
        }

        Ok(LspStatusReport {
            workspace_root: canonical_root.to_string_lossy().into_owned(),
            active_servers,
            max_servers,
            servers,
        })
    }

    /// Resolves `textDocument/definition` (falling back to `textDocument/typeDefinition`)
    /// at 1-indexed `(line, col)`.
    pub fn definition(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        limit: usize,
    ) -> Result<Vec<LspLocation>, LspError> {
        let q = self.prepare_file_query(root, file, false)?;
        let params = position_params(&q.uri, line, col);
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/definition", params.clone(), q.timeout)
        })?;
        let mut locs = parse_locations(&q.canonical_root, &raw, limit);
        if locs.is_empty() {
            if let Ok(type_raw) = self.run_guarded(&q.key, || {
                q.client
                    .request("textDocument/typeDefinition", params, q.timeout)
            }) {
                locs = parse_locations(&q.canonical_root, &type_raw, limit);
            }
        }
        Ok(locs)
    }

    /// Resolves `textDocument/implementation` at 1-indexed `(line, col)`.
    pub fn implementations(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        limit: usize,
    ) -> Result<Vec<LspLocation>, LspError> {
        let q = self.prepare_file_query(root, file, true)?;
        let params = position_params(&q.uri, line, col);
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/implementation", params, q.timeout)
        })?;
        Ok(parse_locations(&q.canonical_root, &raw, limit))
    }

    /// Resolves `textDocument/references` at 1-indexed `(line, col)`.
    pub fn references(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        include_declaration: bool,
        limit: usize,
    ) -> Result<Vec<LspLocation>, LspError> {
        let q = self.prepare_file_query(root, file, true)?;
        let params = json!({
            "textDocument": { "uri": q.uri },
            "position": to_lsp_position(line, col),
            "context": { "includeDeclaration": include_declaration }
        });
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/references", params, q.timeout)
        })?;
        Ok(parse_locations(&q.canonical_root, &raw, limit))
    }

    /// Resolves `textDocument/hover` at 1-indexed `(line, col)`.
    pub fn hover(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
    ) -> Result<Option<LspHover>, LspError> {
        let q = self.prepare_file_query(root, file, false)?;
        let params = position_params(&q.uri, line, col);
        let raw = self.run_guarded(&q.key, || {
            q.client.request("textDocument/hover", params, q.timeout)
        })?;
        Ok(parse_hover(&raw))
    }

    /// Returns diagnostics for `file`, using LSP 3.17 pull diagnostics when supported and
    /// falling back to cached `textDocument/publishDiagnostics`.
    pub fn diagnostics(
        &self,
        root: &Path,
        file: &Path,
        severity_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LspDiagnostic>, LspError> {
        self.diagnostics_with_text(root, file, severity_filter, limit, None)
    }

    /// Returns diagnostics for `file`, optionally syncing an in-memory buffer snapshot first
    /// so errors update while typing without writing to disk.
    pub fn diagnostics_with_text(
        &self,
        root: &Path,
        file: &Path,
        severity_filter: Option<&str>,
        limit: usize,
        text_override: Option<&str>,
    ) -> Result<Vec<LspDiagnostic>, LspError> {
        self.diagnostics_with_text_checked(root, file, severity_filter, limit, text_override)
            .map(|(diags, _)| diags)
    }

    /// Like [`Self::diagnostics_with_text`], also reporting whether the server actually answered
    /// for this document version. `false` means the wait timed out, so an empty list proves nothing.
    pub fn diagnostics_with_text_checked(
        &self,
        root: &Path,
        file: &Path,
        severity_filter: Option<&str>,
        limit: usize,
        text_override: Option<&str>,
    ) -> Result<(Vec<LspDiagnostic>, bool), LspError> {
        let q = self.prepare_file_query_with_text(root, file, true, text_override)?;
        let (items, answered): (Vec<Value>, bool) = if q.client.supports_pull_diagnostics() {
            (self.pull_diagnostic_items(&q)?, true)
        } else if q.doc_changed || q.prev_diag_gen == 0 {
            q.client.wait_for_diagnostics_after_checked(
                &q.canonical_file,
                q.prev_diag_gen,
                Duration::from_millis(1800),
            )
        } else {
            (q.client.cached_diagnostics(&q.canonical_file), true)
        };
        Ok((
            parse_diagnostics(&q.rel, &items, severity_filter, limit),
            answered,
        ))
    }

    /// Generation of the last diagnostics notification seen for `file`; pair with
    /// [`Self::diagnostics_since`] to tell a fresh answer from a cached one.
    pub fn diagnostics_generation(&self, root: &Path, file: &Path) -> Result<u64, LspError> {
        let q = self.prepare_file_query_with_text(root, file, false, None)?;
        Ok(q.client.diagnostics_generation(&q.canonical_file))
    }

    /// Diagnostics for `file` that are newer than `since_gen`, waiting up to `wait` for the server
    /// to republish. The flag is `false` when only older, cached diagnostics were available.
    pub fn diagnostics_since(
        &self,
        root: &Path,
        file: &Path,
        since_gen: u64,
        severity_filter: Option<&str>,
        limit: usize,
        wait: Duration,
    ) -> Result<(Vec<LspDiagnostic>, bool), LspError> {
        let q = self.prepare_file_query_with_text(root, file, true, None)?;
        let (items, fresh): (Vec<Value>, bool) = if q.client.supports_pull_diagnostics() {
            (self.pull_diagnostic_items(&q)?, true)
        } else {
            q.client
                .wait_for_diagnostics_after_checked(&q.canonical_file, since_gen, wait)
        };
        Ok((
            parse_diagnostics(&q.rel, &items, severity_filter, limit),
            fresh,
        ))
    }

    fn pull_diagnostic_items(&self, q: &PreparedQuery) -> Result<Vec<Value>, LspError> {
        let params = json!({ "textDocument": { "uri": q.uri } });
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/diagnostic", params.clone(), q.timeout)
        })?;
        Ok(raw
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// Resolves `textDocument/completion` at 1-indexed `(line, col)` with optional in-memory buffer.
    pub fn completion(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        limit: usize,
        text_override: Option<&str>,
    ) -> Result<Vec<LspCompletionItem>, LspError> {
        let q = self.prepare_file_query_with_text(root, file, false, text_override)?;
        let params = position_params(&q.uri, line, col);
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/completion", params, q.timeout)
        })?;
        Ok(parse_completions(&raw, limit))
    }

    /// Resolves `textDocument/signatureHelp` at 1-indexed `(line, col)` with optional in-memory buffer.
    pub fn signature_help(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        text_override: Option<&str>,
    ) -> Result<Option<LspSignatureHelp>, LspError> {
        let q = self.prepare_file_query_with_text(root, file, false, text_override)?;
        let params = position_params(&q.uri, line, col);
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/signatureHelp", params, q.timeout)
        })?;
        Ok(parse_signature_help(&raw))
    }

    /// Resolves `textDocument/formatting` for `file` with optional in-memory buffer.
    pub fn formatting(
        &self,
        root: &Path,
        file: &Path,
        tab_size: u32,
        insert_spaces: bool,
        text_override: Option<&str>,
    ) -> Result<Vec<LspTextEdit>, LspError> {
        let q = self.prepare_file_query_with_text(root, file, false, text_override)?;
        let params = json!({
            "textDocument": { "uri": q.uri },
            "options": {
                "tabSize": tab_size.clamp(1, 16),
                "insertSpaces": insert_spaces
            }
        });
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/formatting", params, q.timeout)
        })?;
        Ok(parse_text_edits(&raw))
    }

    /// Resolves `textDocument/codeAction` for a 1-indexed range with optional in-memory buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn code_actions(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        end_line: u32,
        end_col: u32,
        limit: usize,
        text_override: Option<&str>,
    ) -> Result<Vec<LspCodeAction>, LspError> {
        let q = self.prepare_file_query_with_text(root, file, false, text_override)?;
        let req_start_line = line.saturating_sub(1);
        let req_end_line = end_line.max(line).saturating_sub(1);
        let overlapping_diags: Vec<Value> = q
            .client
            .cached_diagnostics(&q.canonical_file)
            .into_iter()
            .filter(|diag| {
                let d_start = diag
                    .pointer("/range/start/line")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let d_end = diag
                    .pointer("/range/end/line")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                match (d_start, d_end) {
                    (Some(ds), Some(de)) => ds <= req_end_line && de >= req_start_line,
                    _ => false,
                }
            })
            .collect();
        let params = json!({
            "textDocument": { "uri": q.uri },
            "range": {
                "start": to_lsp_position(line, col),
                "end": to_lsp_position(end_line.max(line), end_col)
            },
            "context": {
                "diagnostics": overlapping_diags
            }
        });
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/codeAction", params, q.timeout)
        })?;
        Ok(parse_code_actions(&q.canonical_file, &raw, limit))
    }

    /// Returns document symbols (`textDocument/documentSymbol`) for `file`.
    pub fn symbols(
        &self,
        root: &Path,
        file: &Path,
        limit: usize,
    ) -> Result<Vec<LspSymbol>, LspError> {
        let q = self.prepare_file_query(root, file, false)?;
        let params = json!({ "textDocument": { "uri": q.uri } });
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/documentSymbol", params, q.timeout)
        })?;
        Ok(parse_document_symbols(&q.rel, &raw, limit))
    }

    /// Resolves `prepareCallHierarchy` + `incomingCalls` / `outgoingCalls` at 1-indexed `(line, col)`.
    pub fn call_hierarchy(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        direction: CallDirection,
        limit: usize,
    ) -> Result<Vec<LspCallEdge>, LspError> {
        let q = self.prepare_file_query(root, file, false)?;
        let params = position_params(&q.uri, line, col);
        let prepared = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/prepareCallHierarchy", params, q.timeout)
        })?;
        let Some(first_item) = prepared.as_array().and_then(|arr| arr.first()).cloned() else {
            return Ok(Vec::new());
        };

        let method = match direction {
            CallDirection::Incoming => "callHierarchy/incomingCalls",
            CallDirection::Outgoing => "callHierarchy/outgoingCalls",
        };
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request(method, json!({ "item": first_item }), q.timeout)
        })?;
        Ok(parse_call_hierarchy(
            &q.canonical_root,
            &raw,
            direction,
            limit,
        ))
    }

    /// Resolves `prepareTypeHierarchy` + `supertypes` / `subtypes` at 1-indexed `(line, col)`.
    pub fn type_hierarchy(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        direction: TypeDirection,
        limit: usize,
    ) -> Result<Vec<LspTypeHierarchyItem>, LspError> {
        let q = self.prepare_file_query(root, file, false)?;
        let params = position_params(&q.uri, line, col);
        let prepared = self.run_guarded(&q.key, || {
            q.client
                .request("textDocument/prepareTypeHierarchy", params, q.timeout)
        })?;
        let Some(first_item) = prepared.as_array().and_then(|arr| arr.first()).cloned() else {
            return Ok(Vec::new());
        };
        let method = match direction {
            TypeDirection::Supertypes => "typeHierarchy/supertypes",
            TypeDirection::Subtypes => "typeHierarchy/subtypes",
        };
        let raw = self.run_guarded(&q.key, || {
            q.client
                .request(method, json!({ "item": first_item }), q.timeout)
        })?;
        Ok(parse_type_hierarchy(&q.canonical_root, &raw, limit))
    }

    /// Computes (and optionally atomically applies) a cross-file `textDocument/rename`
    /// at 1-indexed `(line, col)`.
    ///
    /// Always preflights 100% of affected files in memory (canonical root jail, sensitive-file
    /// block, non-overlapping UTF-16 ranges, and rejecting create/rename/delete resource ops)
    /// before writing anything to disk.
    pub fn rename(
        &self,
        root: &Path,
        file: &Path,
        line: u32,
        col: u32,
        new_name: &str,
        apply: bool,
    ) -> Result<LspRenameResult, LspError> {
        let validated = validate_new_name(new_name)?;
        let q = self.prepare_file_query(root, file, true)?;
        let params = json!({
            "textDocument": { "uri": q.uri },
            "position": to_lsp_position(line, col),
            "newName": validated
        });
        let raw = self.run_guarded(&q.key, || {
            q.client.request("textDocument/rename", params, q.timeout)
        })?;
        plan_and_optionally_apply_workspace_edit(&q.canonical_root, validated, &raw, apply)
    }

    fn prepare_file_query(
        &self,
        root: &Path,
        file: &Path,
        heavy: bool,
    ) -> Result<PreparedQuery, LspError> {
        self.prepare_file_query_with_text(root, file, heavy, None)
    }

    fn prepare_file_query_with_text(
        &self,
        root: &Path,
        file: &Path,
        heavy: bool,
        text_override: Option<&str>,
    ) -> Result<PreparedQuery, LspError> {
        let (canonical_root, canonical_file, rel, lang) = resolve_query_target(root, file)?;
        let (client, key, req_timeout) =
            self.acquire_client(&canonical_root, &canonical_file, lang)?;
        let (timeout, readiness_timeout) = {
            let inner = self.inner.lock().map_err(|_| LspError::LockPoisoned)?;
            let t = if heavy {
                inner.config.heavy_timeout
            } else {
                req_timeout
            };
            (t, inner.config.readiness_timeout)
        };
        let prev_diag_gen = client.diagnostics_generation(&canonical_file);
        let (uri, doc_changed) = client.ensure_document_synced_with_content(
            &canonical_file,
            lang.lsp_language_id(&canonical_file),
            text_override,
        )?;
        if !client.wait_until_ready(readiness_timeout) {
            return Err(LspError::ServerStillLoading {
                server: client.server_name().to_owned(),
            });
        }
        Ok(PreparedQuery {
            canonical_root,
            canonical_file,
            rel,
            uri,
            client,
            key,
            timeout,
            doc_changed,
            prev_diag_gen,
        })
    }

    /// Cleanly shuts down all running language servers managed by this broker.
    pub fn shutdown_all(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            for (_, client) in inner.servers.drain() {
                client.shutdown();
            }
        }
    }

    fn acquire_client(
        &self,
        canonical_root: &Path,
        canonical_file: &Path,
        lang: LspLanguage,
    ) -> Result<(Arc<LspClient>, PoolKey, Duration), LspError> {
        let group = lang.server_group();
        let (spec, init_timeout, req_timeout, key) = {
            let mut inner = self.inner.lock().map_err(|_| LspError::LockPoisoned)?;
            inner.reap_idle();

            let spec = inner.spec_for(group);
            let project_root =
                detect_project_root(canonical_root, canonical_file, &spec.root_markers);
            let key = PoolKey {
                project_root,
                group,
            };

            if let Some(existing) = inner.servers.get(&key) {
                if existing.is_alive() {
                    return Ok((Arc::clone(existing), key, inner.config.request_timeout));
                }
                inner.servers.remove(&key);
            }

            let threshold = inner.config.circuit_breaker_threshold;
            let window = inner.config.circuit_breaker_window;
            if let Some(tracker) = inner.crashes.get_mut(&key) {
                if tracker.is_open(threshold, window) {
                    return Err(LspError::ServerUnhealthy {
                        server: spec.server_name,
                    });
                }
            }

            (
                spec,
                inner.config.init_timeout,
                inner.config.request_timeout,
                key,
            )
        };

        let Some(bin) = resolve_server_binary(&spec) else {
            return Err(LspError::ServerNotFound {
                server: spec.server_name,
                hint: spec.install_hint,
            });
        };

        let started = match LspClient::start(&bin, &spec, &key.project_root, init_timeout) {
            Ok(c) => Arc::new(c),
            Err(err) => {
                self.record_crash(&key);
                return Err(err);
            }
        };

        let mut inner = self.inner.lock().map_err(|_| LspError::LockPoisoned)?;
        inner.reap_idle();
        inner.evict_lru_if_full();
        inner.servers.insert(key.clone(), Arc::clone(&started));
        Ok((started, key, req_timeout))
    }

    fn run_guarded<F>(&self, key: &PoolKey, op: F) -> Result<Value, LspError>
    where
        F: FnOnce() -> Result<Value, LspError>,
    {
        match op() {
            Ok(v) => Ok(v),
            Err(err) => {
                if matches!(err, LspError::ServerClosed | LspError::Io(_)) {
                    self.evict_and_record_crash(key);
                }
                Err(err)
            }
        }
    }

    fn record_crash(&self, key: &PoolKey) {
        if let Ok(mut inner) = self.inner.lock() {
            let window = inner.config.circuit_breaker_window;
            inner
                .crashes
                .entry(key.clone())
                .or_default()
                .record_failure(window);
        }
    }

    fn evict_and_record_crash(&self, key: &PoolKey) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(client) = inner.servers.remove(key) {
                client.shutdown();
            }
            let window = inner.config.circuit_breaker_window;
            inner
                .crashes
                .entry(key.clone())
                .or_default()
                .record_failure(window);
        }
    }
}

impl Drop for LspBroker {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

fn resolve_query_target(
    root: &Path,
    file: &Path,
) -> Result<(PathBuf, PathBuf, String, LspLanguage), LspError> {
    let canonical_root = canonicalize_root(root)?;
    let (canonical_file, rel) = resolve_contained_file(&canonical_root, file)?;
    if is_sensitive_rel_path(&rel) {
        return Err(LspError::PathEscape(PathBuf::from(rel)));
    }
    let lang = LspLanguage::from_path(&canonical_file)
        .ok_or_else(|| LspError::UnsupportedLanguage(rel.clone()))?;
    Ok((canonical_root, canonical_file, rel, lang))
}

fn to_lsp_position(line_1based: u32, col_1based: u32) -> Value {
    json!({
        "line": line_1based.saturating_sub(1),
        "character": col_1based.saturating_sub(1)
    })
}

fn position_params(uri: &str, line_1based: u32, col_1based: u32) -> Value {
    json!({
        "textDocument": { "uri": uri },
        "position": to_lsp_position(line_1based, col_1based)
    })
}
