use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use fcg_core::{Engine, FcgError};
use notify::{EventKind, RecursiveMode, Watcher};

use crate::freshness::{FreshnessState, RemotePending, MAX_TRACKED_PENDING_FILES};

const WATCH_DEBOUNCE: Duration = Duration::from_millis(250);
const WATCHER_STANDBY_POLL: Duration = Duration::from_secs(1);
const WATCHER_PENDING_FILE: &str = "watcher.pending";
const MAX_PENDING_FILE_BYTES: u64 = 256 * 1024;

pub(crate) struct WatcherGuard {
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

pub(crate) fn try_acquire_watcher_lock(worktree_dir: &Path) -> Option<File> {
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
pub(crate) fn publish_pending(worktree_dir: &Path, pending: &RemotePending) {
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
pub(crate) fn poll_leader_pending(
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

pub(crate) fn start_background_watcher(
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

    let event_root = engine.paths().repo_root.clone();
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
