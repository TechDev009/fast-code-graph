use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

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

pub(crate) fn run_git_bounded(repo_root: &Path, args: &[&str], max_bytes: u64) -> Option<Vec<u8>> {
    let mut child = Command::new("git")
        .current_dir(repo_root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let mut buf = Vec::new();
    let _ = stdout.by_ref().take(max_bytes + 1).read_to_end(&mut buf);
    let status = child.wait().ok()?;
    if !status.success() || buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_safe_git_ref_accepts_normal_refs_and_ranges() {
        assert!(is_safe_git_ref("HEAD"));
        assert!(is_safe_git_ref("main"));
        assert!(is_safe_git_ref("origin/main"));
        assert!(is_safe_git_ref("HEAD~3..HEAD"));
        assert!(is_safe_git_ref("v0.6.0...main"));
        assert!(is_safe_git_ref("feat/safe-batch_edits"));
    }

    #[test]
    fn is_safe_git_ref_blocks_flag_and_shell_injection() {
        assert!(!is_safe_git_ref(""));
        assert!(!is_safe_git_ref("--exec=whoami"));
        assert!(!is_safe_git_ref("-c"));
        assert!(!is_safe_git_ref("main..--output=/tmp/x"));
        assert!(!is_safe_git_ref("main;rm -rf /"));
        assert!(!is_safe_git_ref("main HEAD"));
        assert!(!is_safe_git_ref("HEAD@{0}"));
        assert!(!is_safe_git_ref("a/b/../c"));
    }
}
