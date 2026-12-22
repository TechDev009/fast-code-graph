use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};

use crate::FcgError;

pub const CONFIG_FILE_NAME: &str = ".fcg.toml";
pub const WORKSPACE_FILE_NAME: &str = "fcg.workspace.toml";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FcgConfig {
    pub index: IndexConfig,
    pub exclude: ExcludeConfig,
    pub include: IncludeConfig,
    pub worktree: WorktreeConfig,
    pub mcp: McpConfig,
    pub search: SearchConfig,
    pub boundaries: Vec<BoundaryRule>,
    pub workspace: WorkspaceConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    /// Expand conceptual queries with built-in software-engineering synonyms.
    pub enable_synonyms: bool,
    /// Custom domain synonym groups: key -> list of related terms (matched bidirectionally).
    pub synonyms: HashMap<String, Vec<String>>,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            enable_synonyms: true,
            synonyms: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BoundaryRule {
    pub name: String,
    pub from: Vec<String>,
    pub deny: Vec<String>,
    pub allow: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub repos: Vec<WorkspaceRepoConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceRepoConfig {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceFile {
    pub repos: Vec<WorkspaceRepoConfig>,
}

impl WorkspaceFile {
    pub fn load(path: &Path) -> Result<(PathBuf, Self), FcgError> {
        let raw = crate::fs_guard::read_repo_config(path)?.ok_or_else(|| {
            FcgError::InvalidInput(format!("no workspace file at {}", path.display()))
        })?;
        let ws: Self = crate::fs_guard::parse_repo_toml(path, &raw)?;
        let base_dir = path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Ok((base_dir, ws))
    }

    /// Discovers `fcg.workspace.toml` (or `[workspace]` in `.fcg.toml`) starting at `start_dir`.
    pub fn discover(start_dir: &Path) -> Result<Option<(PathBuf, Self)>, FcgError> {
        let ws_path = start_dir.join(WORKSPACE_FILE_NAME);
        if fs::symlink_metadata(&ws_path).is_ok() {
            return Self::load(&ws_path).map(Some);
        }
        let cfg = FcgConfig::load(start_dir)?;
        if !cfg.workspace.repos.is_empty() {
            return Ok(Some((
                start_dir.to_path_buf(),
                Self {
                    repos: cfg.workspace.repos,
                },
            )));
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexConfig {
    pub max_file_size_bytes: u64,
    pub respect_gitignore: bool,
    pub skip_hidden: bool,
    pub follow_symlinks: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExcludeConfig {
    pub global_exclude: Vec<String>,
    pub ast_exclude: Vec<String>,
    /// Additional globs appended to `global_exclude` without replacing defaults.
    pub extra_global_exclude: Vec<String>,
    /// Additional globs appended to `ast_exclude` without replacing defaults.
    pub extra_ast_exclude: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IncludeConfig {
    pub force_include: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeConfig {
    pub shared_cas: bool,
    pub cas_dir_override: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    pub default_find_tokens: usize,
    pub default_outline_tokens: usize,
    pub default_impact_tokens: usize,
    pub default_slice_tokens: usize,
    pub default_explore_tokens: usize,
    pub include_tests_by_default: bool,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            max_file_size_bytes: 2 * 1024 * 1024,
            respect_gitignore: true,
            skip_hidden: true,
            follow_symlinks: false,
        }
    }
}

impl Default for ExcludeConfig {
    fn default() -> Self {
        Self {
            global_exclude: vec![
                "**/.git/**".into(),
                "**/.jj/**".into(),
                "**/node_modules/**".into(),
                "**/.next/**".into(),
                "**/.turbo/**".into(),
                "**/.code-review-graph/**".into(),
                "**/.fcg/**".into(),
                "**/*.min.js".into(),
                "**/*.min.css".into(),
                "**/*.map".into(),
            ],
            ast_exclude: vec![
                "**/bun.lock".into(),
                "**/package-lock.json".into(),
                "**/pnpm-lock.yaml".into(),
                "**/yarn.lock".into(),
                "**/Cargo.lock".into(),
                "**/test/fixtures/**".into(),
                "**/__snapshots__/**".into(),
            ],
            extra_global_exclude: Vec::new(),
            extra_ast_exclude: Vec::new(),
        }
    }
}

impl Default for IncludeConfig {
    fn default() -> Self {
        Self {
            force_include: vec![
                ".github/workflows/*.yml".into(),
                ".github/workflows/*.yaml".into(),
                ".github/actions/**/*.yml".into(),
                ".github/actions/**/*.yaml".into(),
                ".mcp.json".into(),
            ],
        }
    }
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            shared_cas: true,
            cas_dir_override: String::new(),
        }
    }
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            default_find_tokens: 600,
            default_outline_tokens: 800,
            default_impact_tokens: 1000,
            default_slice_tokens: 1200,
            default_explore_tokens: 3000,
            include_tests_by_default: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledRules {
    pub global_exclude: GlobSet,
    pub ast_exclude: GlobSet,
    pub force_include: GlobSet,
}

impl FcgConfig {
    pub fn load(repo_root: &Path) -> Result<Self, FcgError> {
        let path = repo_root.join(CONFIG_FILE_NAME);
        match crate::fs_guard::read_repo_config(&path)? {
            Some(raw) => crate::fs_guard::parse_repo_toml(&path, &raw),
            None => Ok(Self::default()),
        }
    }

    pub fn compile_rules(&self) -> Result<CompiledRules, FcgError> {
        let mut global = self.exclude.global_exclude.clone();
        global.extend(self.exclude.extra_global_exclude.iter().cloned());
        let mut ast = self.exclude.ast_exclude.clone();
        ast.extend(self.exclude.extra_ast_exclude.iter().cloned());
        Ok(CompiledRules {
            global_exclude: build_globset(&global)?,
            ast_exclude: build_globset(&ast)?,
            force_include: build_globset(&self.include.force_include)?,
        })
    }
}

pub(crate) fn build_globset(patterns: &[String]) -> Result<GlobSet, FcgError> {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        builder.add(Glob::new(pat)?);
    }
    Ok(builder.build()?)
}
