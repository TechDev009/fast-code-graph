use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{Engine, FcgError};

const STATS_FILE_NAME: &str = "stats.json";
const MAX_STATS_BYTES: u64 = 64 * 1024;
const MAX_OP_KEYS: usize = 32;

/// Per-operation local telemetry counters (never leaves the machine).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpStats {
    pub calls: u64,
    pub emitted_tokens: u64,
    pub baseline_tokens: u64,
}

/// Cumulative local token-savings telemetry for a single worktree cache directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageStats {
    pub total_calls: u64,
    pub emitted_tokens: u64,
    pub baseline_tokens: u64,
    pub per_op: BTreeMap<String, OpStats>,
}

impl UsageStats {
    /// Estimated tokens saved compared to reading touched full files (`saturating_sub`).
    pub fn saved_tokens(&self) -> u64 {
        self.baseline_tokens.saturating_sub(self.emitted_tokens)
    }

    /// Estimated percentage savings (`0.0..=100.0`), or `0.0` when baseline is zero.
    pub fn savings_pct(&self) -> f64 {
        if self.baseline_tokens == 0 {
            return 0.0;
        }
        (self.saved_tokens() as f64 / self.baseline_tokens as f64) * 100.0
    }
}

impl Engine {
    /// Records one local telemetry sample inside `<worktree_dir>/stats.json`.
    /// Best-effort: silently skips write errors so read-only queries never fail.
    pub fn record_stat(&self, op: &str, emitted_tokens: usize, baseline_tokens: usize) {
        let trimmed = op.trim();
        if trimmed.is_empty() || trimmed.len() > 32 {
            return;
        }
        let path = self.paths.worktree_dir.join(STATS_FILE_NAME);
        let Some(parent) = path.parent() else {
            return;
        };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        let lock_path = parent.join("stats.lock");
        let Ok(lock_file) = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
        else {
            return;
        };
        // Best-effort: skip recording if another process holds the stats lock.
        if lock_file.try_lock().is_err() {
            return;
        }
        let mut stats = load_stats_from(&path).unwrap_or_default();
        if !stats.per_op.contains_key(trimmed) && stats.per_op.len() >= MAX_OP_KEYS {
            return;
        }
        let emitted = emitted_tokens as u64;
        let baseline = baseline_tokens as u64;
        stats.total_calls = stats.total_calls.saturating_add(1);
        stats.emitted_tokens = stats.emitted_tokens.saturating_add(emitted);
        stats.baseline_tokens = stats.baseline_tokens.saturating_add(baseline);
        let entry = stats.per_op.entry(trimmed.to_owned()).or_default();
        entry.calls = entry.calls.saturating_add(1);
        entry.emitted_tokens = entry.emitted_tokens.saturating_add(emitted);
        entry.baseline_tokens = entry.baseline_tokens.saturating_add(baseline);
        let _ = save_stats_atomic(&path, &stats);
        // Closing is not enough: a child being spawned on another thread briefly shares the
        // descriptor, and with it the lock.
        let _ = lock_file.unlock();
    }

    /// Loads cumulative local token-savings telemetry for this worktree.
    pub fn read_stats(&self) -> Result<UsageStats, FcgError> {
        let path = self.paths.worktree_dir.join(STATS_FILE_NAME);
        load_stats_from(&path)
    }

    /// Resets (deletes) the local telemetry file for this worktree under `stats.lock`.
    pub fn reset_stats(&self) -> Result<(), FcgError> {
        let path = self.paths.worktree_dir.join(STATS_FILE_NAME);
        let lock_path = self.paths.worktree_dir.join("stats.lock");
        let lock = fs::create_dir_all(&self.paths.worktree_dir)
            .ok()
            .and_then(|()| {
                fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(&lock_path)
                    .ok()
                    .filter(|f| f.lock().is_ok())
            });
        let removed = match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        };
        if let Some(lock) = lock {
            let _ = lock.unlock();
        }
        removed
    }
}

/// Formats [`UsageStats`] as compact human-readable text.
pub fn format_usage_stats(stats: &UsageStats) -> String {
    if stats.total_calls == 0 {
        return "fcg stats: 0 recorded calls (run slice/outline/edit/find/impact/explore to populate)\n".to_owned();
    }
    let mut out = format!(
        "fcg stats: {} calls | emitted={} tok | baseline~={} tok | saved~={} tok ({:.1}%)\n",
        stats.total_calls,
        stats.emitted_tokens,
        stats.baseline_tokens,
        stats.saved_tokens(),
        stats.savings_pct()
    );
    for (op, s) in &stats.per_op {
        let saved = s.baseline_tokens.saturating_sub(s.emitted_tokens);
        let pct = if s.baseline_tokens > 0 {
            (saved as f64 / s.baseline_tokens as f64) * 100.0
        } else {
            0.0
        };
        out.push_str(&format!(
            "  {:<12} {:>4} call(s) | emitted={:<7} | baseline~={:<7} | saved~={:<7} ({:.1}%)\n",
            op, s.calls, s.emitted_tokens, s.baseline_tokens, saved, pct
        ));
    }
    out
}

fn load_stats_from(path: &Path) -> Result<UsageStats, FcgError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(UsageStats::default()),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_STATS_BYTES {
        return Ok(UsageStats::default());
    }
    let bytes = crate::read_bounded_bytes(path, MAX_STATS_BYTES).unwrap_or_default();
    if bytes.is_empty() {
        return Ok(UsageStats::default());
    }
    Ok(serde_json::from_slice(&bytes).unwrap_or_default())
}

fn save_stats_atomic(target: &Path, stats: &UsageStats) -> Result<(), FcgError> {
    let Some(parent) = target.parent() else {
        return Ok(());
    };
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec(stats)
        .map_err(|e| FcgError::InvalidInput(format!("serialize stats: {e}")))?;
    if bytes.len() as u64 > MAX_STATS_BYTES {
        return Ok(());
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = target.with_file_name(format!(".stats.tmp.{}.{nanos}.{seq}", std::process::id()));

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let res = opts.open(&tmp).and_then(|mut f| {
        f.write_all(&bytes)?;
        f.flush()
    });
    if let Err(err) = res.and_then(|()| fs::rename(&tmp, target)) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_reads_and_resets_worktree_stats() {
        let dir = tempfile::tempdir().expect("tempdir");
        let engine = Engine::open(dir.path()).expect("open");
        assert_eq!(engine.read_stats().expect("empty").total_calls, 0);

        engine.record_stat("slice", 120, 1200);
        engine.record_stat("edit", 80, 800);
        let st = engine.read_stats().expect("read");
        assert_eq!(st.total_calls, 2);
        assert_eq!(st.emitted_tokens, 200);
        assert_eq!(st.baseline_tokens, 2000);
        assert_eq!(st.saved_tokens(), 1800);
        assert!((st.savings_pct() - 90.0).abs() < 0.01);

        let text = format_usage_stats(&st);
        assert!(text.contains("saved~=1800 tok (90.0%)"));

        engine.reset_stats().expect("reset");
        assert_eq!(engine.read_stats().expect("after reset").total_calls, 0);
    }
}
