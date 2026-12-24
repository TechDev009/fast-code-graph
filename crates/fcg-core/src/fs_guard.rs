use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use rayon::prelude::*;

use crate::{walker, FcgError};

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

/// Files that hold credentials or VCS internals. They are never indexed, read or edited,
/// whatever the repository's own config says.
pub(crate) fn is_sensitive_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    if lower
        .split(['/', '\\'])
        .any(|seg| matches!(seg, ".git" | ".jj" | ".ssh" | ".aws" | ".gnupg"))
    {
        return true;
    }
    let name = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if name == ".env" || name.starts_with(".env.") {
        return !matches!(
            name,
            ".env.example" | ".env.sample" | ".env.template" | ".env.dist"
        );
    }
    matches!(
        name,
        "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa" | ".npmrc" | ".pypirc" | ".netrc"
    ) || name == "vault.json"
        || matches!(
            Path::new(name).extension().and_then(|e| e.to_str()),
            Some("pem" | "key" | "p8" | "p12" | "pfx" | "jwk" | "kdbx" | "jks" | "keystore")
        )
}

const MAX_CONFIG_BYTES: u64 = 256 * 1024;

/// Reads a config file the repository controls. Symlinks are refused so a repository cannot
/// point fcg at another file and have it echoed or interpreted.
pub(crate) fn read_repo_config(path: &Path) -> Result<Option<String>, FcgError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let refuse = |why: &str| FcgError::InvalidInput(format!("{}: {why}", path.display()));
    if meta.file_type().is_symlink() {
        return Err(refuse("refusing a symlinked repository config"));
    }
    if !meta.is_file() {
        return Ok(None);
    }
    let bytes = read_bounded_bytes(path, MAX_CONFIG_BYTES)
        .ok_or_else(|| refuse("unreadable or larger than 256 KiB"))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| refuse("not valid UTF-8"))
}

/// Parses repository TOML, reporting the line but never quoting the file.
pub(crate) fn parse_repo_toml<T: serde::de::DeserializeOwned>(
    path: &Path,
    raw: &str,
) -> Result<T, FcgError> {
    toml::from_str(raw).map_err(|e: toml::de::Error| {
        let line = e.span().map_or(1, |span| {
            1 + raw.as_bytes()[..span.start.min(raw.len())]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
        });
        FcgError::InvalidInput(format!(
            "{}: invalid TOML at line {line}: {}",
            path.display(),
            e.message()
        ))
    })
}

const SCAN_BATCH: usize = 64;

/// Scans `items` in parallel but applies both caps in item order, so the same input always
/// yields the same hits. `scan` returns the bytes it read and what it found.
pub(crate) fn scan_in_order<I: Sync, T: Send>(
    items: &[I],
    max_bytes: usize,
    max_hits: usize,
    scan: impl Fn(&I) -> Option<(usize, Vec<T>)> + Sync,
) -> (Vec<T>, bool) {
    let mut hits = Vec::new();
    let mut bytes = 0usize;
    for batch in items.chunks(SCAN_BATCH) {
        if hits.len() >= max_hits || bytes >= max_bytes {
            return (hits, true);
        }
        let scanned: Vec<_> = batch.par_iter().map(&scan).collect();
        for (read, found) in scanned.into_iter().flatten() {
            if hits.len() >= max_hits || bytes >= max_bytes {
                return (hits, true);
            }
            bytes = bytes.saturating_add(read);
            let room = max_hits - hits.len();
            let overflow = found.len() > room;
            hits.extend(found.into_iter().take(room));
            if overflow {
                return (hits, true);
            }
        }
    }
    (hits, false)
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

/// Whether a `build/` folder is written by hand: it holds TypeScript, or the project's own
/// scripts run it and its ignore file, which would list compiled output, leaves it in.
pub(crate) fn holds_written_sources(dir: &Path) -> bool {
    holds_typescript_sources(dir) || dir.parent().is_some_and(scripts_run_build)
}

fn scripts_run_build(project: &Path) -> bool {
    let manifest = project.join("package.json");
    let small = fs::metadata(&manifest).is_ok_and(|m| m.is_file() && m.len() <= 1 << 20);
    if !small || !project.join(".gitignore").is_file() {
        return false;
    }
    let Some(json) = fs::read(manifest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return false;
    };
    let scripts = json.get("scripts").and_then(serde_json::Value::as_object);
    scripts.into_iter().flatten().any(|(_, script)| {
        script
            .as_str()
            .is_some_and(|run| run.contains("node ./build/") || run.contains("node build/"))
    })
}

/// Compiled output is `.js` and `.d.ts`; a `.ts` file that is neither was written by hand.
fn holds_typescript_sources(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            (name.ends_with(".ts") || name.ends_with(".tsx")) && !name.ends_with(".d.ts")
        })
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn force_include_cannot_expose_secrets() {
        let dir = tempdir().expect("tempdir");
        for name in [".env", "server.pem", ".env.example"] {
            fs::write(dir.path().join(name), "A=1").expect("write");
        }
        let config = parse_repo_toml(
            dir.path(),
            "[include]\nforce_include = [\".env\", \"server.pem\", \".env.example\"]\n",
        )
        .expect("config");
        let readable = walker::readable_paths_with_config(
            dir.path(),
            &config,
            [".env", "server.pem", ".env.example"].into_iter(),
        )
        .expect("walk");
        assert_eq!(readable.into_iter().collect::<Vec<_>>(), [".env.example"]);
    }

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
    fn scan_in_order_caps_by_item_order() {
        let items: Vec<usize> = (0..500).collect();
        let scan = |&i: &usize| Some((1, vec![i, i]));
        let (hits, capped) = scan_in_order(&items, usize::MAX, 5, scan);
        assert_eq!((hits, capped), (vec![0, 0, 1, 1, 2], true));
        let (hits, capped) = scan_in_order(&items, 2, usize::MAX, scan);
        assert_eq!((hits, capped), (vec![0, 0, 1, 1], true));
        assert!(!scan_in_order(&items, usize::MAX, 1_000, scan).1);
    }

    #[test]
    fn repo_config_is_not_followed_or_quoted() {
        let dir = tempdir().expect("tempdir");
        let secret = dir.path().join("secret");
        fs::write(&secret, "TOKEN-do-not-print = = 1").expect("write");
        let err = parse_repo_toml::<toml::Table>(&secret, "a = 1\nTOKEN-do-not-print = = 1")
            .expect_err("invalid");
        assert!(err.to_string().contains("line 2"));
        assert!(!err.to_string().contains("do-not-print"));
        #[cfg(unix)]
        {
            let link = dir.path().join(".fcg.toml");
            std::os::unix::fs::symlink(&secret, &link).expect("symlink");
            assert!(read_repo_config(&link).is_err());
        }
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
        fs::write(root.join("ok.rs"), "fn main() {}\n").expect("write");
        fs::write(root.join(".env"), "SECRET=1\n").expect("write");

        let mut readable = HashSet::new();
        readable.insert("ok.rs".to_string());

        assert_eq!(
            read_confined_text(&readable, &root, "ok.rs", 1024),
            Some("fn main() {}\n".to_string())
        );
        assert_eq!(read_confined_text(&readable, &root, ".env", 1024), None);
        assert_eq!(read_confined_text(&readable, &root, "../ok.rs", 1024), None);
    }
}
