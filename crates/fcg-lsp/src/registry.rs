use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Supported languages for built-in LSP server discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LspLanguage {
    TypeScript,
    JavaScript,
    Rust,
    Python,
    Go,
    C,
    Cpp,
}

impl LspLanguage {
    /// All built-in languages supported by the registry.
    pub const ALL: &'static [Self] = &[
        Self::TypeScript,
        Self::JavaScript,
        Self::Rust,
        Self::Python,
        Self::Go,
        Self::C,
        Self::Cpp,
    ];

    /// Detects the LSP language from a file extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        match ext.to_ascii_lowercase().as_str() {
            "ts" | "tsx" | "mts" | "cts" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "c" | "h" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(Self::Cpp),
            _ => None,
        }
    }

    /// Parses a language name (e.g. from CLI or RPC arguments).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "ts" | "tsx" | "typescript" => Some(Self::TypeScript),
            "js" | "jsx" | "javascript" => Some(Self::JavaScript),
            "rs" | "rust" => Some(Self::Rust),
            "py" | "python" => Some(Self::Python),
            "go" | "golang" => Some(Self::Go),
            "c" => Some(Self::C),
            "cpp" | "c++" | "cxx" => Some(Self::Cpp),
            _ => None,
        }
    }

    /// Canonical short name for display and serialization.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
        }
    }

    /// LSP `TextDocumentItem.languageId` for a specific file path.
    pub fn lsp_language_id(self, path: &Path) -> &'static str {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match (self, ext.as_str()) {
            (Self::TypeScript, "tsx") => "typescriptreact",
            (Self::TypeScript, _) => "typescript",
            (Self::JavaScript, "jsx") => "javascriptreact",
            (Self::JavaScript, _) => "javascript",
            (Self::Rust, _) => "rust",
            (Self::Python, _) => "python",
            (Self::Go, _) => "go",
            (Self::C, _) => "c",
            (Self::Cpp, _) => "cpp",
        }
    }

    /// Server pool group key so TypeScript/JavaScript share `typescript-language-server`
    /// and C/C++ share `clangd`.
    pub fn server_group(self) -> Self {
        match self {
            Self::JavaScript => Self::TypeScript,
            Self::C => Self::Cpp,
            other => other,
        }
    }

    /// Trusted environment variable name to override the resolved server executable.
    pub fn env_override_key(self) -> &'static str {
        match self.server_group() {
            Self::TypeScript | Self::JavaScript => "FCG_LSP_TS_BIN",
            Self::Rust => "FCG_LSP_RUST_BIN",
            Self::Python => "FCG_LSP_PYTHON_BIN",
            Self::Go => "FCG_LSP_GO_BIN",
            Self::C | Self::Cpp => "FCG_LSP_CPP_BIN",
        }
    }
}

/// Static specification of a trusted language server binary.
#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub language: LspLanguage,
    pub server_name: String,
    pub candidates: Vec<String>,
    pub args: Vec<String>,
    pub env_allowlist: Vec<String>,
    pub root_markers: Vec<String>,
    pub install_hint: String,
}

/// Base non-secret environment variables forwarded to all LSP subprocesses.
#[cfg(unix)]
pub const BASE_SAFE_ENV: &[&str] = &["PATH", "HOME", "USER", "LANG", "LC_ALL", "TMPDIR"];

#[cfg(windows)]
pub const BASE_SAFE_ENV: &[&str] = &["PATH", "USERPROFILE", "SystemRoot", "TEMP", "TMP"];

/// Returns the built-in trusted server specification for a language.
pub fn builtin_spec(lang: LspLanguage) -> ServerSpec {
    match lang.server_group() {
        LspLanguage::TypeScript | LspLanguage::JavaScript => ServerSpec {
            language: LspLanguage::TypeScript,
            server_name: "typescript-language-server".into(),
            candidates: vec!["typescript-language-server".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into(), "BUN_INSTALL".into()],
            root_markers: vec![
                "tsconfig.json".into(),
                "jsconfig.json".into(),
                "package.json".into(),
            ],
            install_hint: "npm i -g typescript-language-server typescript".into(),
        },
        LspLanguage::Rust => ServerSpec {
            language: LspLanguage::Rust,
            server_name: "rust-analyzer".into(),
            candidates: vec!["rust-analyzer".into()],
            args: Vec::new(),
            env_allowlist: vec![
                "CARGO_HOME".into(),
                "RUSTUP_HOME".into(),
                "RUSTUP_TOOLCHAIN".into(),
                "CARGO_TARGET_DIR".into(),
            ],
            root_markers: vec!["Cargo.toml".into(), "rust-project.json".into()],
            install_hint: "rustup component add rust-analyzer".into(),
        },
        LspLanguage::Python => ServerSpec {
            language: LspLanguage::Python,
            server_name: "pyright-langserver".into(),
            candidates: vec![
                "basedpyright-langserver".into(),
                "pyright-langserver".into(),
                "pylsp".into(),
            ],
            args: vec!["--stdio".into()],
            env_allowlist: vec![
                "VIRTUAL_ENV".into(),
                "CONDA_PREFIX".into(),
                "PYTHONPATH".into(),
            ],
            root_markers: vec![
                "pyproject.toml".into(),
                "pyrightconfig.json".into(),
                "setup.py".into(),
            ],
            install_hint: "npm i -g pyright".into(),
        },
        LspLanguage::Go => ServerSpec {
            language: LspLanguage::Go,
            server_name: "gopls".into(),
            candidates: vec!["gopls".into()],
            args: vec!["serve".into()],
            env_allowlist: vec![
                "GOPATH".into(),
                "GOROOT".into(),
                "GOMODCACHE".into(),
                "GOCACHE".into(),
            ],
            root_markers: vec!["go.work".into(), "go.mod".into()],
            install_hint: "go install golang.org/x/tools/gopls@latest".into(),
        },
        LspLanguage::C | LspLanguage::Cpp => ServerSpec {
            language: LspLanguage::Cpp,
            server_name: "clangd".into(),
            candidates: vec!["clangd".into()],
            args: vec!["--background-index".into()],
            env_allowlist: Vec::new(),
            root_markers: vec!["compile_commands.json".into(), "CMakeLists.txt".into()],
            install_hint: "brew install llvm".into(),
        },
    }
}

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
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            dirs.push(h.join(".cargo/bin"));
            dirs.push(h.join(".local/bin"));
            dirs.push(h.join("go/bin"));
            dirs.push(h.join(".bun/bin"));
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

/// Walks upward from `file`'s parent to `canonical_root` (never above `canonical_root`)
/// to locate the nearest sub-project root matching `markers`.
pub fn detect_project_root(
    canonical_root: &Path,
    canonical_file: &Path,
    markers: &[String],
) -> PathBuf {
    let mut cursor = canonical_file.parent();
    while let Some(dir) = cursor {
        if !dir.starts_with(canonical_root) {
            break;
        }
        for marker in markers {
            if dir.join(marker).exists() {
                return dir.to_path_buf();
            }
        }
        if dir == canonical_root {
            break;
        }
        cursor = dir.parent();
    }
    canonical_root.to_path_buf()
}

#[cfg(test)]
mod tests {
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
}
