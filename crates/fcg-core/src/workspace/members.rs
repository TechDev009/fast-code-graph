//! Which directories a repository-supplied workspace file may name.

use std::path::{Path, PathBuf};

use crate::FcgError;

/// Set by the user, never by a repository, to index members elsewhere on disk.
const ALLOW_EXTERNAL_ENV: &str = "FCG_WORKSPACE_ALLOW_EXTERNAL";

/// The workspace file comes from a repository, so it may only name directories inside its own
/// folder, or sibling projects that are not hidden.
fn is_local_member(base: &Path, member: &Path) -> bool {
    if member.starts_with(base) {
        return true;
    }
    let Some(rel) = base.parent().and_then(|p| member.strip_prefix(p).ok()) else {
        return false;
    };
    !rel.as_os_str().is_empty()
        && !rel
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        && std::iter::once(&".git")
            .chain(crate::walker::PROJECT_MANIFESTS)
            .any(|marker| member.join(marker).exists())
}

pub(super) struct Boundary {
    base: PathBuf,
    allow_external: bool,
}

impl Boundary {
    pub(super) fn new(base_dir: &Path) -> Result<Self, FcgError> {
        let base = if base_dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            base_dir
        };
        Ok(Self {
            base: base.canonicalize()?,
            allow_external: std::env::var_os(ALLOW_EXTERNAL_ENV).is_some_and(|v| v == "1"),
        })
    }

    /// `member` is canonical; `declared` is how the workspace file spelled it.
    pub(super) fn check(&self, member: &Path, declared: &str) -> Result<(), FcgError> {
        if self.allow_external || is_local_member(&self.base, member) {
            return Ok(());
        }
        Err(FcgError::InvalidInput(format!(
            "workspace repo path '{declared}' is outside this workspace: members must be inside \
             it or be sibling projects. Set {ALLOW_EXTERNAL_ENV}=1 to allow it"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_inside_the_workspace_or_sibling_projects() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canon");
        for sub in ["ws/inner", "sibling/.git", "plain", ".hidden/.git"] {
            std::fs::create_dir_all(root.join(sub)).expect("mkdir");
        }
        let base = root.join("ws");
        assert!(is_local_member(&base, &base.join("inner")));
        assert!(is_local_member(&base, &root.join("sibling")));
        for outside in [root.clone(), root.join("plain"), root.join(".hidden")] {
            assert!(!is_local_member(&base, &outside), "{}", outside.display());
        }
    }
}
