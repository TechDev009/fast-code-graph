use std::fs;
use std::path::{Path, PathBuf};

use crate::config::WorktreeConfig;
use crate::FcgError;

#[derive(Debug, Clone)]
pub struct StoragePaths {
    pub repo_root: PathBuf,
    pub common_dir: PathBuf,
    pub worktree_id: String,
    pub git_dir: Option<PathBuf>,
    pub cas_dir: PathBuf,
    pub worktree_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub graph_csr_path: PathBuf,
    pub trigram_idx_path: PathBuf,
    pub bm25_idx_path: PathBuf,
    pub is_git_repo: bool,
}

/// Resolves the shared lock-free CAS directory (`<git-common-dir>/fcg/cas/`) and
/// per-worktree state directory (`<git-common-dir>/fcg/worktrees/<worktree-id>/`).
/// Supports standard git repos, linked `git worktree` checkouts, and non-git directories.
pub fn resolve_storage_paths(
    repo_root: &Path,
    cfg: &WorktreeConfig,
) -> Result<StoragePaths, FcgError> {
    let canonical_root = fs::canonicalize(repo_root)?;
    let worktree_id = compute_worktree_id(&canonical_root);

    let (git_dir, git_common) = find_git_dirs(&canonical_root)?;
    let is_git_repo = git_common.is_some();

    let base_dir = if !cfg.cas_dir_override.trim().is_empty() {
        PathBuf::from(cfg.cas_dir_override.trim())
    } else if cfg.shared_cas {
        match git_common {
            Some(common) => common.join("fcg"),
            None => canonical_root.join(".fcg"),
        }
    } else {
        canonical_root.join(".fcg")
    };

    let cas_dir = base_dir.join("cas");
    let worktree_dir = base_dir.join("worktrees").join(&worktree_id);
    let manifest_path = worktree_dir.join("manifest.bin");
    let graph_csr_path = worktree_dir.join("graph.csr");
    let trigram_idx_path = worktree_dir.join("trigram.idx");
    let bm25_idx_path = worktree_dir.join("bm25.idx");

    Ok(StoragePaths {
        repo_root: canonical_root,
        common_dir: base_dir,
        worktree_id,
        git_dir,
        cas_dir,
        worktree_dir,
        manifest_path,
        graph_csr_path,
        trigram_idx_path,
        bm25_idx_path,
        is_git_repo,
    })
}

/// Reads the current worktree's `HEAD` pointer (and resolved ref hash if symbolic) so branch
/// switches or commits inside a worktree reliably trigger a fast CAS-backed refresh.
pub fn read_git_head(paths: &StoragePaths) -> Option<String> {
    let git_dir = paths.git_dir.as_ref()?;
    let head_raw = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let trimmed = head_raw.trim();
    if let Some(ref_path) = trimmed.strip_prefix("ref:") {
        let ref_rel = ref_path.trim();
        // Check loose ref in git_dir first, then common_dir/.. (the real `.git` dir).
        if let Ok(hash) = fs::read_to_string(git_dir.join(ref_rel)) {
            return Some(format!("{ref_rel}:{}", hash.trim()));
        }
        if let Some(real_git_common) = paths.common_dir.parent() {
            if let Ok(hash) = fs::read_to_string(real_git_common.join(ref_rel)) {
                return Some(format!("{ref_rel}:{}", hash.trim()));
            }
        }
        return Some(trimmed.to_owned());
    }
    Some(trimmed.to_owned())
}

fn compute_worktree_id(canonical_root: &Path) -> String {
    let hash = blake3::hash(canonical_root.to_string_lossy().as_bytes());
    let hex = hash.to_hex();
    hex[..16].to_owned()
}

fn find_git_dirs(start: &Path) -> Result<(Option<PathBuf>, Option<PathBuf>), FcgError> {
    for ancestor in start.ancestors() {
        let dot_git = ancestor.join(".git");
        if dot_git.is_dir() {
            let canon = fs::canonicalize(dot_git)?;
            return Ok((Some(canon.clone()), Some(canon)));
        }
        if dot_git.is_file() {
            let content = fs::read_to_string(&dot_git)?;
            if let Some(gitdir_raw) = parse_gitdir_line(&content) {
                let gitdir_path = if Path::new(gitdir_raw).is_absolute() {
                    PathBuf::from(gitdir_raw)
                } else {
                    ancestor.join(gitdir_raw)
                };
                let gitdir = fs::canonicalize(gitdir_path)?;
                let commondir_file = gitdir.join("commondir");
                if commondir_file.is_file() {
                    let rel_common = fs::read_to_string(&commondir_file)?;
                    let rel_common = rel_common.trim();
                    let common = if Path::new(rel_common).is_absolute() {
                        PathBuf::from(rel_common)
                    } else {
                        gitdir.join(rel_common)
                    };
                    return Ok((Some(gitdir), Some(fs::canonicalize(common)?)));
                }
                return Ok((Some(gitdir.clone()), Some(gitdir)));
            }
        }
    }
    Ok((None, None))
}

fn parse_gitdir_line(content: &str) -> Option<&str> {
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("gitdir:") {
            return Some(rest.trim());
        }
    }
    None
}
