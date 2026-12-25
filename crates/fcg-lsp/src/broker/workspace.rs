use super::{resolve_query_target, LspBroker};
use crate::error::LspError;
use crate::framing::write_jsonl_frame;
use crate::security::{is_sensitive_rel_path, MAX_DOCUMENT_BYTES};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod worker;
pub type Dependents = fn(&Path, &str) -> Vec<String>;
const MAX_FILES: usize = 20_000;
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Board {
    files: HashMap<String, (u64, Value, usize)>,
    order: BTreeMap<u64, String>,
    bytes: usize,
    generation: u64,
    total: usize,
    done: usize,
    skipped: usize,
    servers: usize,
    scanning: bool,
    truncated: bool,
    reasons: BTreeMap<String, String>,
}

impl Board {
    fn set(&mut self, path: &str, mut entry: Value) {
        if self
            .files
            .get(path)
            .is_some_and(|(_, old, _)| *old == entry)
        {
            return;
        }
        if let Some((id, _, size)) = self.files.remove(path) {
            self.order.remove(&id);
            self.bytes -= size;
        }
        let mut size = entry.to_string().len();
        if self.bytes + size > MAX_BYTES || size > 1024 * 1024 || self.files.len() >= MAX_FILES * 2
        {
            self.truncated = true;
            entry = json!({"path":path,"status":"truncated","fresh":false,"diagnostics":[]});
            size = entry.to_string().len();
            if self.files.len() >= MAX_FILES * 2 {
                return;
            }
        }
        self.bytes += size;
        self.generation += 1;
        self.order.insert(self.generation, path.to_owned());
        self.files
            .insert(path.to_owned(), (self.generation, entry, size));
    }

    fn page(&self, session: &str, since: u64, limit: usize) -> Value {
        let mut files = Vec::new();
        let mut cursor = since;
        let mut bytes = 0;
        for (&generation, path) in self
            .order
            .range((std::ops::Bound::Excluded(since), std::ops::Bound::Unbounded))
        {
            let (_, row, len) = &self.files[path];
            if files.len() >= limit || bytes + len > 2 * 1024 * 1024 {
                break;
            }
            cursor = generation;
            bytes += len;
            let mut item = row.clone();
            item["generation"] = json!(generation);
            files.push(item);
        }
        json!({"session":session,"generation":cursor,"more":cursor<self.generation,
            "total":self.total,"checked":self.done,"skipped":self.skipped,"scanning":self.scanning,
            "truncated":self.truncated,"servers":self.servers,"reasons":self.reasons,"files":files})
    }
}

#[derive(Default)]
struct Inbox {
    changed: BTreeMap<String, Edit>,
    versions: HashMap<String, u64>,
    stop: bool,
    rescan: bool,
}
struct Edit {
    version: u64,
    text: Option<String>,
    saved: bool,
    closed: bool,
}

pub(crate) struct Workspace {
    session: String,
    board: Arc<Mutex<Board>>,
    inbox: Arc<Mutex<Inbox>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Workspace {
    pub(crate) fn start(
        root: &Path,
        broker: Arc<LspBroker>,
        params: &Value,
        dependents: Dependents,
    ) -> Result<Self, LspError> {
        let root = root.to_owned();
        let session = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mut ws = Self {
            session: session.clone(),
            board: Arc::new(Mutex::new(Board {
                scanning: true,
                ..Board::default()
            })),
            inbox: Arc::default(),
            join: None,
        };
        let inbox = ws.inbox.clone();
        let board = ws.board.clone();
        let notifications = params["notifications"] == true;
        let max_servers = params["maxServers"].as_u64().unwrap_or(4).clamp(1, 12) as usize;
        let keep_alive = params["keepAlive"] != false;
        let ttl = params["idleSeconds"]
            .as_u64()
            .unwrap_or(300)
            .clamp(30, 3600);
        let background = params["backgroundDiagnostics"] != false;
        ws.join = Some(
            std::thread::Builder::new()
                .name("fcg-workspace".into())
                .spawn(move || {
                    worker::run(worker::Context {
                        root,
                        broker,
                        session,
                        board,
                        inbox,
                        dependents,
                        notifications,
                        background,
                        max_servers,
                        keep_alive,
                        ttl,
                    });
                })?,
        );
        Ok(ws)
    }

    pub(crate) fn rpc(&self, root: &Path, method: &str, params: &Value) -> Result<Value, LspError> {
        if method != "lsp/workspaceOpen" && params["session"] != self.session {
            return Err(LspError::Protocol("workspace session expired".into()));
        }
        if matches!(method, "lsp/workspaceOpen" | "lsp/workspaceDiagnostics") {
            let since = params["since"].as_u64().unwrap_or(0);
            let limit = params["limit"].as_u64().unwrap_or(128).clamp(1, 500) as usize;
            return Ok(self.board.lock().map_err(|_| LspError::LockPoisoned)?.page(
                &self.session,
                since,
                limit,
            ));
        }
        let mut inbox = self.inbox.lock().map_err(|_| LspError::LockPoisoned)?;
        if method == "lsp/filesChanged" {
            inbox.rescan = true;
            return Ok(json!({"queued":true}));
        }
        let path = params["path"]
            .as_str()
            .ok_or_else(|| LspError::InvalidPath("missing path".into()))?;
        let closed = method == "lsp/didClose";
        if !closed || !inbox.versions.contains_key(path) {
            let (_, _, rel, _) = resolve_query_target(root, Path::new(path))?;
            if rel != path {
                return Err(LspError::InvalidPath(
                    "expected canonical relative path".into(),
                ));
            }
        }
        let version = params["documentVersion"]
            .as_u64()
            .ok_or_else(|| LspError::InvalidInput("missing documentVersion".into()))?;
        if inbox.versions.get(path).is_some_and(|v| *v >= version) {
            return Ok(json!({"queued":false}));
        }
        let saved = method == "lsp/didSave";
        let text = if saved || closed || params["fromDisk"] == true {
            None
        } else {
            let text = params["text"]
                .as_str()
                .ok_or_else(|| LspError::InvalidInput("missing text".into()))?;
            if text.len() > MAX_DOCUMENT_BYTES
                || inbox
                    .changed
                    .values()
                    .filter_map(|e| e.text.as_ref())
                    .map(String::len)
                    .sum::<usize>()
                    + text.len()
                    > MAX_BYTES
            {
                return Err(LspError::FrameTooLarge {
                    limit: MAX_DOCUMENT_BYTES,
                });
            }
            Some(text.to_owned())
        };
        if inbox.changed.len() >= 512
            || inbox.versions.len() >= MAX_FILES && !inbox.versions.contains_key(path)
        {
            return Err(LspError::InvalidInput("workspace edit limit".into()));
        }
        inbox.versions.insert(path.to_owned(), version);
        inbox.changed.insert(
            path.to_owned(),
            Edit {
                version,
                text,
                saved,
                closed,
            },
        );
        Ok(json!({"queued":true}))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Ok(mut inbox) = self.inbox.lock() {
            inbox.stop = true;
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn event(method: &str, params: Value) {
    let _ = write_jsonl_frame(
        &mut std::io::stdout().lock(),
        &json!({"jsonrpc":"2.0","method":method,"params":params}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_include_clears_and_each_files_latest_generation() {
        let mut board = Board::default();
        board.set("a.ts", json!({"path":"a.ts","diagnostics":[{"code":7005}]}));
        let first = board.page("session", 0, 1);
        assert_eq!(first["generation"], 1);
        board.set("b.ts", json!({"path":"b.ts","diagnostics":[]}));
        board.set("a.ts", json!({"path":"a.ts","diagnostics":[]}));
        let second = board.page("session", 1, 1);
        assert_eq!(second["more"], true);
        assert_eq!(second["files"][0]["path"], "b.ts");
        let last = board.page("session", 2, 1);
        assert_eq!(last["generation"], 3);
        assert_eq!(last["files"][0]["diagnostics"], json!([]));
        assert_eq!(last["more"], false);
    }

    #[test]
    fn edits_are_confined_versioned_and_coalesced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.ts"), "const good = 1").unwrap();
        let ws = Workspace {
            session: "test".into(),
            board: Arc::default(),
            inbox: Arc::default(),
            join: None,
        };
        let mut input = json!({"session":"test","path":"a.ts","documentVersion":2,"text":""});
        assert_eq!(
            ws.rpc(dir.path(), "lsp/didChange", &input).unwrap()["queued"],
            true
        );
        input["documentVersion"] = json!(1);
        input["text"] = json!("old");
        assert_eq!(
            ws.rpc(dir.path(), "lsp/didChange", &input).unwrap()["queued"],
            false
        );
        assert_eq!(
            ws.inbox.lock().unwrap().changed["a.ts"].text.as_deref(),
            Some("")
        );
        input["path"] = json!("../outside.ts");
        assert!(ws.rpc(dir.path(), "lsp/didChange", &input).is_err());
        input["session"] = json!("different");
        assert!(ws
            .rpc(dir.path(), "lsp/workspaceDiagnostics", &input)
            .is_err());
    }
}
