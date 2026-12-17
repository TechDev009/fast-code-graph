use std::fs;
use std::path::{Component, Path, PathBuf};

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

/// Walks upward from `start` to find the repository root:
/// 1. If `start` is a file, starts from its parent directory.
/// 2. Stops at the nearest ancestor containing `.fcg.toml` (explicit project override)
///    or `.git` (standard repo or linked `git worktree`).
/// 3. Falls back to `start` itself for non-git directories.
pub fn detect_repo_root(start: &Path) -> Result<PathBuf, FcgError> {
    let canonical = fs::canonicalize(start)?;
    let search_dir = if canonical.is_file() {
        canonical.parent().unwrap_or(&canonical).to_path_buf()
    } else {
        canonical
    };

    for ancestor in search_dir.ancestors() {
        if ancestor.join(".fcg.toml").is_file() {
            return Ok(ancestor.to_path_buf());
        }
        let dot_git = ancestor.join(".git");
        if dot_git.is_dir() || dot_git.is_file() {
            return Ok(ancestor.to_path_buf());
        }
    }

    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .and_then(|p| fs::canonicalize(p).ok());
    validate_fallback_root(&search_dir, home.as_deref())?;

    Ok(search_dir)
}

fn validate_fallback_root(dir: &Path, home: Option<&Path>) -> Result<(), FcgError> {
    if dir.parent().is_none() {
        return Err(FcgError::InvalidInput(format!(
            "refusing to index filesystem root '{}'; run `fcg` inside a repository or project directory",
            dir.display()
        )));
    }
    if let Some(home_dir) = home {
        if dir == home_dir {
            return Err(FcgError::InvalidInput(format!(
                "refusing to index home directory '{}'; run `fcg` inside a repository or project directory (or add `.fcg.toml` to override)",
                dir.display()
            )));
        }
    }
    Ok(())
}

/// User-controlled way to place the index outside the repository.
pub const CAS_DIR_ENV: &str = "FCG_CAS_DIR";

/// `.fcg.toml` ships with the repository, so it may only name a directory inside it.
fn confined_override(
    raw: &str,
    root: &Path,
    git_common: Option<&Path>,
) -> Result<PathBuf, FcgError> {
    let dir = root.join(raw);
    let climbs = dir.components().any(|c| c == Component::ParentDir);
    // `cas/` is what gets written and cleaned, so resolve symlinks down to it.
    let existing = dir.join("cas");
    let resolved = existing.ancestors().find_map(|a| fs::canonicalize(a).ok());
    let inside = resolved.is_some_and(|real| {
        std::iter::once(root)
            .chain(git_common)
            .filter_map(|base| fs::canonicalize(base).ok())
            .any(|base| real.starts_with(base))
    });
    if climbs || !inside {
        return Err(FcgError::InvalidInput(format!(
            "cas_dir_override `{raw}` points outside the repository; set {CAS_DIR_ENV} instead"
        )));
    }
    Ok(dir)
}

/// Resolves the shared lock-free CAS directory (`<git-common-dir>/fcg/cas/`) and
/// per-worktree state directory (`<git-common-dir>/fcg/worktrees/<worktree-id>/`).
/// Supports standard git repos, linked `git worktree` checkouts, subdirectories, and non-git directories.
pub fn resolve_storage_paths(
    repo_root: &Path,
    cfg: &WorktreeConfig,
) -> Result<StoragePaths, FcgError> {
    let canonical_root = detect_repo_root(repo_root)?;
    let worktree_id = compute_worktree_id(&canonical_root);

    let (git_dir, git_common) = find_git_dirs(&canonical_root)?;
    let is_git_repo = git_common.is_some();

    let env_dir = std::env::var_os(CAS_DIR_ENV).filter(|v| !v.is_empty());
    let base_dir = if let Some(dir) = env_dir {
        canonical_root.join(dir)
    } else if !cfg.cas_dir_override.trim().is_empty() {
        confined_override(
            cfg.cas_dir_override.trim(),
            &canonical_root,
            git_common.as_deref(),
        )?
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
        if !is_safe_git_ref_path(ref_rel) {
            return Some(trimmed.to_owned());
        }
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

fn is_safe_git_ref_path(ref_rel: &str) -> bool {
    if !ref_rel.starts_with("refs/")
        || ref_rel.len() > 256
        || ref_rel.contains('\0')
        || ref_rel.contains('\\')
        || ref_rel.contains("..")
    {
        return false;
    }
    let p = Path::new(ref_rel);
    if p.is_absolute() {
        return false;
    }
    p.components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_enclosing_git_root_and_fcg_toml_override() {
        let base = std::env::temp_dir().join(format!(
            "fcg_root_detect_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let repo = base.join("mono");
        let pkg_a = repo.join("packages/a/src");
        let pkg_b = repo.join("packages/b/src");
        fs::create_dir_all(repo.join(".git")).expect("create .git");
        fs::create_dir_all(&pkg_a).expect("create pkg_a");
        fs::create_dir_all(&pkg_b).expect("create pkg_b");
        fs::write(repo.join("packages/b/.fcg.toml"), "[mcp]\n").expect("write .fcg.toml");

        let canon_repo = fs::canonicalize(&repo).expect("canon repo");
        let canon_pkg_b = fs::canonicalize(repo.join("packages/b")).expect("canon pkg_b");

        assert_eq!(detect_repo_root(&pkg_a).expect("detect pkg_a"), canon_repo);
        assert_eq!(detect_repo_root(&pkg_b).expect("detect pkg_b"), canon_pkg_b);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_home_and_filesystem_root_fallback() {
        let root = if cfg!(windows) {
            Path::new("C:\\")
        } else {
            Path::new("/")
        };
        assert!(validate_fallback_root(root, None).is_err());

        let fake_home = Path::new("/Users/example");
        assert!(validate_fallback_root(fake_home, Some(fake_home)).is_err());
        assert!(
            validate_fallback_root(Path::new("/Users/example/project"), Some(fake_home)).is_ok()
        );
    }

    #[test]
    fn rejects_unsafe_git_head_ref_paths() {
        assert!(is_safe_git_ref_path("refs/heads/main"));
        assert!(is_safe_git_ref_path("refs/heads/feat/security-pass"));
        assert!(!is_safe_git_ref_path("../../../../etc/passwd"));
        assert!(!is_safe_git_ref_path("refs/heads/../../etc/passwd"));
        assert!(!is_safe_git_ref_path("/etc/passwd"));
        assert!(!is_safe_git_ref_path("refs\\heads\\main"));
        assert!(!is_safe_git_ref_path("HEAD"));
    }
}
