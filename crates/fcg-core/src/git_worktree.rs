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
    pub sem_cas_dir: PathBuf,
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
        if ancestor.join(".jj").is_dir() {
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

/// Maximum `packed-refs` file size read when resolving a packed git branch ref (4 MiB).
const MAX_PACKED_REFS_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum `.jj/repo` or `git_target` pointer file size read (4 KiB).
const MAX_JJ_POINTER_BYTES: u64 = 4 * 1024;
/// Maximum `meta.json` sidecar size read per worktree (16 KiB).
const MAX_WORKTREE_META_BYTES: u64 = 16 * 1024;

/// Lightweight per-worktree metadata persisted atomically as `worktrees/<id>/meta.json`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorktreeMeta {
    pub worktree_id: String,
    pub repo_root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_head: Option<String>,
    pub updated_at_ms: u64,
}

/// Validates that a worktree ID is strictly 16 lowercase hexadecimal characters.
pub fn is_valid_worktree_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Persists `worktrees/<id>/meta.json` atomically so sibling worktrees can discover each other
/// and stale/deleted worktrees can be pruned safely.
pub fn write_worktree_meta(paths: &StoragePaths, git_head: Option<String>) -> Result<(), FcgError> {
    let updated_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let meta = WorktreeMeta {
        worktree_id: paths.worktree_id.clone(),
        repo_root: paths.repo_root.to_string_lossy().into_owned(),
        git_head,
        updated_at_ms,
    };
    let encoded = serde_json::to_vec(&meta)
        .map_err(|e| FcgError::CorruptIndex(format!("worktree meta encode: {e}")))?;
    crate::cas::write_atomic_bytes(&paths.worktree_dir.join("meta.json"), &encoded)
}

/// Reads a sibling worktree's `meta.json` sidecar with a strict 16 KiB cap.
pub fn read_worktree_meta(worktree_dir: &Path) -> Option<WorktreeMeta> {
    let bytes =
        crate::read_bounded_bytes(&worktree_dir.join("meta.json"), MAX_WORKTREE_META_BYTES)?;
    serde_json::from_slice(&bytes).ok()
}

/// Lists all valid sibling worktree directories under `<common_dir>/worktrees/` (excluding `self_id`).
pub fn list_sibling_worktrees(
    common_dir: &Path,
    self_id: &str,
) -> Vec<(String, PathBuf, Option<WorktreeMeta>)> {
    let root = common_dir.join("worktrees");
    let Ok(rd) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == self_id || !is_valid_worktree_id(&name) {
            continue;
        }
        let dir = entry.path();
        let meta = read_worktree_meta(&dir);
        out.push((name, dir, meta));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Removes orphaned `worktrees/<id>/` index directories whose recorded `repo_root` no longer
/// exists on disk. Only deletes known `fcg` index artifacts so unrelated files are never touched.
pub fn prune_stale_worktrees(common_dir: &Path, current_id: &str) -> Result<usize, FcgError> {
    const KNOWN_FILES: &[&str] = &[
        "manifest.bin",
        "graph.csr",
        "trigram.idx",
        "bm25.idx",
        "meta.json",
        "sync.lock",
        "sync.pending",
        "watcher.lock",
        "watcher.pending",
        "graph.html",
    ];
    let mut pruned = 0usize;
    for (_id, dir, meta) in list_sibling_worktrees(common_dir, current_id) {
        let Some(meta) = meta else {
            continue;
        };
        let root_trimmed = meta.repo_root.trim();
        let root_path = Path::new(root_trimmed);
        if root_trimmed.is_empty() || !root_path.is_absolute() || root_path.exists() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for ent in entries.flatten() {
                if !ent.file_type().is_ok_and(|ft| ft.is_file()) {
                    continue;
                }
                let fname = ent.file_name();
                let Some(name) = fname.to_str() else {
                    continue;
                };
                if KNOWN_FILES.contains(&name) || name.contains(".tmp.") {
                    let _ = fs::remove_file(ent.path());
                }
            }
        }
        if fs::remove_dir(&dir).is_ok() {
            pruned += 1;
        }
    }
    Ok(pruned)
}

/// The index directory is chosen by the repository, so it must stay inside it.
fn confined_override(
    raw: &str,
    root: &Path,
    git_common: Option<&Path>,
) -> Result<PathBuf, FcgError> {
    let dir = root.join(raw);
    let climbs = dir.components().any(|c| c == Component::ParentDir);
    // These are what get written and cleaned, so resolve symlinks down to each.
    let inside = ["cas", "cas-sem", "worktrees"].iter().all(|sub| {
        let existing = dir.join(sub);
        let resolved = existing.ancestors().find_map(|a| fs::canonicalize(a).ok());
        resolved.is_some_and(|real| {
            std::iter::once(root)
                .chain(git_common)
                .filter_map(|base| fs::canonicalize(base).ok())
                .any(|base| real.starts_with(base))
        })
    });
    if climbs || !inside {
        return Err(FcgError::InvalidInput(format!(
            "index directory `{raw}` points outside the repository; set {CAS_DIR_ENV} instead"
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
            None => confined_override(".fcg", &canonical_root, None)?,
        }
    } else {
        confined_override(".fcg", &canonical_root, git_common.as_deref())?
    };

    let cas_dir = base_dir.join("cas");
    let sem_cas_dir = base_dir.join("cas-sem");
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
        sem_cas_dir,
        worktree_dir,
        manifest_path,
        graph_csr_path,
        trigram_idx_path,
        bm25_idx_path,
        is_git_repo,
    })
}

/// Reads the current worktree's `HEAD` pointer (and resolved ref hash if symbolic, checking
/// both loose refs and `packed-refs`) so branch switches or commits reliably trigger a refresh.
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
            if let Some(hash) = lookup_packed_ref(&real_git_common.join("packed-refs"), ref_rel) {
                return Some(format!("{ref_rel}:{hash}"));
            }
        }
        if let Some(hash) = lookup_packed_ref(&git_dir.join("packed-refs"), ref_rel) {
            return Some(format!("{ref_rel}:{hash}"));
        }
        return Some(trimmed.to_owned());
    }
    Some(trimmed.to_owned())
}

fn lookup_packed_ref(packed_refs_path: &Path, ref_rel: &str) -> Option<String> {
    let bytes = crate::read_bounded_bytes(packed_refs_path, MAX_PACKED_REFS_BYTES)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('^') {
            continue;
        }
        if let Some((sha, name)) = trimmed.split_once(' ') {
            if name.trim() == ref_rel && !sha.is_empty() {
                return Some(sha.to_owned());
            }
        }
    }
    None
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
        let dot_jj = ancestor.join(".jj");
        if dot_jj.is_dir() {
            if let Some(common_git) = resolve_jj_git_store(&dot_jj) {
                return Ok((Some(common_git.clone()), Some(common_git)));
            }
        }
    }
    Ok((None, None))
}

/// Resolves the backing Git store for primary or secondary Jujutsu (`.jj`) workspaces so
/// multiple `jj` workspaces share a single lock-free `blake3` CAS.
fn resolve_jj_git_store(dot_jj: &Path) -> Option<PathBuf> {
    let repo_entry = dot_jj.join("repo");
    let jj_repo_dir = if repo_entry.is_dir() {
        fs::canonicalize(&repo_entry).ok()?
    } else if repo_entry.is_file() {
        let bytes = crate::read_bounded_bytes(&repo_entry, MAX_JJ_POINTER_BYTES)?;
        let raw = std::str::from_utf8(&bytes).ok()?.trim();
        if raw.is_empty() || raw.contains('\0') {
            return None;
        }
        let target = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            dot_jj.join(raw)
        };
        let canon = fs::canonicalize(target).ok()?;
        if !canon.is_dir() {
            return None;
        }
        canon
    } else {
        return None;
    };

    let store_dir = jj_repo_dir.join("store");
    let git_target = store_dir.join("git_target");
    if git_target.is_file() {
        if let Some(bytes) = crate::read_bounded_bytes(&git_target, MAX_JJ_POINTER_BYTES) {
            if let Ok(raw) = std::str::from_utf8(&bytes) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() && !trimmed.contains('\0') {
                    let target = if Path::new(trimmed).is_absolute() {
                        PathBuf::from(trimmed)
                    } else {
                        store_dir.join(trimmed)
                    };
                    if let Ok(canon) = fs::canonicalize(target) {
                        if is_valid_git_store_dir(&canon) {
                            return Some(canon);
                        }
                    }
                }
            }
        }
    }

    let internal_git = store_dir.join("git");
    if let Ok(canon) = fs::canonicalize(internal_git) {
        if is_valid_git_store_dir(&canon) {
            return Some(canon);
        }
    }
    None
}

/// Verifies a `.jj` git store target looks like a real Git directory before writing `fcg/` into it.
fn is_valid_git_store_dir(dir: &Path) -> bool {
    dir.is_dir()
        && dir.join("objects").is_dir()
        && (dir.join("HEAD").is_file() || dir.join("refs").is_dir())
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

    #[cfg(unix)]
    #[test]
    fn a_symlinked_index_directory_cannot_lead_outside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (repo, outside) = (dir.path().join("repo"), dir.path().join("outside"));
        fs::create_dir_all(&repo).expect("mkdir");
        fs::create_dir_all(&outside).expect("mkdir");
        std::os::unix::fs::symlink(&outside, repo.join(".fcg")).expect("symlink");
        let err = resolve_storage_paths(&repo, &WorktreeConfig::default()).expect_err("refused");
        assert!(err.to_string().contains("outside the repository"), "{err}");
    }
}
