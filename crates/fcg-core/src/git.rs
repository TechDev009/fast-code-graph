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

/// `git` in `repo_root` with settings that would change output format, or let repository config
/// run a program, pinned off.
pub(crate) fn git_command(repo_root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_root).args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.quotePath=false",
        "-c",
        "diff.noprefix=false",
        "-c",
        "diff.mnemonicPrefix=false",
    ]);
    cmd
}

pub(crate) struct CappedOutput {
    pub(crate) stdout: Vec<u8>,
    pub(crate) truncated: bool,
    pub(crate) success: bool,
    pub(crate) stderr: String,
}

/// Runs `cmd` keeping at most `max_bytes` of stdout, so a huge diff is never buffered whole.
pub(crate) fn output_capped(mut cmd: Command, max_bytes: u64) -> std::io::Result<CappedOutput> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut buf = Vec::new();
    let mut errors = Vec::new();
    std::thread::scope(|scope| {
        // Both pipes are drained: a full stderr pipe would block git before it closes stdout.
        scope.spawn(|| {
            if let Some(mut pipe) = stderr {
                let _ = pipe.by_ref().take(64 * 1024).read_to_end(&mut errors);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
        });
        if let Some(mut pipe) = stdout {
            let _ = pipe.by_ref().take(max_bytes + 1).read_to_end(&mut buf);
            // Closing our end and killing on overflow: git would otherwise block on write.
            if buf.len() as u64 > max_bytes {
                let _ = child.kill();
            }
        }
    });
    let status = child.wait()?;
    let truncated = buf.len() as u64 > max_bytes;
    buf.truncate(usize::try_from(max_bytes).unwrap_or(usize::MAX));
    Ok(CappedOutput {
        stdout: buf,
        truncated,
        success: status.success(),
        stderr: String::from_utf8_lossy(&errors).trim().to_owned(),
    })
}

pub(crate) fn run_git_bounded(repo_root: &Path, args: &[&str], max_bytes: u64) -> Option<Vec<u8>> {
    let mut cmd = git_command(repo_root);
    cmd.args(args);
    let out = output_capped(cmd, max_bytes).ok()?;
    (out.success && !out.truncated).then_some(out.stdout)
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
    let output = git_command(repo_root)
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
        let untracked = git_command(repo_root)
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
    #[test]
    fn diff_prefixes_ignore_repository_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(dir.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()
                .expect("git");
            assert!(out.status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.path().join("m.py"), "1\n").expect("write");
        git(&["add", "m.py"]);
        git(&["commit", "-qm", "init"]);
        git(&["config", "diff.mnemonicPrefix", "true"]);
        git(&["config", "diff.noprefix", "true"]);
        std::fs::write(dir.path().join("m.py"), "2\n").expect("write");
        let out = super::git_command(dir.path())
            .arg("diff")
            .output()
            .expect("diff");
        assert!(String::from_utf8_lossy(&out.stdout).contains("diff --git a/m.py b/m.py"));
    }

    use super::*;

    #[test]
    fn run_git_bounded_returns_instead_of_hanging_on_oversized_output() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .current_dir(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .expect("git")
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        };
        git(&["init", "-q"]);
        std::fs::write(root.join("big.txt"), vec![b'a'; 3 * 1024 * 1024]).expect("write");
        git(&["add", "big.txt"]);
        git(&["commit", "-q", "-m", "x"]);

        let (tx, rx) = std::sync::mpsc::channel();
        let worker_root = root.clone();
        std::thread::spawn(move || {
            let small = run_git_bounded(&worker_root, &["show", "HEAD:big.txt"], 1024);
            let large = run_git_bounded(&worker_root, &["show", "HEAD:big.txt"], 8 * 1024 * 1024);
            let _ = tx.send((small, large.map(|b| b.len())));
        });
        let (small, large) = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("run_git_bounded hung on oversized output");
        assert!(small.is_none());
        assert_eq!(large, Some(3 * 1024 * 1024));
    }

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
