//! Merge conflict hunk extractor (`fcg conflicts` / `fcg_slice conflicts:<path>`).
//!
//! Scans specified repo-relative files—or auto-discovers unmerged files via
//! `git diff --name-only --diff-filter=U`—and returns compact, structured conflict
//! hunks with exact line spans, enclosing symbol, `ours`, optional `diff3` `base`,
//! and `theirs` sides so agents never have to read conflicted files line-by-line.

use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::budget::BudgetedWriter;
use crate::{read_confined_text, walker, Engine, FcgError};

/// Maximum number of conflicted files inspected in one invocation.
const MAX_CONFLICT_FILES: usize = 64;
/// Maximum number of conflict hunks parsed per file.
const MAX_CONFLICTS_PER_FILE: usize = 128;
/// Maximum lines retained per conflict side (`ours`, `base`, or `theirs`) before truncating.
const MAX_SIDE_LINES: usize = 120;
/// Maximum 1-hop non-test callers attached to each conflict hunk for contract context.
const MAX_HUNK_CALLERS: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictHunk {
    pub index: usize,
    pub line_start: u32,
    pub line_end: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callers: Vec<String>,
    pub ours_label: String,
    pub theirs_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_label: Option<String>,
    pub context_before: Vec<String>,
    pub ours: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<Vec<String>>,
    pub theirs: Vec<String>,
    pub context_after: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unterminated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileConflicts {
    pub path: String,
    pub total_hunks: usize,
    pub hunks: Vec<ConflictHunk>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictsReport {
    pub total_files: usize,
    pub total_hunks: usize,
    pub files: Vec<FileConflicts>,
}

/// Extract merge conflict hunks from explicit repo-relative paths, or from all
/// currently unmerged git paths when `paths` is empty.
pub fn find_conflicts(
    engine: &Engine,
    paths: &[String],
    context_lines: u32,
) -> Result<ConflictsReport, FcgError> {
    let ctx = context_lines.min(10) as usize;
    let target_paths: Vec<String> = if paths.is_empty() {
        discover_unmerged_files(&engine.paths.repo_root)?
    } else {
        paths
            .iter()
            .map(|p| p.trim().trim_start_matches("./").to_owned())
            .filter(|p| !p.is_empty())
            .take(MAX_CONFLICT_FILES)
            .collect()
    };

    if target_paths.is_empty() {
        return Ok(ConflictsReport {
            total_files: 0,
            total_hunks: 0,
            files: Vec::new(),
        });
    }

    let readable = walker::readable_paths_with_config(
        &engine.paths.repo_root,
        &engine.config,
        target_paths.iter().map(String::as_str),
    )?;
    // Best-effort graph load for enclosing symbol annotations (works even if repo isn't indexed yet).
    let graph = engine.load_graph().ok();

    let mut files_out = Vec::new();
    let mut total_hunks = 0usize;

    for rel_path in target_paths.into_iter().take(MAX_CONFLICT_FILES) {
        if !readable.contains(&rel_path) {
            continue;
        }
        let Some(content) = read_confined_text(
            &readable,
            &engine.paths.repo_root,
            &rel_path,
            engine.config.index.max_file_size_bytes,
        ) else {
            continue;
        };
        let mut hunks = parse_conflict_hunks(&content, ctx);
        if hunks.is_empty() {
            continue;
        }
        if let Some(ref g) = graph {
            if let Some(fid) = g.file_id_by_path(&rel_path) {
                for hunk in &mut hunks {
                    if let Some(sid) =
                        crate::refs::find_enclosing_symbol_id(g, fid, hunk.line_start)
                    {
                        if let Some(sym) = g.symbol(sid) {
                            hunk.enclosing = Some(sym.name.to_owned());
                        }
                        let (hits, _) =
                            g.impact(&[sid], crate::graph::ImpactDirection::Callers, 1, false);
                        hunk.callers = hits
                            .into_iter()
                            .take(MAX_HUNK_CALLERS)
                            .map(|h| {
                                format!(
                                    "{} ({}:{h_line})",
                                    h.symbol,
                                    h.file_path,
                                    h_line = h.line_start
                                )
                            })
                            .collect();
                    }
                }
            }
        }
        total_hunks += hunks.len();
        files_out.push(FileConflicts {
            path: rel_path,
            total_hunks: hunks.len(),
            hunks,
        });
    }

    Ok(ConflictsReport {
        total_files: files_out.len(),
        total_hunks,
        files: files_out,
    })
}

/// Format conflict hunks into a compact, token-budgeted report.
pub fn format_conflicts(report: &ConflictsReport, max_tokens: usize) -> String {
    let header = format!(
        "# fcg_conflicts files={} hunks={}",
        report.total_files, report.total_hunks
    );
    let mut w = BudgetedWriter::new(&header, max_tokens);
    if report.files.is_empty() {
        let _ = w.push_line("(no merge conflict markers found)");
        return w.finish(None);
    }

    for file in &report.files {
        for hunk in &file.hunks {
            let sym_tag = hunk
                .enclosing
                .as_deref()
                .map(|s| format!(" [in {s}]"))
                .unwrap_or_default();
            let title = format!(
                "\n## {}:{}..{} (conflict #{}/{}){sym_tag}",
                file.path, hunk.line_start, hunk.line_end, hunk.index, file.total_hunks
            );
            if !w.push_line(&title) {
                return w.finish(Some(
                    "narrow with explicit file paths or higher --max-tokens",
                ));
            }
            if !hunk.callers.is_empty() {
                let callers_line = format!("# callers: {}", hunk.callers.join(", "));
                if !w.push_line(&callers_line) {
                    return w.finish(Some(
                        "narrow with explicit file paths or higher --max-tokens",
                    ));
                }
            }
            for line in &hunk.context_before {
                if !w.push_line(&format!("  {line}")) {
                    return w.finish(Some(
                        "narrow with explicit file paths or higher --max-tokens",
                    ));
                }
            }
            let ours_hdr = if hunk.ours_label.is_empty() {
                "<<<<<<< OURS".to_owned()
            } else {
                format!("<<<<<<< OURS ({})", hunk.ours_label)
            };
            if !w.push_line(&ours_hdr) {
                return w.finish(Some(
                    "narrow with explicit file paths or higher --max-tokens",
                ));
            }
            for line in &hunk.ours {
                if !w.push_line(&format!("- {line}")) {
                    return w.finish(Some(
                        "narrow with explicit file paths or higher --max-tokens",
                    ));
                }
            }
            if let Some(base_lines) = &hunk.base {
                let base_hdr = match hunk.base_label.as_deref() {
                    Some(lbl) if !lbl.is_empty() => format!("||||||| BASE ({lbl})"),
                    _ => "||||||| BASE".to_owned(),
                };
                if !w.push_line(&base_hdr) {
                    return w.finish(Some(
                        "narrow with explicit file paths or higher --max-tokens",
                    ));
                }
                for line in base_lines {
                    if !w.push_line(&format!("| {line}")) {
                        return w.finish(Some(
                            "narrow with explicit file paths or higher --max-tokens",
                        ));
                    }
                }
            }
            let theirs_hdr = if hunk.theirs_label.is_empty() {
                "======= THEIRS".to_owned()
            } else {
                format!("======= THEIRS ({})", hunk.theirs_label)
            };
            if !w.push_line(&theirs_hdr) {
                return w.finish(Some(
                    "narrow with explicit file paths or higher --max-tokens",
                ));
            }
            for line in &hunk.theirs {
                if !w.push_line(&format!("+ {line}")) {
                    return w.finish(Some(
                        "narrow with explicit file paths or higher --max-tokens",
                    ));
                }
            }
            let end_hdr = if hunk.unterminated {
                ">>>>>>> (unterminated conflict)"
            } else {
                ">>>>>>>"
            };
            if !w.push_line(end_hdr) {
                return w.finish(Some(
                    "narrow with explicit file paths or higher --max-tokens",
                ));
            }
            for line in &hunk.context_after {
                if !w.push_line(&format!("  {line}")) {
                    return w.finish(Some(
                        "narrow with explicit file paths or higher --max-tokens",
                    ));
                }
            }
        }
    }

    w.finish(None)
}

fn discover_unmerged_files(repo_root: &std::path::Path) -> Result<Vec<String>, FcgError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "-c",
            "core.quotePath=false",
            "diff",
            "--name-only",
            "--diff-filter=U",
        ])
        .output()
        .map_err(FcgError::Io)?;
    if !output.status.success() {
        return Ok(Vec::new());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut paths: Vec<String> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .take(MAX_CONFLICT_FILES)
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HunkSection {
    Ours,
    Base,
    Theirs,
}

/// Parse standard Git conflict markers (`<<<<<<<`, optional `|||||||`, `=======`, `>>>>>>>`).
pub fn parse_conflict_hunks(content: &str, context_lines: usize) -> Vec<ConflictHunk> {
    let lines: Vec<&str> = content.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut hunks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() && hunks.len() < MAX_CONFLICTS_PER_FILE {
        if let Some(ours_rest) = lines[i].strip_prefix("<<<<<<<") {
            let start_idx = i;
            let ours_label = ours_rest.trim().to_owned();
            let mut base_label: Option<String> = None;
            let mut theirs_label = String::new();
            let mut ours = Vec::new();
            let mut base: Option<Vec<String>> = None;
            let mut theirs = Vec::new();
            let mut ours_extra = 0usize;
            let mut base_extra = 0usize;
            let mut theirs_extra = 0usize;
            let mut section = HunkSection::Ours;
            let mut end_idx = lines.len().saturating_sub(1);
            let mut unterminated = true;

            i += 1;
            while i < lines.len() {
                let line = lines[i];
                if section == HunkSection::Ours && line.starts_with("|||||||") {
                    base_label = Some(line.trim_start_matches('|').trim().to_owned());
                    base = Some(Vec::new());
                    section = HunkSection::Base;
                    i += 1;
                    continue;
                }
                if matches!(section, HunkSection::Ours | HunkSection::Base)
                    && line.trim_end() == "======="
                {
                    section = HunkSection::Theirs;
                    i += 1;
                    continue;
                }
                if section == HunkSection::Theirs {
                    if let Some(theirs_rest) = line.strip_prefix(">>>>>>>") {
                        theirs_label = theirs_rest.trim().to_owned();
                        end_idx = i;
                        unterminated = false;
                        i += 1;
                        break;
                    }
                }
                match section {
                    HunkSection::Ours => push_bounded(&mut ours, &mut ours_extra, line),
                    HunkSection::Base => {
                        if let Some(ref mut b) = base {
                            push_bounded(b, &mut base_extra, line);
                        }
                    }
                    HunkSection::Theirs => push_bounded(&mut theirs, &mut theirs_extra, line),
                }
                i += 1;
            }

            finalize_truncation_note(&mut ours, ours_extra);
            if let Some(ref mut b) = base {
                finalize_truncation_note(b, base_extra);
            }
            finalize_truncation_note(&mut theirs, theirs_extra);

            let ctx_before_start = start_idx.saturating_sub(context_lines);
            let context_before: Vec<String> = lines[ctx_before_start..start_idx]
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            let ctx_after_start = (end_idx + 1).min(lines.len());
            let ctx_after_end = (ctx_after_start + context_lines).min(lines.len());
            let context_after: Vec<String> = lines[ctx_after_start..ctx_after_end]
                .iter()
                .map(|s| (*s).to_owned())
                .collect();

            hunks.push(ConflictHunk {
                index: hunks.len() + 1,
                line_start: u32::try_from(start_idx + 1).unwrap_or(u32::MAX),
                line_end: u32::try_from(end_idx + 1).unwrap_or(u32::MAX),
                enclosing: None,
                callers: Vec::new(),
                ours_label,
                theirs_label,
                base_label,
                context_before,
                ours,
                base,
                theirs,
                context_after,
                unterminated,
            });
        } else {
            i += 1;
        }
    }

    hunks
}

fn push_bounded(buf: &mut Vec<String>, extra: &mut usize, line: &str) {
    if buf.len() < MAX_SIDE_LINES {
        buf.push(line.to_owned());
    } else {
        *extra += 1;
    }
}

fn finalize_truncation_note(buf: &mut Vec<String>, extra: usize) {
    if extra > 0 {
        buf.push(format!("... (+{extra} more lines)"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_diff3_conflicts_with_context() {
        let src = "\
const a = 1;
const b = 2;
<<<<<<< HEAD
const port = 3000;
=======
const port = 8080;
>>>>>>> feature/port
const c = 3;
<<<<<<< HEAD
let mode = 'fast';
||||||| base
let mode = 'default';
=======
let mode = 'safe';
>>>>>>> main
const d = 4;
";
        let hunks = parse_conflict_hunks(src, 1);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].line_start, 3);
        assert_eq!(hunks[0].line_end, 7);
        assert_eq!(hunks[0].ours_label, "HEAD");
        assert_eq!(hunks[0].theirs_label, "feature/port");
        assert_eq!(hunks[0].ours, vec!["const port = 3000;"]);
        assert_eq!(hunks[0].theirs, vec!["const port = 8080;"]);
        assert!(hunks[0].base.is_none());
        assert_eq!(hunks[0].context_before, vec!["const b = 2;"]);
        assert_eq!(hunks[0].context_after, vec!["const c = 3;"]);

        assert_eq!(hunks[1].line_start, 9);
        assert_eq!(hunks[1].line_end, 15);
        assert_eq!(
            hunks[1].base,
            Some(vec!["let mode = 'default';".to_owned()])
        );
        assert_eq!(hunks[1].theirs, vec!["let mode = 'safe';"]);
        assert!(!hunks[1].unterminated);
    }
}
