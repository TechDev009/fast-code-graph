use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::FcgError;

pub(crate) fn is_sensitive_edit_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    for seg in lower.split(['/', '\\']) {
        if matches!(seg, ".git" | ".jj" | ".ssh" | ".aws" | ".gnupg") {
            return true;
        }
    }
    let file_name = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if (file_name == ".env" || file_name.starts_with(".env."))
        && !matches!(
            file_name,
            ".env.example" | ".env.sample" | ".env.template" | ".env.dist"
        )
    {
        return true;
    }
    if matches!(
        file_name,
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
        Path::new(file_name).extension().and_then(|e| e.to_str()),
        Some("pem" | "key" | "p8" | "p12" | "pfx" | "jwk" | "kdbx" | "jks" | "keystore")
    )
}

pub(crate) fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), FcgError> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = target.with_file_name(format!(".{name}.fcg.edit.{pid}.{nanos}.{seq}"));
    let existing_perms = fs::metadata(target).ok().map(|m| m.permissions());

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let write_res = opts.open(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        if let Some(perms) = existing_perms {
            f.set_permissions(perms)?;
        }
        Ok(())
    });
    if let Err(err) = write_res.and_then(|()| fs::rename(&tmp, target)) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}
