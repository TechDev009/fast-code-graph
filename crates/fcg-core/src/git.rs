use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use crate::error::FcgError;

fn is_safe_git_ref_atom(atom: &str) -> bool {
    !atom.is_empty()
        && atom.len() <= 128
        && !atom.starts_with('-')
        && !atom.starts_with('.')
        && !atom.ends_with('.')
        && !atom.starts_with('/')
        && !atom.ends_with('/')
        && !atom.contains("..")
        && atom.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'~' | b'^' | b'@' | b'-')
        })
}

pub(crate) fn is_safe_git_ref(git_ref: &str) -> bool {
    if git_ref.is_empty()
        || git_ref.len() > 260
        || git_ref.starts_with('-')
        || git_ref.contains("....")
    {
        return false;
    }
    if let Some((left, right)) = git_ref.split_once("...") {
        return is_safe_git_ref_atom(left) && is_safe_git_ref_atom(right);
    }
    if let Some((left, right)) = git_ref.split_once("..") {
        return is_safe_git_ref_atom(left) && is_safe_git_ref_atom(right);
    }
    is_safe_git_ref_atom(git_ref)
}

pub(crate) fn git_changed_files(
    repo_root: &Path,
    git_ref: &str,
) -> Result<HashSet<String>, FcgError> {
    if !is_safe_git_ref(git_ref) {
        return Err(FcgError::InvalidInput(format!(
            "unsafe git ref rejected: {git_ref}"
        )));
    }
    let output = Command::new("git")
        .current_dir(repo_root)
        .args([
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--relative",
            git_ref,
            "--",
        ])
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(FcgError::InvalidInput(format!(
            "git diff failed for ref `{git_ref}`: {detail}"
        )));
    }
    let mut stdout = output.stdout;
    // A diff against the working tree never lists new files that are not staged yet.
    if !git_ref.contains("..") {
        let untracked = Command::new("git")
            .current_dir(repo_root)
            .args(["ls-files", "--others", "--exclude-standard", "-z"])
            .output()?;
        if untracked.status.success() {
            stdout.extend(untracked.stdout);
        }
    }
    Ok(stdout
        .split(|&b| b == 0)
        .filter(|raw| !raw.is_empty())
        .map(|raw| String::from_utf8_lossy(raw).replace('\\', "/"))
        .filter(|p| !p.is_empty())
        .collect())
}
