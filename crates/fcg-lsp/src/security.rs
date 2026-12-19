use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::error::LspError;

/// Maximum byte length allowed for a workspace-relative path argument.
pub const MAX_PATH_LEN: usize = 4096;

/// Maximum document size (4 MiB) read or written by LSP operations.
pub const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;

/// Reads a UTF-8 file up to `max_bytes`, failing closed if the file exceeds the cap
/// or is not valid UTF-8.
pub fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Result<String, LspError> {
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(LspError::InvalidInput(format!(
            "file exceeds {max_bytes} byte limit: {}",
            path.display()
        )));
    }
    String::from_utf8(buf)
        .map_err(|_| LspError::InvalidInput(format!("file is not valid UTF-8: {}", path.display())))
}

/// Returns `true` if `rel_unix` points to a sensitive secret, key, or VCS metadata file
/// that automated edits/renames and LSP reads must never expose or modify.
pub fn is_sensitive_rel_path(rel_unix: &str) -> bool {
    let lower = rel_unix.to_ascii_lowercase();
    for seg in lower.split('/') {
        if matches!(seg, ".git" | ".jj" | ".ssh" | ".aws" | ".gnupg") {
            return true;
        }
    }
    let name = lower.rsplit('/').next().unwrap_or("");
    if (name == ".env" || name.starts_with(".env."))
        && !matches!(
            name,
            ".env.example" | ".env.sample" | ".env.template" | ".env.dist"
        )
    {
        return true;
    }
    if matches!(
        name,
        "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
            | ".npmrc"
            | ".pypirc"
            | ".netrc"
            | "vault.json"
    ) {
        return true;
    }
    matches!(
        Path::new(name).extension().and_then(|e| e.to_str()),
        Some("pem" | "key" | "p8" | "p12" | "pfx" | "jwk" | "kdbx" | "jks" | "keystore")
    )
}

/// Canonicalizes a workspace root directory and verifies it exists and is a directory.
pub fn canonicalize_root(root: &Path) -> Result<PathBuf, LspError> {
    let raw = root.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(LspError::InvalidPath("workspace root is empty".into()));
    }
    let canonical = std::fs::canonicalize(root).map_err(|_| {
        LspError::InvalidPath(format!("workspace root does not exist: {}", root.display()))
    })?;
    if !canonical.is_dir() {
        return Err(LspError::InvalidPath(format!(
            "workspace root is not a directory: {}",
            canonical.display()
        )));
    }
    Ok(canonical)
}

/// Resolves a file path inside `canonical_root`, rejecting symlink escapes, NUL bytes,
/// oversized paths, and non-regular files.
///
/// Returns `(canonical_abs_path, workspace_relative_unix_path)`.
pub fn resolve_contained_file(
    canonical_root: &Path,
    file: &Path,
) -> Result<(PathBuf, String), LspError> {
    let raw = file.to_string_lossy();
    if raw.trim().is_empty() || raw.len() > MAX_PATH_LEN || raw.contains('\0') {
        return Err(LspError::InvalidPath("invalid file path".into()));
    }

    let candidate = if file.is_absolute() {
        file.to_path_buf()
    } else {
        for comp in file.components() {
            if matches!(comp, Component::Prefix(_) | Component::RootDir) {
                return Err(LspError::PathEscape(file.to_path_buf()));
            }
        }
        canonical_root.join(file)
    };

    let canonical = std::fs::canonicalize(&candidate).map_err(|_| {
        LspError::InvalidPath(format!(
            "file does not exist relative to `{}`: {}",
            canonical_root.display(),
            file.display()
        ))
    })?;

    if !canonical.starts_with(canonical_root) {
        return Err(LspError::PathEscape(file.to_path_buf()));
    }
    if !canonical.is_file() {
        return Err(LspError::InvalidPath(format!(
            "target is not a regular file: {}",
            file.display()
        )));
    }

    let rel = canonical
        .strip_prefix(canonical_root)
        .map_err(|_| LspError::PathEscape(file.to_path_buf()))?;
    let rel_unix = path_to_unix_string(rel);
    Ok((canonical, rel_unix))
}

/// Converts a relative path to forward-slash Unix representation.
pub fn path_to_unix_string(path: &Path) -> String {
    let mut parts = Vec::new();
    for comp in path.components() {
        if let Component::Normal(seg) = comp {
            parts.push(seg.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}

/// Converts a canonical absolute filesystem path into a RFC 8089 `file://` URI.
pub fn path_to_file_uri(path: &Path) -> Result<String, LspError> {
    if !path.is_absolute() {
        return Err(LspError::InvalidPath(format!(
            "cannot build file URI from relative path: {}",
            path.display()
        )));
    }
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 16);
    out.push_str("file://");
    #[cfg(windows)]
    {
        let normalized = raw.replace('\\', "/");
        if !normalized.starts_with('/') {
            out.push('/');
        }
        percent_encode_uri_path(&normalized, &mut out);
    }
    #[cfg(not(windows))]
    {
        percent_encode_uri_path(&raw, &mut out);
    }
    Ok(out)
}

fn percent_encode_uri_path(input: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in input.as_bytes() {
        let unreserved =
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~' | b':');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
}

/// Parses a local `file://` URI into a filesystem `PathBuf`.
/// Rejects non-`file` schemes and remote hosts (anything other than empty host or `localhost`).
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_part = if let Some(after_localhost) = rest.strip_prefix("localhost/") {
        format!("/{after_localhost}")
    } else if rest.starts_with('/') {
        rest.to_owned()
    } else {
        return None;
    };

    let decoded = percent_decode_utf8(&path_part)?;
    if decoded.contains('\0') {
        return None;
    }

    #[cfg(windows)]
    {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            return Some(PathBuf::from(&decoded[1..]));
        }
    }

    Some(PathBuf::from(decoded))
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strips hidden Unicode bidirectional overrides/isolates, zero-width formatting characters,
/// and non-whitespace ASCII control characters from LSP-returned strings.
///
/// Aligns with Runrail's `bufferHygiene` and `approval-text` security invariants.
pub fn sanitize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if is_hidden_or_unsafe_char(ch) {
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_hidden_or_unsafe_char(ch: char) -> bool {
    let code = ch as u32;
    if ch == '\n' || ch == '\t' {
        return false;
    }
    if code < 0x20 || code == 0x7F {
        return true;
    }
    matches!(
        code,
        0x061C          // Arabic Letter Mark
        | 0x200B..=0x200F // ZWSP, ZWNJ, ZWJ, LRM, RLM
        | 0x202A..=0x202E // Bidi embeddings & overrides (LRE, RLE, PDF, LRO, RLO)
        | 0x2066..=0x2069 // Bidi isolates (LRI, RLI, FSI, PDI)
        | 0xFEFF          // BOM / ZWNBSP
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_roundtrip_handles_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("my folder").join("test file.ts");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, "export const x = 1;\n").unwrap();
        let canonical = std::fs::canonicalize(&nested).unwrap();

        let uri = path_to_file_uri(&canonical).unwrap();
        assert!(uri.starts_with("file:///"));
        assert!(uri.contains("my%20folder/test%20file.ts"));
        let back = file_uri_to_path(&uri).unwrap();
        assert_eq!(std::fs::canonicalize(back).unwrap(), canonical);
    }

    #[test]
    fn file_uri_rejects_remote_hosts_and_non_file_schemes() {
        assert!(file_uri_to_path("https://example.com/a.ts").is_none());
        assert!(file_uri_to_path("file://evil.host/etc/passwd").is_none());
        assert!(file_uri_to_path("file:///tmp/a%00b.ts").is_none());
    }

    #[test]
    fn sanitize_text_strips_bidi_and_control_chars() {
        let raw = "fn foo()\n\t// safe\u{202E}evil\u{200B}\x07\x00";
        assert_eq!(sanitize_text(raw), "fn foo()\n\t// safeevil");
    }

    #[cfg(unix)]
    #[test]
    fn resolve_contained_file_rejects_symlink_escape() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("workspace");
        let secret = outer.path().join("secret.txt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&secret, "top-secret").unwrap();
        std::os::unix::fs::symlink(&secret, root.join("link.ts")).unwrap();

        let canonical_root = canonicalize_root(&root).unwrap();
        let err = resolve_contained_file(&canonical_root, Path::new("link.ts")).unwrap_err();
        assert_eq!(err.code(), "LSP_PATH_ESCAPE");
    }
}
