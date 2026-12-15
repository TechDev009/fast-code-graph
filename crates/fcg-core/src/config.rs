use std::fs;
use std::path::Path;

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};

use crate::FcgError;

pub const CONFIG_FILE_NAME: &str = ".fcg.toml";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FcgConfig {
    pub index: IndexConfig,
    pub exclude: ExcludeConfig,
    pub include: IncludeConfig,
    pub worktree: WorktreeConfig,
    pub mcp: McpConfig,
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
                "**/node_modules/**".into(),
                "**/target/**".into(),
                "**/dist/**".into(),
                "**/build/**".into(),
                "**/.next/**".into(),
                "**/.turbo/**".into(),
                "**/.code-review-graph/**".into(),
                "**/.fcg/**".into(),
                "**/coverage/**".into(),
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
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path)?;
        let cfg: Self = toml::from_str(&raw)?;
        Ok(cfg)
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

fn build_globset(patterns: &[String]) -> Result<GlobSet, FcgError> {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        builder.add(Glob::new(pat)?);
    }
    Ok(builder.build()?)
}
