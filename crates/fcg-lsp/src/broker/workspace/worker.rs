use super::*;
use crate::client::LspClient;
use crate::registry::LspLanguage;
use crate::security::{file_uri_to_path, path_to_file_uri};
use crate::translate::parse_diagnostics;
use std::collections::{HashSet, VecDeque};
use std::time::{Instant, SystemTime};
mod scan;
use scan::discover;

pub(super) struct Context {
    pub root: PathBuf,
    pub broker: Arc<LspBroker>,
    pub session: String,
    pub board: Arc<Mutex<Board>>,
    pub inbox: Arc<Mutex<Inbox>>,
    pub dependents: Dependents,
    pub notifications: bool,
    pub background: bool,
    pub max_servers: usize,
    pub keep_alive: bool,
    pub ttl: u64,
}

#[derive(Default)]
struct Queue {
    disk: BTreeMap<String, (SystemTime, u64)>,
    normal: VecDeque<String>,
    priority: VecDeque<String>,
    awaiting: HashMap<String, Instant>,
    publications: HashMap<String, (Instant, Value)>,
    finished: HashSet<String>,
    failed: HashSet<String>,
    retried: HashSet<String>,
    blocked: HashMap<(PathBuf, LspLanguage), String>,
    pulled: HashSet<usize>,
    versions: HashMap<String, u64>,
    active: HashSet<String>,
    saved: HashSet<String>,
    touched: HashMap<String, Instant>,
}

impl Context {
    fn send(&self, name: &str, data: Value) {
        if self.notifications {
            event(name, data);
        }
    }
    fn clients(&self) -> Vec<Arc<LspClient>> {
        self.broker
            .inner
            .lock()
            .map(|b| b.servers.values().cloned().collect())
            .unwrap_or_default()
    }
}

fn failure_code(error: &LspError) -> &'static str {
    match error {
        LspError::InvalidInput(message) if message.contains(crate::trust::TRUST_ENV) => {
            "LSP_WORKSPACE_UNTRUSTED"
        }
        _ => error.code(),
    }
}

impl Queue {
    fn commit(&mut self, c: &Context, path: &str, entry: Value) {
        if !self.disk.contains_key(path) && !self.active.contains(path) {
            return;
        }
        if let Ok(mut b) = c.board.lock() {
            b.set(path, entry);
        }
        self.awaiting.remove(path);
        self.finished.insert(path.to_owned());
        self.failed.remove(path);
    }

    fn invalidate(&mut self, c: &Context, path: &str) {
        self.retried.remove(path);
        self.finished.remove(path);
        self.failed.remove(path);
        self.publications.remove(path);
        self.awaiting.remove(path);
        if let Ok(mut b) = c.board.lock() {
            if b.files.contains_key(path) || self.active.contains(path) {
                b.set(path,json!({"path":path,"status":"pending","documentVersion":self.versions.get(path),"fresh":false,"diagnostics":[]}));
            }
        }
    }

    fn retry(&mut self, path: &str, error: &LspError) -> bool {
        if !matches!(
            error,
            LspError::Timeout { .. } | LspError::ServerStillLoading { .. }
        ) || !self.retried.insert(path.to_owned())
        {
            return false;
        }
        // Let cold servers finish indexing without blocking a newer editor request.
        if self.active.contains(path) {
            self.priority.push_back(path.to_owned());
        } else {
            self.normal.push_back(path.to_owned());
        }
        true
    }

    fn fail(&mut self, c: &Context, path: &str, code: &str) {
        self.commit(c,path,json!({"path":path,"documentVersion":self.versions.get(path),"status":code,"fresh":false,"diagnostics":[]}));
        self.failed.insert(path.to_owned());
    }

    fn record(&mut self, c: &Context, path: &str, items: &[Value], fresh: bool, push: bool) {
        if !self.disk.contains_key(path) && !self.active.contains(path) {
            return;
        }
        let parsed = parse_diagnostics(path, items, None, 150);
        if items.len() > 150 {
            if let Ok(mut b) = c.board.lock() {
                b.truncated = true;
            }
        }
        let row = json!({"path":path,"documentVersion":self.versions.get(path),"status":if fresh{"ready"}else{"partial"},"fresh":fresh,"diagnostics":parsed});
        if push {
            // Servers may publish syntax and semantic diagnostics separately for one version.
            self.publications.insert(path.into(), (Instant::now(), row));
        } else {
            self.commit(c, path, row);
        }
    }

    fn drain(&mut self, c: &Context) {
        for client in c.clients() {
            for (file, version, items) in client.take_publications() {
                if client.typescript_sync || client.supports_pull_diagnostics() {
                    continue;
                }
                let Ok(rel) = file.strip_prefix(&c.root) else {
                    continue;
                };
                let path = rel.to_string_lossy().replace('\\', "/");
                let expected = client.document_version(&file);
                if version.is_some() && expected.is_some() && version != expected {
                    continue;
                }
                if self.active.contains(&path) && expected.is_none() {
                    continue;
                }
                self.record(
                    c,
                    &path,
                    &items,
                    version.is_some() && version == expected,
                    true,
                );
            }
        }
        let ready: Vec<_> = self
            .publications
            .iter()
            .filter(|(_, (at, _))| at.elapsed() >= Duration::from_millis(180))
            .map(|(path, _)| path.clone())
            .collect();
        for path in ready {
            if let Some((_, entry)) = self.publications.remove(&path) {
                self.commit(c, &path, entry);
            }
        }
        let expired: Vec<_> = self
            .awaiting
            .iter()
            .filter(|(_, start)| start.elapsed() > Duration::from_secs(25))
            .map(|(p, _)| p.clone())
            .collect();
        for path in expired {
            self.fail(c, &path, "timeout");
        }
    }

    fn apply(&mut self, c: &Context, path: String, edit: Edit) {
        let file = c.root.join(&path);
        let mut overflow = false;
        if let Ok(mut buffers) = c.broker.overlays.lock() {
            buffers.remove(&file);
            if let Some(text) = edit.text {
                if buffers.values().map(String::len).sum::<usize>() + text.len() > MAX_BYTES {
                    overflow = true;
                } else {
                    buffers.insert(file.clone(), text);
                }
            }
        }
        self.versions.insert(path.clone(), edit.version);
        if edit.closed && !self.disk.contains_key(&path) {
            self.active.remove(&path);
            for client in c.clients() {
                let _ = client.close_document(&file);
            }
            self.invalidate(c, &path);
            if let Ok(mut b) = c.board.lock() {
                b.set(
                    &path,
                    json!({"path":path,"status":"deleted","fresh":true,"diagnostics":[]}),
                );
            }
            return;
        }
        if edit.closed {
            self.active.remove(&path);
            for client in c.clients() {
                let _ = client.close_document(&file);
            }
        } else {
            self.active.insert(path.clone());
        }
        self.invalidate(c, &path);
        if overflow {
            self.fail(c, &path, "truncated");
            return;
        }
        if edit.saved {
            self.saved.insert(path.clone());
        }
        if edit.saved
            || c.broker
                .overlays
                .lock()
                .is_ok_and(|o| o.contains_key(&file))
        {
            self.touched.insert(path.clone(), Instant::now());
        }
        self.priority.retain(|p| p != &path);
        self.priority.push_front(path);
    }

    fn check(&mut self, c: &Context, path: &str) -> Result<(), LspError> {
        let (_, file, _, lang) = resolve_query_target(&c.root, Path::new(path))?;
        let key = {
            let pool = c.broker.inner.lock().map_err(|_| LspError::LockPoisoned)?;
            let spec = pool.spec_for(lang);
            (
                crate::registry::detect_project_root(&c.root, &file, &spec.root_markers),
                lang.server_group(),
            )
        };
        if let Some(code) = self.blocked.get(&key).cloned() {
            self.fail(c, path, &code);
            return Ok(());
        }
        let (client, _, _) = match c.broker.acquire_client(&c.root, &file, lang) {
            Ok(result) => result,
            Err(e) => {
                if matches!(
                    e,
                    LspError::ServerNotFound { .. }
                        | LspError::InvalidInput(_)
                        | LspError::ServerUnhealthy { .. }
                ) {
                    self.blocked.insert(key, failure_code(&e).to_owned());
                }
                return Err(e);
            }
        };
        let client_id = Arc::as_ptr(&client) as usize;
        if client.workspace_pull && !self.active.contains(path) && self.pulled.insert(client_id) {
            if let Ok(result) = client.request(
                "workspace/diagnostic",
                json!({"previousResultIds":[]}),
                Duration::from_secs(12),
            ) {
                if let Some(reports) = result["items"].as_array() {
                    for report in reports {
                        let Some(abs) = report["uri"].as_str().and_then(file_uri_to_path) else {
                            continue;
                        };
                        let Ok(rel) = abs.strip_prefix(&c.root) else {
                            continue;
                        };
                        let rel = rel.to_string_lossy().replace('\\', "/");
                        if self.active.contains(&rel) {
                            continue;
                        }
                        if let Some(items) = report["items"].as_array() {
                            self.record(c, &rel, items, true, false);
                        }
                    }
                    if self.finished.contains(path) {
                        return Ok(());
                    }
                }
            }
        }
        let overlay = c
            .broker
            .overlays
            .lock()
            .map_err(|_| LspError::LockPoisoned)?
            .get(&file)
            .cloned();
        let (uri, changed) = client.ensure_document_synced_with_content(
            &file,
            lang.lsp_language_id(&file),
            overlay.as_deref(),
        )?;
        if self.saved.remove(path) && client.saves {
            client.notify("textDocument/didSave", json!({"textDocument":{"uri":uri}}))?;
        }
        if client.typescript_sync {
            let items = super::super::typescript::diagnostics(&client, &file)?;
            self.record(c, path, &items, true, false);
        } else if client.supports_pull_diagnostics() {
            let result = client.request(
                "textDocument/diagnostic",
                json!({"textDocument":{"uri":uri}}),
                Duration::from_secs(5),
            )?;
            let items = result["items"]
                .as_array()
                .ok_or_else(|| LspError::Protocol("invalid diagnostic report".into()))?;
            self.record(c, path, items, true, false);
        } else {
            self.awaiting.insert(path.to_owned(), Instant::now());
            if !changed && client.diagnostics_generation(&file) > 0 {
                self.record(c, path, &client.cached_diagnostics(&file), false, true);
            }
        }
        Ok(())
    }
}

pub(super) fn run(c: Context) {
    if let Ok(mut pool) = c.broker.inner.lock() {
        pool.config.max_servers = c.max_servers;
        pool.config.idle_ttl = if c.keep_alive {
            Duration::MAX
        } else {
            Duration::from_secs(c.ttl)
        };
    }
    let mut q = Queue::default();
    discover(&c, &mut q, true);
    let mut walk = Instant::now();
    let mut sent = Instant::now();
    let mut last = (0, 0, 0, 0, true);
    loop {
        let (edits, rescan) = {
            let Ok(mut inbox) = c.inbox.lock() else {
                break;
            };
            if inbox.stop {
                break;
            }
            (
                std::mem::take(&mut inbox.changed),
                std::mem::take(&mut inbox.rescan),
            )
        };
        if rescan || walk.elapsed() >= Duration::from_secs(4) {
            discover(&c, &mut q, false);
            walk = Instant::now();
        }
        q.drain(&c);
        for (path, edit) in edits {
            q.apply(&c, path, edit);
        }
        for _ in 0..8 {
            let Some(path) = q.priority.pop_front().or_else(|| q.normal.pop_front()) else {
                break;
            };
            if q.finished.contains(&path)
                || q.awaiting.contains_key(&path)
                || (!q.disk.contains_key(&path) && !q.active.contains(&path))
            {
                continue;
            }
            if let Err(e) = q.check(&c, &path) {
                if q.retry(&path, &e) {
                    break;
                }
                q.fail(&c, &path, failure_code(&e));
                if let Ok(mut b) = c.board.lock() {
                    let lang = LspLanguage::from_path(Path::new(&path))
                        .map(|l| format!("{:?}", l.server_group()))
                        .unwrap_or_default();
                    b.reasons.insert(lang, failure_code(&e).into());
                }
            }
            if sent.elapsed() >= Duration::from_millis(100)
                || c.inbox
                    .lock()
                    .is_ok_and(|i| i.stop || !i.changed.is_empty())
            {
                break;
            }
        }
        scan::affected(&c, &mut q);
        if sent.elapsed() >= Duration::from_millis(100) {
            let servers = c.clients().len();
            let busy = !q.priority.is_empty()
                || !q.normal.is_empty()
                || !q.awaiting.is_empty()
                || !q.publications.is_empty()
                || !q.touched.is_empty();
            let Ok(mut b) = c.board.lock() else {
                break;
            };
            b.scanning = busy;
            b.servers = servers;
            b.done = q.finished.len().saturating_sub(q.failed.len());
            b.skipped = q.failed.len();
            let state = (b.generation, b.done, b.skipped, servers, busy);
            let params = json!({"session":c.session,"generation":b.generation,"total":b.total,"checked":b.done,"skipped":b.skipped,"servers":servers,"scanning":busy});
            drop(b);
            if last.3 != servers {
                c.send(
                    if last.3 < servers {
                        "lsp/serverReady"
                    } else {
                        "lsp/serverStopped"
                    },
                    params.clone(),
                );
            }
            if last.0 != state.0 {
                c.send("lsp/diagnosticsChanged", params.clone());
            }
            if state != last {
                c.send(
                    if busy {
                        "lsp/indexingProgress"
                    } else {
                        "lsp/workspaceDiagnosticsComplete"
                    },
                    params,
                );
            }
            last = state;
            sent = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(if q.normal.is_empty() {
            45
        } else {
            20
        }));
    }
    if let Ok(mut docs) = c.broker.overlays.lock() {
        docs.clear();
    }
    c.broker.shutdown_all();
    c.send(
        "lsp/serverStopped",
        json!({"session":c.session,"servers":0}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_server_retries_once_and_yields_to_live_edits() {
        let mut q = Queue::default();
        let timeout = LspError::Timeout {
            method: "workspace/executeCommand".into(),
            timeout_ms: 12000,
        };
        q.normal.push_back("next.ts".into());
        assert!(q.retry("first.ts", &timeout));
        assert!(!q.retry("first.ts", &timeout));
        assert!(!q.retry("bad.ts", &LspError::InvalidPath("invalid".into())));
        assert_eq!(q.normal, ["next.ts", "first.ts"]);
        q.active.insert("live.ts".into());
        assert!(q.retry("live.ts", &timeout));
        assert_eq!(q.priority, ["live.ts"]);
    }
}
