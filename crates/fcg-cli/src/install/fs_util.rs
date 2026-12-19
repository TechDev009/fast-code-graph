use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fcg_core::FcgError;

/// Replaces a config file without widening its mode or turning a symlink into a regular file.
/// Agent configs can hold tokens, so new files default to owner-only (`0o600`) on Unix.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FcgError> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let target = fs::canonicalize(path).unwrap_or_else(|_| match fs::read_link(path) {
        Ok(link) => path
            .parent()
            .map_or_else(|| link.clone(), |p| p.join(&link)),
        Err(_) => path.to_path_buf(),
    });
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
