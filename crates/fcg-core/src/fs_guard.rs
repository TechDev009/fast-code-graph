use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use crate::walker;

pub(crate) fn file_stamp(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::metadata(path) else {
        return (0, 0);
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    (mtime, meta.len())
}

pub(crate) fn is_safe_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\0') {
        return false;
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return false;
    }
    for comp in p.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return false;
        }
    }
    true
}

pub(crate) fn open_regular_file(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Opening a FIFO can block before we can inspect the descriptor.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "expected regular file",
        ));
    }
    Ok(file)
}

/// Reads a regular file up to `max_bytes` so oversized files or FIFOs can never OOM or hang.
pub(crate) fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = open_regular_file(path).ok()?;
    let meta = file.metadata().ok()?;
    if meta.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

pub(crate) struct ScanBudget {
    bytes: AtomicUsize,
    hits: AtomicUsize,
    capped: AtomicBool,
    max_bytes: usize,
    max_hits: usize,
}

impl ScanBudget {
    pub(crate) fn new(max_bytes: usize, max_hits: usize, already_capped: bool) -> Self {
        Self {
            bytes: AtomicUsize::new(0),
            hits: AtomicUsize::new(0),
            capped: AtomicBool::new(already_capped),
            max_bytes,
            max_hits,
        }
    }

    pub(crate) fn exhausted(&self) -> bool {
        if self.bytes.load(Ordering::Relaxed) >= self.max_bytes
            || self.hits.load(Ordering::Relaxed) >= self.max_hits
        {
            self.capped.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub(crate) fn record_bytes(&self, n: usize) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
    }

    pub(crate) fn claim_hit(&self) -> bool {
        if self.hits.fetch_add(1, Ordering::Relaxed) >= self.max_hits {
            self.capped.store(true, Ordering::Relaxed);
            false
        } else {
            true
        }
    }

    pub(crate) fn was_capped(&self) -> bool {
        self.capped.load(Ordering::Relaxed)
    }
}

/// Reads a UTF-8 text file strictly confined inside `repo_root` with symlink-escape protection
/// and a hard byte cap (`max_bytes`) so oversized files or FIFOs can never OOM the server.
pub(crate) fn read_confined_text(
    readable: &HashSet<String>,
    repo_root: &Path,
    rel_path: &str,
    max_bytes: u64,
) -> Option<String> {
    if !is_safe_rel_path(rel_path) {
        return None;
    }
    let abs = repo_root.join(rel_path);
    let canon = fs::canonicalize(&abs).ok()?;
    let target = canon.strip_prefix(repo_root).ok()?;
    if canon != abs && !readable.contains(&walker::normalize_rel_path(target)) {
        return None;
    }
    String::from_utf8(read_bounded_bytes(&canon, max_bytes)?).ok()
}

pub(crate) fn contains_ascii_ignore_case(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    let first = needle_lower[0];
    let limit = haystack.len() - needle_lower.len();
    for i in 0..=limit {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
    }
    false
}
