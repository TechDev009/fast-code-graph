use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fcg_core::FcgError;

thread_local! {
    static CONFINE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Lifts the confinement when dropped.
pub(crate) struct Confinement;

impl Drop for Confinement {
    fn drop(&mut self) {
        CONFINE.with_borrow_mut(|root| *root = None);
    }
}

/// While the guard lives, writes must land inside `root`: a repository can ship symlinks under
/// the names a project install writes to.
pub(crate) fn confine_writes(root: Option<&Path>) -> Confinement {
    let root = root.map(|r| fs::canonicalize(r).unwrap_or_else(|_| r.to_path_buf()));
    CONFINE.with_borrow_mut(|slot| *slot = root);
    Confinement
}

/// Where writing `path` would really land, following symlinks even when they dangle.
pub(crate) fn resolve_write_target(path: &Path) -> Result<PathBuf, FcgError> {
    let refuse = |why: &str| FcgError::InvalidInput(format!("{}: {why}", path.display()));
    let mut current = std::path::absolute(path)?;
    let mut hops = 0;
    while let Ok(link) = fs::read_link(&current) {
        hops += 1;
        if hops > 32 {
            return Err(refuse("too many levels of symbolic links"));
        }
        current = current
            .parent()
            .map_or_else(|| link.clone(), |p| p.join(&link));
    }
    let (base, existing) = current
        .ancestors()
        .find_map(|a| fs::canonicalize(a).ok().map(|real| (real, a)))
        .ok_or_else(|| refuse("cannot resolve path"))?;
    let rest = current
        .strip_prefix(existing)
        .map_err(|_| refuse("cannot resolve path"))?;
    if !rest.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(refuse("cannot resolve path"));
    }
    let target = if rest.as_os_str().is_empty() {
        base
    } else {
        base.join(rest)
    };
    let escapes = CONFINE.with_borrow(|root| root.as_ref().is_some_and(|r| !target.starts_with(r)));
    if escapes {
        return Err(refuse(
            "resolves outside the project; refusing to write through a symlink",
        ));
    }
    Ok(target)
}

/// Replaces a config file without widening its mode or turning a symlink into a regular file.
/// Agent configs can hold tokens, so new files default to owner-only (`0o600`) on Unix.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FcgError> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let target = resolve_write_target(path)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp = target.with_file_name(format!(".{file_name}.fcg.tmp.{pid}.{nanos}.{seq}"));
    let existing = fs::metadata(&target).ok().map(|m| m.permissions());

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.flush()?;
        match existing {
            Some(permissions) => file.set_permissions(permissions),
            None => Ok(()),
        }
    });
    if let Err(err) = written.and_then(|()| fs::rename(&tmp, &target)) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}
