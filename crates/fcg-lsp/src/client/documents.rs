//! Opening, updating and closing the documents a server has been told about.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{LspClient, OpenDocState, MAX_DOCUMENT_BYTES};
use crate::error::LspError;
use crate::security::path_to_file_uri;

impl LspClient {
    /// Ensures `canonical_path` is opened and up-to-date on the language server, preferring
    /// an optional in-memory `text_override` buffer (never written to disk) when provided.
    /// Returns `(uri, doc_changed)` where `doc_changed` is `true` if `didOpen`/`didChange` was sent.
    pub fn ensure_document_synced_with_content(
        &self,
        canonical_path: &Path,
        language_id: &str,
        text_override: Option<&str>,
    ) -> Result<(String, bool), LspError> {
        let _sync = self.sync_lock.lock().map_err(|_| LspError::LockPoisoned)?;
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

    pub(crate) fn take_publications(&self) -> Vec<(PathBuf, Option<i64>, Vec<Value>)> {
        self.diagnostics
            .0
            .lock()
            .map(|mut store| store.drain_changes())
            .unwrap_or_default()
    }

    pub(crate) fn document_version(&self, path: &Path) -> Option<i64> {
        self.open_docs
            .lock()
            .ok()?
            .get(path)
            .map(|doc| i64::from(doc.version))
    }

    pub(crate) fn close_document(&self, path: &Path) -> Result<(), LspError> {
        let _sync = self.sync_lock.lock().map_err(|_| LspError::LockPoisoned)?;
        if self
            .open_docs
            .lock()
            .map_err(|_| LspError::LockPoisoned)?
            .remove(path)
            .is_some()
        {
            self.notify(
                "textDocument/didClose",
                json!({"textDocument":{"uri":path_to_file_uri(path)?}}),
            )?;
        }
        self.diagnostics
            .0
            .lock()
            .map_err(|_| LspError::LockPoisoned)?
            .forget(path);
        Ok(())
    }
}
