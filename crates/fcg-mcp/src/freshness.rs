use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde::Serialize;

const MAX_BANNER_PENDING_FILES: usize = 8;
pub(crate) const MAX_TRACKED_PENDING_FILES: usize = 2_048;

#[derive(Debug, Default, Clone, Serialize)]
pub(crate) struct FreshnessSnapshot {
    pub(crate) state: &'static str,
    pub(crate) initial_indexing: bool,
    pub(crate) syncing: bool,
    pub(crate) pending_count: usize,
    pub(crate) pending_files: Vec<String>,
    pub(crate) generation: u64,
    last_sync_ms: Option<u64>,
    pub(crate) last_sync_error: Option<String>,
}

#[derive(Debug, Default)]
struct FreshnessInner {
    pub(crate) initial_indexing: bool,
    pub(crate) syncing: bool,
    pending_files: BTreeSet<String>,
    pending_overflow: usize,
    dirty_seq: u64,
    pub(crate) generation: u64,
    last_sync_ms: Option<u64>,
    pub(crate) last_sync_error: Option<String>,
    remote: RemotePending,
}

/// Pending-file state the watcher leader publishes for standby processes to display.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct RemotePending {
    pub(crate) syncing: bool,
    pub(crate) files: BTreeSet<String>,
    pub(crate) overflow: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FreshnessState {
    inner: Arc<Mutex<FreshnessInner>>,
}

impl FreshnessState {
    pub(crate) fn set_initial_indexing(&self, active: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.initial_indexing = active;
        }
    }

    pub(crate) fn record_pending(&self, rel_paths: &[String]) {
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
    pub(crate) fn mark_sync_started(&self) -> u64 {
        if let Ok(mut g) = self.inner.lock() {
            g.syncing = true;
            g.dirty_seq
        } else {
            0
        }
    }

    pub(crate) fn mark_sync_succeeded(&self, started_seq: u64, elapsed_ms: u64) {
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

    pub(crate) fn mark_sync_failed(&self, err: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.syncing = false;
            g.initial_indexing = false;
            g.last_sync_error = Some(err);
        }
    }

    pub(crate) fn publish_token(&self) -> Option<(u64, u64, bool, usize)> {
        let g = self.inner.lock().ok()?;
        Some((g.dirty_seq, g.generation, g.syncing, g.pending_files.len()))
    }

    pub(crate) fn export_pending(&self) -> RemotePending {
        let Ok(g) = self.inner.lock() else {
            return RemotePending::default();
        };
        RemotePending {
            syncing: g.syncing,
            files: g.pending_files.clone(),
            overflow: g.pending_overflow,
        }
    }

    pub(crate) fn set_remote(&self, remote: RemotePending) {
        if let Ok(mut g) = self.inner.lock() {
            g.remote = remote;
        }
    }

    pub(crate) fn snapshot(&self) -> FreshnessSnapshot {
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

    pub(crate) fn banner(&self) -> Option<String> {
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
