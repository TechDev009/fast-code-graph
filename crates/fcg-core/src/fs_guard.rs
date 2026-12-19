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
    if !readable.contains(&walker::normalize_rel_path(target)) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn is_safe_rel_path_blocks_traversal_and_abs_paths() {
        assert!(is_safe_rel_path("src/lib.rs"));
        assert!(is_safe_rel_path("a/b/c.ts"));
        assert!(!is_safe_rel_path(""));
        assert!(!is_safe_rel_path("/etc/passwd"));
        assert!(!is_safe_rel_path("../secret.env"));
        assert!(!is_safe_rel_path("src/../../etc/passwd"));
        assert!(!is_safe_rel_path("src/foo\0bar.rs"));
    }

    #[test]
    fn scan_budget_enforces_byte_and_hit_caps() {
        let budget = ScanBudget::new(100, 2, false);
        assert!(!budget.exhausted());
        assert!(!budget.was_capped());
        assert!(budget.claim_hit());
        assert!(budget.claim_hit());
        assert!(!budget.claim_hit());
        assert!(budget.was_capped());

        let byte_budget = ScanBudget::new(10, 5, false);
        byte_budget.record_bytes(12);
        assert!(byte_budget.exhausted());
        assert!(byte_budget.was_capped());
    }

    #[test]
    fn read_bounded_bytes_enforces_cap_and_rejects_dirs() {
        let dir = tempdir().expect("tempdir");
        let file_path = dir.path().join("sample.txt");
        fs::write(&file_path, b"hello world").expect("write");

        assert_eq!(
            read_bounded_bytes(&file_path, 64),
            Some(b"hello world".to_vec())
        );
        assert_eq!(read_bounded_bytes(&file_path, 5), None);
        assert_eq!(read_bounded_bytes(dir.path(), 64), None);
    }

    #[test]
    fn contains_ascii_ignore_case_matches_mixed_case() {
        assert!(contains_ascii_ignore_case(b"Hello World", b"world"));
        assert!(contains_ascii_ignore_case(b"FCG_ENGINE", b"fcg_engine"));
        assert!(!contains_ascii_ignore_case(b"short", b"longer_needle"));
        assert!(contains_ascii_ignore_case(b"abc", b""));
    }

    #[test]
    fn read_confined_text_rejects_unindexed_and_traversal() {
        let dir = tempdir().expect("tempdir");
        let root = fs::canonicalize(dir.path()).expect("canonicalize");
        fs::write(
            root.join("ok.rs"),
            "fn main() {}
",
        )
        .expect("write");
        fs::write(
            root.join(".env"),
            "SECRET=1
",
        )
        .expect("write");

        let mut readable = HashSet::new();
        readable.insert("ok.rs".to_string());

        assert_eq!(
            read_confined_text(&readable, &root, "ok.rs", 1024),
            Some(
                "fn main() {}
"
                .to_string()
            )
        );
        assert_eq!(read_confined_text(&readable, &root, ".env", 1024), None);
        assert_eq!(read_confined_text(&readable, &root, "../ok.rs", 1024), None);
    }
}
