use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::registry::{builtin_spec, LspLanguage, ServerSpec};

/// Maximum size (64 KiB) accepted for the user-owned `~/.config/fcg/lsp.toml`.
pub const MAX_USER_LSP_CONFIG_BYTES: u64 = 64 * 1024;
const MAX_ARGS: usize = 32;
const MAX_ARG_LEN: usize = 256;
const MAX_ENV_KEYS: usize = 16;
const MAX_ROOT_MARKERS: usize = 32;

const FORBIDDEN_ENV_KEYS: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "NODE_OPTIONS",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "RUBYOPT",
    "PERL5OPT",
    "BASH_ENV",
    "ENV",
];

#[derive(Debug, Deserialize)]
struct UserLspConfig {
    #[serde(default)]
    servers: BTreeMap<String, UserServerEntry>,
}

#[derive(Debug, Deserialize)]
struct UserServerEntry {
    bin: String,
    #[serde(default)]
    server_name: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    env_allowlist: Option<Vec<String>>,
    #[serde(default)]
    root_markers: Option<Vec<String>>,
}

/// Returns the user-owned global LSP config path (`$XDG_CONFIG_HOME/fcg/lsp.toml` or
/// `~/.config/fcg/lsp.toml`). Never reads configuration from untrusted repository directories.
pub fn user_lsp_config_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let p = PathBuf::from(xdg);
        if p.is_absolute() {
            return Some(p.join("fcg").join("lsp.toml"));
        }
    }
    #[cfg(unix)]
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
    Some(home.join(".config").join("fcg").join("lsp.toml"))
}

/// Loads and validates custom [`ServerSpec`] overrides from the user-owned global config path.
/// Silently returns an empty list when the file does not exist; skips insecure or invalid configs.
pub fn load_user_specs() -> Vec<ServerSpec> {
    let Some(path) = user_lsp_config_path() else {
        return Vec::new();
    };
    match load_user_specs_from_path(&path) {
        Ok(specs) => specs,
        Err(err) => {
            eprintln!("fcg-lsp: ignoring user LSP config: {err}");
            Vec::new()
        }
    }
}

/// Loads and validates custom [`ServerSpec`] overrides from an explicit user-owned file path.
/// Enforces ownership, non-symlink, mode (`0o022 == 0`), size, and env-allowlist invariants.
pub fn load_user_specs_from_path(path: &Path) -> Result<Vec<ServerSpec>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("stat {}: {e}", path.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing symlink user LSP config: {}",
            path.display()
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "user LSP config is not a regular file: {}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` takes no pointers and cannot trigger UB.
        let euid = unsafe { libc::geteuid() };
        if let Some(parent) = path.parent() {
            let pmeta = fs::symlink_metadata(parent)
                .map_err(|e| format!("stat parent {}: {e}", parent.display()))?;
            let pmode = pmeta.mode();
            if pmeta.file_type().is_symlink() || !pmeta.is_dir() {
                return Err(format!(
                    "refusing user LSP config in symlink/non-directory parent: {}",
                    parent.display()
                ));
            }
            if pmode & 0o022 != 0 || pmeta.uid() != euid {
                return Err(format!(
                    "refusing user LSP config in insecure parent directory ({pmode:o}): {}",
                    parent.display()
                ));
            }
        }
        let mode = meta.mode();
        if mode & 0o022 != 0 {
            return Err(format!(
                "refusing group/world-writable user LSP config ({mode:o}): {}",
                path.display()
            ));
        }
        if meta.uid() != euid {
            return Err(format!(
                "refusing user LSP config not owned by current user: {}",
                path.display()
            ));
        }
    }

    let mut buf = Vec::new();
    fs::File::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?
        .take(MAX_USER_LSP_CONFIG_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if buf.len() as u64 > MAX_USER_LSP_CONFIG_BYTES {
        return Err(format!(
            "user LSP config exceeds {MAX_USER_LSP_CONFIG_BYTES} bytes"
        ));
    }
    let text = String::from_utf8(buf)
        .map_err(|_| format!("user LSP config is not valid UTF-8: {}", path.display()))?;
    let parsed: UserLspConfig =
        toml::from_str(&text).map_err(|e| format!("invalid TOML in {}: {e}", path.display()))?;

    let mut out = Vec::new();
    for (lang_key, entry) in parsed.servers {
        let Some(lang) = LspLanguage::from_name(&lang_key) else {
            return Err(format!("unknown LSP language `{lang_key}` in user config"));
        };
        let bin = entry.bin.trim();
        let bin_path = Path::new(bin);
        let is_bare_name = !bin.contains('/') && !bin.contains('\\');
        if bin.is_empty()
            || bin.chars().any(char::is_control)
            || (!bin_path.is_absolute() && !is_bare_name)
        {
            return Err(format!(
                "invalid `bin` for `{lang_key}` in user LSP config (must be absolute path or bare executable name)"
            ));
        }

        let mut spec = builtin_spec(lang);
        spec.candidates = vec![bin.to_owned()];
        if let Some(name) = entry.server_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !trimmed.chars().any(char::is_control) {
                spec.server_name = trimmed.to_owned();
            }
        }
        if let Some(args) = entry.args {
            if args.len() > MAX_ARGS {
                return Err(format!("too many args for `{lang_key}` (max {MAX_ARGS})"));
            }
            for a in &args {
                if a.len() > MAX_ARG_LEN || a.contains('\0') {
                    return Err(format!("invalid arg for `{lang_key}` in user LSP config"));
                }
            }
            spec.args = args;
        }
        if let Some(env_keys) = entry.env_allowlist {
            if env_keys.len() > MAX_ENV_KEYS {
                return Err(format!(
                    "too many env_allowlist entries for `{lang_key}` (max {MAX_ENV_KEYS})"
                ));
            }
            for k in &env_keys {
                let upper = k.to_ascii_uppercase();
                if k.is_empty()
                    || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    || FORBIDDEN_ENV_KEYS.contains(&upper.as_str())
                {
                    return Err(format!(
                        "forbidden or invalid env key `{k}` for `{lang_key}`"
                    ));
                }
            }
            spec.env_allowlist = env_keys;
        }
        if let Some(markers) = entry.root_markers {
            spec.root_markers = markers
                .into_iter()
                .take(MAX_ROOT_MARKERS)
                .map(|m| m.trim().to_owned())
                .filter(|m| !m.is_empty() && !m.contains('/') && !m.contains('\\') && m != "..")
                .collect();
        }
        out.push(spec);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_valid_user_lsp_config() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("lsp.toml");
        let bin = dir
            .path()
            .join("custom-rust-analyzer")
            .to_string_lossy()
            .into_owned();
        let bin_config = toml::Value::String(bin.clone()).to_string();
        fs::write(
            &cfg,
            format!(
                r#"
[servers.rust]
bin = {bin_config}
args = ["--log-file", "/tmp/ra.log"]
env_allowlist = ["RUSTUP_TOOLCHAIN"]
root_markers = ["Cargo.toml"]
"#,
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cfg, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let specs = load_user_specs_from_path(&cfg).expect("valid config");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].language, LspLanguage::Rust);
        assert_eq!(specs[0].candidates, vec![bin]);
        assert_eq!(specs[0].args, vec!["--log-file", "/tmp/ra.log"]);
        assert_eq!(specs[0].env_allowlist, vec!["RUSTUP_TOOLCHAIN"]);
    }

    #[test]
    fn rejects_forbidden_env_and_writable_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("lsp.toml");
        fs::write(
            &cfg,
            r#"
[servers.python]
bin = "basedpyright-langserver"
env_allowlist = ["LD_PRELOAD"]
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cfg, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(load_user_specs_from_path(&cfg).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let open = dir.path().join("open.toml");
            fs::write(&open, "[servers.rust]\nbin = \"rust-analyzer\"\n").unwrap();
            fs::set_permissions(&open, fs::Permissions::from_mode(0o666)).unwrap();
            assert!(load_user_specs_from_path(&open).is_err());
        }
    }
}
