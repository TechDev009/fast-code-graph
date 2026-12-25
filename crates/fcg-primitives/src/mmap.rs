//! Zero-copy read-only memory mapping with bounded fallback on non-Unix platforms.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use crate::fs::open_regular_file;

/// Safety cap (256 MiB) for immutable index files opened via `map_readonly` or `read_bounded`.
pub const MAX_INDEX_FILE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
pub enum IndexBacking {
    #[cfg(unix)]
    Mmap(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl std::ops::Deref for IndexBacking {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            #[cfg(unix)]
            Self::Mmap(m) => m,
            Self::Owned(v) => v,
        }
    }
}

fn open_checked_regular_file(path: &Path) -> io::Result<(File, u64)> {
    let file = open_regular_file(path)?;
    let len = file.metadata()?.len();
    if len > MAX_INDEX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("index file exceeds safety cap ({len} bytes)"),
        ));
    }
    Ok((file, len))
}

/// Maps an immutable, atomically swapped index file read-only on Unix, falling back to a
/// bounded heap read on non-Unix platforms (Windows) where renaming over open mappings can fail.
pub fn map_readonly(path: &Path) -> io::Result<IndexBacking> {
    let (file, len) = open_checked_regular_file(path)?;
    if len == 0 {
        return Ok(IndexBacking::Owned(Vec::new()));
    }
    #[cfg(unix)]
    {
        // SAFETY: Index files are written to a unique temp path and swapped into place via
        // atomic `fs::rename()`. Existing files are never mutated or truncated in place, so
        // concurrent readers holding an `Mmap` continue reading the unlinked inode safely.
        let mmap = unsafe { memmap2::MmapOptions::new().map(&file)? };
        Ok(IndexBacking::Mmap(mmap))
    }
    #[cfg(not(unix))]
    {
        drop(file);
        Ok(IndexBacking::Owned(read_bounded(path)?))
    }
}

/// Reads a regular file into memory, enforcing `MAX_INDEX_FILE_BYTES`.
pub fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let (file, len) = open_checked_regular_file(path)?;
    let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(MAX_INDEX_FILE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_INDEX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "index file exceeded safety cap while reading ({} bytes)",
                buf.len()
            ),
        ));
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn map_readonly_handles_empty_and_nonempty_files() {
        let dir = tempdir().expect("tempdir");
        let empty = dir.path().join("empty.bin");
        fs::write(&empty, b"").expect("write empty");
        assert_eq!(&*map_readonly(&empty).expect("map empty"), b"");

        let data = dir.path().join("data.bin");
        fs::write(&data, b"FCGSEG01hello").expect("write data");
        assert_eq!(&*map_readonly(&data).expect("map data"), b"FCGSEG01hello");
        assert_eq!(read_bounded(&data).expect("read bounded"), b"FCGSEG01hello");
    }
}
