//! Git diff hunk extractor (`fcg diff` / `fcg_slice spans=["diff:<path>"]`).
//!
//! Extracts unified diff hunks (`@@ -old +new @@`) for explicit repo-relative paths
//! or all changed tracked files, annotates each hunk with its enclosing symbol from
//! the code graph, and enforces strict git-ref, path-confinement, and live-ignore
//! checks so agents never have to read whole files just to inspect recent changes.

use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::budget::BudgetedWriter;
use crate::{is_safe_git_ref, is_safe_rel_path, walker, Engine, FcgError};

/// Maximum number of changed files extracted in one invocation.
const MAX_DIFF_FILES: usize = 64;
/// Maximum number of hunks retained per file.
const MAX_HUNKS_PER_FILE: usize = 128;
/// Maximum lines retained per hunk body before truncating.
const MAX_HUNK_LINES: usize = 160;
/// Maximum raw `git diff` stdout bytes parsed (8 MiB).
const MAX_DIFF_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunk {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<String>,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDiffHunks {
    pub path: String,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunksReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    pub total_files: usize,
    pub total_hunks: usize,
    pub files: Vec<FileDiffHunks>,
}

/// Extract structured git diff hunks for optional `git_ref` (working tree vs `HEAD` when `None`)
/// and optional repo-relative `paths` (all changed files when empty).
pub fn extract_diff_hunks(
    engine: &Engine,
    git_ref: Option<&str>,
    paths: &[String],
    context_lines: u32,
) -> Result<DiffHunksReport, FcgError> {
    let ctx = context_lines.min(10);
    let clean_ref = match git_ref.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => {
            let stripped = r.strip_prefix("git:").unwrap_or(r);
            if !is_safe_git_ref(stripped) {
                return Err(FcgError::InvalidInput(format!(
                    "unsafe git ref for diff: {r}"
                )));
            }
            Some(stripped.to_owned())
        }
        None => None,
    };

    let clean_paths: Vec<String> = paths
        .iter()
        .map(|p| p.trim().trim_start_matches("./").to_owned())
        .filter(|p| !p.is_empty() && is_safe_rel_path(p))
        .take(MAX_DIFF_FILES)
        .collect();

    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(&engine.paths.repo_root)
        .args(["-c", "core.quotePath=false", "diff"])
        .arg(format!("-U{ctx}"))
        .arg("--no-color")
        .arg("--no-ext-diff");
    if let Some(ref r) = clean_ref {
        cmd.arg(r);
    }
    if !clean_paths.is_empty() {
        cmd.arg("--");
        for p in &clean_paths {
            cmd.arg(p);
        }
    }

    let output = cmd.output().map_err(FcgError::Io)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(FcgError::InvalidInput(format!(
            "git diff failed: {}",
            stderr.trim()
        )));
    }

    let raw = if output.stdout.len() > MAX_DIFF_BYTES {
        String::from_utf8_lossy(&output.stdout[..MAX_DIFF_BYTES])
    } else {
        String::from_utf8_lossy(&output.stdout)
    };

    let mut parsed_files = parse_unified_diff(&raw);
    if parsed_files.is_empty() {
        return Ok(DiffHunksReport {
            git_ref: clean_ref,
            total_files: 0,
            total_hunks: 0,
            files: Vec::new(),
        });
    }

    // Enforce live ignore rules so ignored files never leak through git diff output.
    let readable = walker::readable_paths_with_config(
        &engine.paths.repo_root,
        &engine.config,
        parsed_files.iter().map(|f| f.path.as_str()),
    )?;
    parsed_files.retain(|f| is_safe_rel_path(&f.path) && readable.contains(&f.path));

    let graph = engine.load_graph().ok();
    let mut total_hunks = 0usize;
    for file in &mut parsed_files {
        if let Some(ref g) = graph {
            if let Some(fid) = g.file_id_by_path(&file.path) {
                for hunk in &mut file.hunks {
                    let probe = hunk.new_start.max(1);
                    hunk.enclosing = crate::refs::find_enclosing_symbol(g, fid, probe);
                }
            }
        }
        total_hunks += file.hunks.len();
    }

    Ok(DiffHunksReport {
        git_ref: clean_ref,
        total_files: parsed_files.len(),
        total_hunks,
        files: parsed_files,
    })
}

fn diff_writer(label: &str, report: &DiffHunksReport, max_tokens: usize) -> BudgetedWriter {
    let ref_tag = report
        .git_ref
        .as_deref()
        .map(|r| format!(" ref={r}"))
        .unwrap_or_default();
    let header = format!(
        "# {label}{ref_tag} files={} hunks={}",
        report.total_files, report.total_hunks
    );
    BudgetedWriter::new(&header, max_tokens)
}

/// Format diff hunks compactly with a hard token budget.
pub fn format_diff_hunks(report: &DiffHunksReport, max_tokens: usize) -> String {
    let mut w = diff_writer("fcg_diff", report, max_tokens);
    if report.files.is_empty() {
        let _ = w.push_line("(no diff hunks)");
        return w.finish(None);
    }

    for file in &report.files {
        if !w.push_line(&format!("\n## {}", file.path)) {
            return w.finish(Some("narrow with explicit paths or higher --max-tokens"));
        }
        for hunk in &file.hunks {
            let sym_tag = hunk
                .enclosing
                .as_deref()
                .map(|s| format!(" [in {s}]"))
                .unwrap_or_default();
            let end_line = hunk
                .new_start
                .saturating_add(hunk.new_count.saturating_sub(1));
            let hdr = format!(
                "@@ {}:{}..{}{sym_tag} @@",
                file.path, hunk.new_start, end_line
            );
            if !w.push_line(&hdr) {
                return w.finish(Some("narrow with explicit paths or higher --max-tokens"));
            }
            for line in &hunk.lines {
                if !w.push_line(line) {
                    return w.finish(Some("narrow with explicit paths or higher --max-tokens"));
                }
            }
        }
    }
    w.finish(None)
}

/// Format a compact 1-line-per-symbol diff summary (`+added/-removed` counts without hunk bodies)
/// so agents can triage multi-file branches in a few hundred tokens before slicing specific symbols.
pub fn format_diff_summary(report: &DiffHunksReport, max_tokens: usize) -> String {
    let mut w = diff_writer("fcg_diff_summary", report, max_tokens);
    if report.files.is_empty() {
        let _ = w.push_line("(no diff hunks)");
        return w.finish(None);
    }

    for file in &report.files {
        let mut by_sym: Vec<(Option<&str>, usize, usize, u32, u32)> = Vec::new();
        for hunk in &file.hunks {
            let added = hunk
                .lines
                .iter()
                .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
                .count();
            let removed = hunk
                .lines
                .iter()
                .filter(|l| l.starts_with('-') && !l.starts_with("---"))
                .count();
            let end_line = hunk
                .new_start
                .saturating_add(hunk.new_count.saturating_sub(1))
                .max(hunk.new_start);
            let sym = hunk.enclosing.as_deref();
            if let Some(entry) = by_sym.iter_mut().find(|e| e.0 == sym) {
                entry.1 += added;
                entry.2 += removed;
                entry.3 = entry.3.min(hunk.new_start);
                entry.4 = entry.4.max(end_line);
            } else {
                by_sym.push((sym, added, removed, hunk.new_start, end_line));
            }
        }
        for (sym, added, removed, start, end) in by_sym {
            let line = match sym {
                Some(name) => format!(
                    "MOD {}#{} (L{}-L{}, +{}/-{})",
                    file.path, name, start, end, added, removed
                ),
                None => format!(
                    "MOD {}:{}..{} (+{}/-{})",
                    file.path, start, end, added, removed
                ),
            };
            if !w.push_line(&line) {
                return w.finish(Some("narrow with explicit paths or higher --max-tokens"));
            }
        }
    }
    w.finish(None)
}

/// Parse standard unified diff text into per-file hunks with bounded line counts.
pub fn parse_unified_diff(raw: &str) -> Vec<FileDiffHunks> {
    let mut files: Vec<FileDiffHunks> = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_hunks: Vec<DiffHunk> = Vec::new();
    let mut cur_hunk: Option<(DiffHunk, usize)> = None;

    let flush_hunk = |cur_hunk: &mut Option<(DiffHunk, usize)>, cur_hunks: &mut Vec<DiffHunk>| {
        if let Some((mut h, extra)) = cur_hunk.take() {
            if extra > 0 {
                h.lines.push(format!("... (+{extra} more diff lines)"));
            }
            if cur_hunks.len() < MAX_HUNKS_PER_FILE {
                cur_hunks.push(h);
            }
        }
    };

    let flush_file = |cur_path: &mut Option<String>,
                      cur_hunks: &mut Vec<DiffHunk>,
                      files: &mut Vec<FileDiffHunks>| {
        if let Some(path) = cur_path.take() {
            let hunks = std::mem::take(cur_hunks);
            if !hunks.is_empty() && files.len() < MAX_DIFF_FILES {
                files.push(FileDiffHunks { path, hunks });
            }
        }
    };

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_hunk(&mut cur_hunk, &mut cur_hunks);
            flush_file(&mut cur_path, &mut cur_hunks, &mut files);
            if files.len() >= MAX_DIFF_FILES {
                break;
            }
            // Extract `b/<path>` from `diff --git a/... b/...`.
            if let Some((_, b_part)) = rest.rsplit_once(" b/") {
                cur_path = Some(b_part.to_owned());
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("+++ b/") {
            cur_path = Some(path.to_owned());
            continue;
        }
        if line.starts_with("--- ") || line.starts_with("+++ ") {
            continue;
        }
        if line.starts_with("@@ ") {
            flush_hunk(&mut cur_hunk, &mut cur_hunks);
            if let Some((os, oc, ns, nc)) = parse_hunk_header(line) {
                cur_hunk = Some((
                    DiffHunk {
                        old_start: os,
                        old_count: oc,
                        new_start: ns,
                        new_count: nc,
                        enclosing: None,
                        lines: Vec::new(),
                    },
                    0,
                ));
            }
            continue;
        }
        if let Some((ref mut hunk, ref mut extra)) = cur_hunk {
            if line.starts_with('+')
                || line.starts_with('-')
                || line.starts_with(' ')
                || line.starts_with('\\')
            {
                if hunk.lines.len() < MAX_HUNK_LINES {
                    hunk.lines.push(line.to_owned());
                } else {
                    *extra += 1;
                }
            }
        }
    }

    flush_hunk(&mut cur_hunk, &mut cur_hunks);
    flush_file(&mut cur_path, &mut cur_hunks, &mut files);
    files
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let mut parts = ranges.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let (os, oc) = parse_range_pair(old_part)?;
    let (ns, nc) = parse_range_pair(new_part)?;
    Some((os, oc, ns, nc))
}

fn parse_range_pair(s: &str) -> Option<(u32, u32)> {
    match s.split_once(',') {
        Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
        None => Some((s.parse().ok()?, 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unified_diff_hunks() {
        let diff = "\
diff --git a/src/serve.ts b/src/serve.ts
index 111..222 100644
--- a/src/serve.ts
+++ b/src/serve.ts
@@ -10,3 +10,4 @@ export function start() {
 const a = 1;
-const port = 3000;
+const port = 8080;
+const tls = true;
 return port;
";
        let files = parse_unified_diff(diff);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/serve.ts");
        assert_eq!(files[0].hunks.len(), 1);
        let h = &files[0].hunks[0];
        assert_eq!(
            (h.old_start, h.old_count, h.new_start, h.new_count),
            (10, 3, 10, 4)
        );
        assert!(h.lines.iter().any(|l| l == "+const port = 8080;"));
    }
}
