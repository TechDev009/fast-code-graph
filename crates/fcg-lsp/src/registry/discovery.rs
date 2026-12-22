//! Finds a server's binary and project root, and builds the environment it starts with.

use super::ServerSpec;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;

/// Base non-secret environment variables forwarded to all LSP subprocesses.
#[cfg(unix)]
pub const BASE_SAFE_ENV: &[&str] = &["PATH", "HOME", "USER", "LANG", "LC_ALL", "TMPDIR"];

#[cfg(windows)]
pub const BASE_SAFE_ENV: &[&str] = &["PATH", "USERPROFILE", "SystemRoot", "TEMP", "TMP"];

/// Resolves an executable path for `spec` using trusted overrides, `PATH`, and standard
/// toolchain directories. Never executes paths read from untrusted repository files.
pub fn resolve_server_binary(spec: &ServerSpec) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(spec.language.env_override_key()) {
        let candidate = PathBuf::from(explicit.trim());
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    for name in &spec.candidates {
        let candidate_path = Path::new(name);
        if candidate_path.is_absolute() && is_executable_file(candidate_path) {
            return Some(candidate_path.to_path_buf());
        }
        if let Some(found) = find_in_search_paths(name) {
            return Some(found);
        }
    }

    None
}

fn find_in_search_paths(binary: &str) -> Option<PathBuf> {
    let bin_name = with_exe_suffix(binary);

    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let candidate = dir.join(&bin_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    for dir in standard_toolchain_dirs() {
        let candidate = dir.join(&bin_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    None
}

fn standard_toolchain_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(unix)]
    {
        dirs.push(PathBuf::from("/opt/homebrew/opt/rustup/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/opt/openjdk/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/opt/ruby/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            dirs.push(h.join(".cargo/bin"));
            dirs.push(h.join(".local/bin"));
            dirs.push(h.join("go/bin"));
            dirs.push(h.join(".bun/bin"));
            dirs.push(h.join(".dotnet/tools"));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let h = PathBuf::from(profile);
            dirs.push(h.join(".cargo").join("bin"));
            dirs.push(h.join("go").join("bin"));
        }
    }
    dirs
}

fn with_exe_suffix(name: &str) -> String {
    #[cfg(windows)]
    {
        if name.ends_with(".exe") {
            name.to_owned()
        } else {
            format!("{name}.exe")
        }
    }
    #[cfg(not(windows))]
    {
        name.to_owned()
    }
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Builds a scrubbed environment vector containing only `BASE_SAFE_ENV` plus `spec.env_allowlist`.
/// Augments `PATH` with standard toolchain directories when missing (important when spawned from
/// Runrail Desktop's scrubbed `FcgPool`).
pub fn build_safe_env(spec: &ServerSpec) -> Vec<(String, OsString)> {
    let mut envs: Vec<(String, OsString)> = Vec::new();

    for key in BASE_SAFE_ENV {
        if *key == "PATH" {
            continue;
        }
        if let Some(val) = std::env::var_os(key) {
            envs.push(((*key).to_owned(), val));
        }
    }

    for key in &spec.env_allowlist {
        if let Some(val) = std::env::var_os(key) {
            envs.push((key.clone(), val));
        }
    }

    // Build augmented PATH so language servers can locate `cargo`, `node`, `go`, etc.
    let mut path_entries: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for extra in standard_toolchain_dirs() {
        if extra.is_dir() && !path_entries.contains(&extra) {
            path_entries.push(extra);
        }
    }
    if let Ok(joined) = std::env::join_paths(&path_entries) {
        envs.push(("PATH".to_owned(), joined));
    }

    envs
}

fn dir_has_marker(dir: &Path, marker: &str) -> bool {
    if let Some(suffix) = marker.strip_prefix('*') {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        return entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(suffix))
        });
    }
    dir.join(marker).exists()
}

/// Walks upward from `file`'s parent to `canonical_root` (never above `canonical_root`)
/// to locate the project root matching `markers`, checking higher-priority markers across
/// the full ancestor chain before falling back to lower-priority markers (e.g. repo-root
/// `tsconfig.json` wins over a sub-package `package.json`). Supports leading `*` suffix
/// patterns such as `*.sln` and `*.csproj`.
pub fn detect_project_root(
    canonical_root: &Path,
    canonical_file: &Path,
    markers: &[String],
) -> PathBuf {
    for marker in markers {
        let mut cursor = canonical_file.parent();
        while let Some(dir) = cursor {
            if !dir.starts_with(canonical_root) {
                break;
            }
            if dir_has_marker(dir, marker) {
                return dir.to_path_buf();
            }
            if dir == canonical_root {
                break;
            }
            cursor = dir.parent();
        }
    }
    canonical_root.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::super::{builtin_spec, LspLanguage};
    use super::*;

    #[test]
    fn build_safe_env_strips_ambient_secrets() {
        std::env::set_var("FCG_LSP_TEST_SECRET_TOKEN", "sk-do-not-leak-12345");
        let spec = builtin_spec(LspLanguage::Rust);
        let envs = build_safe_env(&spec);
        std::env::remove_var("FCG_LSP_TEST_SECRET_TOKEN");

        assert!(!envs.iter().any(|(k, _)| k == "FCG_LSP_TEST_SECRET_TOKEN"));
        for (k, _) in &envs {
            let allowed =
                BASE_SAFE_ENV.contains(&k.as_str()) || spec.env_allowlist.iter().any(|a| a == k);
            assert!(allowed, "unexpected env key forwarded: {k}");
        }
    }

    #[test]
    fn detect_project_root_never_escapes_workspace() {
        let outer = tempfile::tempdir().unwrap();
        std::fs::write(outer.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let ws = outer.path().join("sub");
        let src = ws.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("lib.rs");
        std::fs::write(&file, "pub fn hi() {}\n").unwrap();

        let ws_canon = std::fs::canonicalize(&ws).unwrap();
        let file_canon = std::fs::canonicalize(&file).unwrap();
        let found = detect_project_root(&ws_canon, &file_canon, &["Cargo.toml".into()]);
        assert_eq!(found, ws_canon);
    }

    #[test]
    fn detect_project_root_prefers_higher_priority_root_marker_in_monorepo() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("tsconfig.json"), "{}").unwrap();
        let pkg = root.path().join("packages").join("pkg-a");
        let src = pkg.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(pkg.join("package.json"), "{}").unwrap();
        let file = src.join("index.ts");
        std::fs::write(&file, "export const ok = true;\n").unwrap();

        let root_canon = std::fs::canonicalize(root.path()).unwrap();
        let file_canon = std::fs::canonicalize(&file).unwrap();
        let found = detect_project_root(
            &root_canon,
            &file_canon,
            &[
                "tsconfig.json".into(),
                "jsconfig.json".into(),
                "package.json".into(),
            ],
        );
        assert_eq!(found, root_canon);
    }

    #[test]
    fn detect_project_root_matches_csharp_sln_over_nested_csproj() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("App.sln"), "").unwrap();
        let proj = root.path().join("src").join("Api");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("Api.csproj"), "<Project />").unwrap();
        let file = proj.join("Program.cs");
        std::fs::write(&file, "class Program {}\n").unwrap();

        let root_canon = std::fs::canonicalize(root.path()).unwrap();
        let file_canon = std::fs::canonicalize(&file).unwrap();
        let spec = builtin_spec(LspLanguage::CSharp);
        let found = detect_project_root(&root_canon, &file_canon, &spec.root_markers);
        assert_eq!(found, root_canon);
    }
}
