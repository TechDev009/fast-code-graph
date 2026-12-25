//! Atomic file-write, regular-file guard, and sharded-directory helpers.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Opens `path` only if it is a regular file, using `O_NONBLOCK` on Unix so a FIFO
/// cannot block before the descriptor is inspected.
pub fn open_regular_file(path: &Path) -> io::Result<File> {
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected regular file",
        ));
    }
    Ok(file)
}

/// Generates a process- and thread-unique temp path in the same directory for atomic `rename()`.
pub fn unique_tmp_path(target: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = target
        .file_name()
        .map_or_else(|| "fcg".to_owned(), |n| n.to_string_lossy().into_owned());
    target.with_file_name(format!(".{name}.tmp.{pid}.{seq}"))
}

/// Atomically writes `bytes` to `path` via a sibling temp file + `fs::rename()`.
pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = unique_tmp_path(path);
    {
        let file = File::create(&tmp_path)?;
        let mut w = BufWriter::new(file);
        w.write_all(bytes)?;
        w.flush()?;
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Returns `true` if `path` is a regular file starting with the 8-byte `magic` header.
pub fn has_magic(path: &Path, magic: &[u8; 8]) -> bool {
    let Ok(mut file) = open_regular_file(path) else {
        return false;
    };
    let mut header = [0u8; 8];
    file.read_exact(&mut header).is_ok() && &header == magic
}

/// Writes `magic || encoded` to a unique temp file and renames it into place. A losing racer is fine
/// because entries are content-addressed: the winner already stored identical bytes.
pub fn write_magic_blob(final_path: &Path, magic: &[u8; 8], encoded: &[u8]) -> io::Result<()> {
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = unique_tmp_path(final_path);
    {
        let file = File::create(&tmp_path)?;
        let mut w = BufWriter::new(file);
        w.write_all(magic)?;
        w.write_all(encoded)?;
        w.flush()?;
    }
    if let Err(err) = fs::rename(&tmp_path, final_path) {
        let _ = fs::remove_file(&tmp_path);
        if !final_path.is_file() {
            return Err(err);
        }
    }
    Ok(())
}

/// Deletes only `<2-hex-shard>/*<ext>` files under `root`, so a misplaced store cannot take other data.
pub fn purge_shards(root: &Path, ext: &str) -> io::Result<()> {
    for shard in fs::read_dir(root)?.flatten() {
        let name = shard.file_name();
        let is_shard = name
            .to_str()
            .is_some_and(|n| n.len() == 2 && n.bytes().all(|b| b.is_ascii_hexdigit()));
        if !is_shard || !shard.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for entry in fs::read_dir(shard.path())?.flatten() {
            if entry.file_name().to_str().is_some_and(|n| n.contains(ext)) {
                fs::remove_file(entry.path())?;
            }
        }
        let _ = fs::remove_dir(shard.path());
    }
    let _ = fs::remove_dir(root);
    Ok(())
}

/// Lowercase 64-character hex encoding for a 32-byte digest.
pub fn hex_encode(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn atomic_write_and_magic_roundtrip() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("nested/sample.bin");
        write_magic_blob(&path, b"TESTMAG1", b"payload").expect("write");
        assert!(has_magic(&path, b"TESTMAG1"));
        assert!(!has_magic(&path, b"OTHERMAG"));
        assert!(open_regular_file(dir.path()).is_err());
    }
}
