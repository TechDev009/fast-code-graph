//! Keeps language servers from running code that ships with the workspace.
//!
//! Language servers assume a trusted project by default, so fcg restricts or refuses them unless
//! the user sets [`TRUST_ENV`]. Repository files can never set it.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::LspError;
use crate::registry::LspLanguage;

/// Set to `1` to let language servers execute the workspace's own tooling and build code.
pub const TRUST_ENV: &str = "FCG_LSP_TRUST_WORKSPACE";

/// Where typescript-language-server looks for a workspace TypeScript.
const WORKSPACE_TS_DIRS: &[&str] = &[
    "node_modules/typescript/lib",
    ".vscode/pnpify/typescript/lib",
    ".yarn/sdks/typescript/lib",
    ".pnpm/sdks/typescript/lib",
];

const RUSTC_OVERRIDES: &[&str] = &[
    "rustc",
    "rustc-wrapper",
    "rustc-workspace-wrapper",
    "rustdoc",
];

pub(crate) fn workspace_trusted() -> bool {
    std::env::var_os(TRUST_ENV).is_some_and(|v| v == "1")
}

/// Extra environment for a server in an untrusted workspace. Keeps `go list`, which gopls runs,
/// from invoking the C toolchain or downloading the toolchain `go.mod` asks for.
pub(crate) fn untrusted_env(language: LspLanguage) -> &'static [(&'static str, &'static str)] {
    match language {
        LspLanguage::Go => &[("CGO_ENABLED", "0"), ("GOTOOLCHAIN", "local")],
        _ => &[],
    }
}

/// `initializationOptions` for a server about to start in `project_root`. Errors when the server
/// cannot be started there without running workspace code. Call before spawning: rustup's proxy
/// honours `rust-toolchain.toml` as soon as it runs.
pub(crate) fn initialization_options(
    language: LspLanguage,
    server_bin: &Path,
    project_root: &Path,
    trusted: bool,
) -> Result<Option<Value>, LspError> {
    match language.server_group() {
        LspLanguage::TypeScript => typescript_options(server_bin, project_root, trusted),
        LspLanguage::Rust if !trusted => {
            for dir in workspace_dirs(project_root) {
                reject_rust_overrides(&dir)?;
            }
            Ok(Some(json!({
                "cargo": { "buildScripts": { "enable": false } },
                "procMacro": { "enable": false },
                "checkOnSave": false
            })))
        }
        // These only read source.
        LspLanguage::Cpp
        | LspLanguage::Python
        | LspLanguage::Go
        | LspLanguage::Php
        | LspLanguage::Html
        | LspLanguage::Css
        | LspLanguage::Bash => Ok(None),
        _ if trusted => Ok(None),
        // The rest evaluate build scripts, config files or the opened file itself.
        _ => Err(refusal(
            "this language server can run the project's own build or code",
        )),
    }
}

fn typescript_options(
    server_bin: &Path,
    project_root: &Path,
    trusted: bool,
) -> Result<Option<Value>, LspError> {
    let pinned = |lib: &Path| json!({ "tsserver": { "path": lib.to_string_lossy() } });
    if trusted {
        let local = project_root.join(WORKSPACE_TS_DIRS[0]);
        return Ok(local.join("tsserver.js").is_file().then(|| pinned(&local)));
    }
    let workspace = workspace_dirs(project_root)
        .pop()
        .unwrap_or_else(|| project_root.to_path_buf());
    let server = fs::canonicalize(server_bin)?;
    if server.starts_with(&workspace) {
        return Err(refusal("the language server itself lives in the workspace"));
    }
    if let Some(lib) = installed_typescript(&server, &workspace) {
        return Ok(Some(pinned(&lib)));
    }
    // With nothing to pin, the server would load whatever the workspace provides.
    if WORKSPACE_TS_DIRS
        .iter()
        .any(|dir| project_root.join(dir).exists())
    {
        return Err(refusal(
            "no TypeScript is installed next to typescript-language-server (`npm i -g typescript`)",
        ));
    }
    Ok(None)
}

/// The TypeScript installed alongside the server, outside the workspace.
fn installed_typescript(server: &Path, workspace: &Path) -> Option<PathBuf> {
    server.ancestors().skip(1).find_map(|dir| {
        let sibling = (dir.file_name()? == "node_modules").then(|| dir.join("typescript/lib"));
        sibling
            .into_iter()
            .chain([dir.join(WORKSPACE_TS_DIRS[0])])
            .filter_map(|lib| fs::canonicalize(lib).ok())
            .find(|lib| !lib.starts_with(workspace) && lib.join("tsserver.js").is_file())
    })
}

/// `project_root` and its ancestors up to the repository root. The home directory is the user's.
fn workspace_dirs(project_root: &Path) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dirs = Vec::new();
    for dir in project_root.ancestors() {
        if home.as_deref() == Some(dir) {
            break;
        }
        dirs.push(dir.to_path_buf());
        if dir.join(".git").exists() {
            return dirs;
        }
    }
    dirs.truncate(1);
    dirs
}

fn reject_rust_overrides(dir: &Path) -> Result<(), LspError> {
    for name in [
        "rust-project.json",
        "rust-analyzer.toml",
        ".rust-analyzer.toml",
    ] {
        if dir.join(name).exists() {
            return Err(refusal(&format!("`{name}` can name programs to run")));
        }
    }
    for name in [".cargo/config", ".cargo/config.toml"] {
        let Some(raw) = read_config(&dir.join(name))? else {
            continue;
        };
        let overrides = toml::from_str::<toml::Table>(&raw).map_or(true, |config| {
            let build = config.get("build").and_then(toml::Value::as_table);
            config.contains_key("include")
                || build.is_some_and(|b| RUSTC_OVERRIDES.iter().any(|k| b.contains_key(*k)))
        });
        if overrides {
            return Err(refusal(&format!("`{name}` can replace the Rust compiler")));
        }
    }
    for name in ["rust-toolchain", "rust-toolchain.toml"] {
        let Some(raw) = read_config(&dir.join(name))? else {
            continue;
        };
        let custom = match toml::from_str::<toml::Table>(&raw) {
            Ok(file) => file
                .get("toolchain")
                .and_then(toml::Value::as_table)
                .is_some_and(|t| t.contains_key("path")),
            // The legacy form is a bare channel name.
            Err(_) => raw.trim().contains(['/', '\\', '\n']),
        };
        if custom {
            return Err(refusal(&format!("`{name}` selects a toolchain by path")));
        }
    }
    Ok(())
}

fn read_config(path: &Path) -> Result<Option<String>, LspError> {
    if !path.exists() {
        return Ok(None);
    }
    crate::security::read_bounded_utf8(path, 64 * 1024).map(Some)
}

fn refusal(reason: &str) -> LspError {
    LspError::InvalidInput(format!(
        "not starting the language server in an untrusted workspace: {reason}. \
         Set {TRUST_ENV}=1 to trust it"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, body: &str) -> PathBuf {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, body).expect("write");
        path
    }

    fn tsserver_path(options: Option<Value>) -> Option<String> {
        options?["tsserver"]["path"].as_str().map(str::to_owned)
    }

    #[test]
    fn untrusted_typescript_is_pinned_outside_the_workspace() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonical");
        let repo = root.join("repo");
        write(&repo, ".git/HEAD", "ref: refs/heads/main");
        write(&repo, "node_modules/typescript/lib/tsserver.js", "");
        let server = write(
            &root,
            "global/node_modules/typescript-language-server/cli.mjs",
            "",
        );
        let ts = |trusted| {
            tsserver_path(
                initialization_options(LspLanguage::TypeScript, &server, &repo, trusted)
                    .expect("options"),
            )
        };

        // No TypeScript beside the server: the workspace copy must not be used by default.
        assert!(initialization_options(LspLanguage::TypeScript, &server, &repo, false).is_err());
        write(&root, "global/node_modules/typescript/lib/tsserver.js", "");
        assert!(ts(false).expect("pinned").contains("global"));
        assert!(ts(true).expect("local").contains("repo"));
    }

    #[test]
    fn servers_that_run_project_code_need_a_trusted_workspace() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let start = |language, trusted| {
            initialization_options(language, Path::new("server"), tmp.path(), trusted)
        };
        for language in [
            LspLanguage::Java,
            LspLanguage::Ruby,
            LspLanguage::Elixir,
            LspLanguage::Perl,
            LspLanguage::Vue,
        ] {
            assert!(start(language, false).is_err(), "{language:?}");
            assert!(start(language, true).is_ok(), "{language:?}");
        }
        for language in [LspLanguage::Python, LspLanguage::C, LspLanguage::Go] {
            assert!(start(language, false).is_ok(), "{language:?}");
        }
    }

    #[test]
    fn untrusted_rust_runs_no_build_code_and_rejects_compiler_overrides() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path();
        write(repo, ".git/HEAD", "ref: refs/heads/main");
        write(
            repo,
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"stable\"",
        );
        write(repo, ".cargo/config.toml", "[alias]\nx = \"check\"");
        let start =
            |trusted| initialization_options(LspLanguage::Rust, Path::new("ra"), repo, trusted);

        let options = start(false).expect("benign config").expect("options");
        assert_eq!(options["procMacro"]["enable"], false);
        assert_eq!(options["cargo"]["buildScripts"]["enable"], false);
        assert_eq!(options["checkOnSave"], false);

        for (rel, body) in [
            (".cargo/config.toml", "[build]\nrustc-wrapper = \"./x\""),
            (".cargo/config", "include = \"other.toml\""),
            ("rust-toolchain.toml", "[toolchain]\npath = \"./tc\""),
            ("rust-analyzer.toml", ""),
        ] {
            let path = write(repo, rel, body);
            assert!(start(false).is_err(), "{rel} must be refused");
            assert!(start(true).expect("trusted").is_none());
            fs::remove_file(path).expect("remove");
        }
    }
}
