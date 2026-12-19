use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::budget::BudgetedWriter;
use crate::error::FcgError;
use crate::extract::extract_file;
use crate::fs_guard::is_safe_rel_path;
use crate::git::{git_changed_files, is_safe_git_ref};
use crate::graph::CodeGraph;
use crate::ids::SymbolId;
use crate::ir::SYM_FLAG_EXPORTED;

const MAX_API_DIFF_FILES: usize = 64;
const MAX_SHOW_BYTES: u64 = 2 * 1024 * 1024;
const MAX_API_DIFF_TOKENS: usize = 6_000;

/// Kind of exported API contract change detected relative to a git ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiChangeKind {
    Added,
    Removed,
    Changed,
}

/// Single exported symbol change entry.
#[derive(Debug, Clone, Serialize)]
pub struct ApiChange {
    pub file: String,
    pub kind: ApiChangeKind,
    pub name: String,
    pub old_signature: Option<String>,
    pub new_signature: Option<String>,
}

/// Summary of exported public API drift against a git ref.
#[derive(Debug, Clone, Serialize)]
pub struct ApiDiffResult {
    pub git_ref: String,
    pub files_checked: usize,
    pub truncated_files: usize,
    pub changes: Vec<ApiChange>,
}

fn read_git_show_bounded(repo_root: &Path, git_ref: &str, rel_path: &str) -> Option<Vec<u8>> {
    if !is_safe_git_ref(git_ref) || !is_safe_rel_path(rel_path) {
        return None;
    }
    let spec = format!("{git_ref}:./{rel_path}");
    let mut child = Command::new("git")
        .current_dir(repo_root)
        .args(["show", &spec])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let mut buf = Vec::new();
    let _ = stdout
        .by_ref()
        .take(MAX_SHOW_BYTES + 1)
        .read_to_end(&mut buf);
    let status = child.wait().ok()?;
    if !status.success() || buf.len() as u64 > MAX_SHOW_BYTES {
        return None;
    }
    Some(buf)
}

fn diff_exported_maps(
    file: &str,
    old_map: &BTreeMap<String, String>,
    new_map: &BTreeMap<String, String>,
) -> Vec<ApiChange> {
    let mut out = Vec::new();
    for (name, old_sig) in old_map {
        match new_map.get(name) {
            None => out.push(ApiChange {
                file: file.to_owned(),
                kind: ApiChangeKind::Removed,
                name: name.clone(),
                old_signature: Some(old_sig.clone()),
                new_signature: None,
            }),
            Some(new_sig) if new_sig != old_sig => out.push(ApiChange {
                file: file.to_owned(),
                kind: ApiChangeKind::Changed,
                name: name.clone(),
                old_signature: Some(old_sig.clone()),
                new_signature: Some(new_sig.clone()),
            }),
            Some(_) => {}
        }
    }
    for (name, new_sig) in new_map {
        if !old_map.contains_key(name) {
            out.push(ApiChange {
                file: file.to_owned(),
                kind: ApiChangeKind::Added,
                name: name.clone(),
                old_signature: None,
                new_signature: Some(new_sig.clone()),
            });
        }
    }
    out
}

/// Computes exported/public signature drift across files changed relative to `git_ref`.
pub fn compute_api_diff(
    repo_root: &Path,
    graph: &CodeGraph,
    git_ref_or_prefixed: &str,
) -> Result<ApiDiffResult, FcgError> {
    let git_ref = git_ref_or_prefixed
        .strip_prefix("git:")
        .unwrap_or(git_ref_or_prefixed)
        .trim();
    if !is_safe_git_ref(git_ref) {
        return Err(FcgError::InvalidInput(format!(
            "unsafe git ref rejected: {git_ref}"
        )));
    }
    let mut changed: Vec<String> = git_changed_files(repo_root, git_ref)?
        .into_iter()
        .filter(|p| is_safe_rel_path(p))
        .collect();
    changed.sort();
    let truncated_files = changed.len().saturating_sub(MAX_API_DIFF_FILES);
    changed.truncate(MAX_API_DIFF_FILES);

    let mut current_exports: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    for idx in 0..graph.symbol_count() {
        let sid = SymbolId::from_index(idx);
        let Some(sym) = graph.symbol(sid) else {
            continue;
        };
        if (sym.flags & SYM_FLAG_EXPORTED) == 0 {
            continue;
        }
        let Some(path) = graph.file_path(sym.file_id) else {
            continue;
        };
        current_exports
            .entry(path)
            .or_default()
            .insert(sym.name.to_owned(), sym.signature.to_owned());
    }

    let mut changes = Vec::new();
    for rel in &changed {
        let old_map: BTreeMap<String, String> = match read_git_show_bounded(repo_root, git_ref, rel)
        {
            Some(bytes) => {
                let parsed = extract_file(rel, &bytes, true);
                parsed
                    .symbols
                    .into_iter()
                    .filter(|s| (s.flags & SYM_FLAG_EXPORTED) != 0)
                    .map(|s| (s.name, s.signature))
                    .collect()
            }
            None => BTreeMap::new(),
        };
        let empty = BTreeMap::new();
        let new_map = current_exports.get(rel.as_str()).unwrap_or(&empty);
        changes.extend(diff_exported_maps(rel, &old_map, new_map));
    }

    Ok(ApiDiffResult {
        git_ref: git_ref.to_owned(),
        files_checked: changed.len(),
        truncated_files,
        changes,
    })
}

/// Formats an `ApiDiffResult` within a strict token budget.
pub fn format_api_diff(res: &ApiDiffResult, max_tokens: usize) -> String {
    let ceiling = max_tokens.clamp(128, MAX_API_DIFF_TOKENS);
    let header = format!(
        "API DIFF vs {} ({} files checked, {} changes{})",
        res.git_ref,
        res.files_checked,
        res.changes.len(),
        if res.truncated_files > 0 {
            format!(", {} files omitted", res.truncated_files)
        } else {
            String::new()
        }
    );
    if res.changes.is_empty() {
        return format!("{header}\n  (no exported signature changes)\n");
    }
    let mut w = BudgetedWriter::new(&header, ceiling);
    for c in &res.changes {
        let line = match c.kind {
            ApiChangeKind::Added => format!(
                "  + {} | {} | {}",
                c.file,
                c.name,
                c.new_signature.as_deref().unwrap_or("")
            ),
            ApiChangeKind::Removed => format!(
                "  - {} | {} | {}",
                c.file,
                c.name,
                c.old_signature.as_deref().unwrap_or("")
            ),
            ApiChangeKind::Changed => format!(
                "  ~ {} | {} | {} -> {}",
                c.file,
                c.name,
                c.old_signature.as_deref().unwrap_or(""),
                c.new_signature.as_deref().unwrap_or("")
            ),
        };
        if !w.push_line(&line) {
            break;
        }
    }
    w.finish(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_exported_maps_detects_added_removed_changed() {
        let mut old_m = BTreeMap::new();
        old_m.insert("keep".into(), "pub fn keep()".into());
        old_m.insert("gone".into(), "pub fn gone()".into());
        old_m.insert("sig".into(), "pub fn sig(a: u8)".into());

        let mut new_m = BTreeMap::new();
        new_m.insert("keep".into(), "pub fn keep()".into());
        new_m.insert("fresh".into(), "pub fn fresh()".into());
        new_m.insert("sig".into(), "pub fn sig(a: u32)".into());

        let diffs = diff_exported_maps("src/lib.rs", &old_m, &new_m);
        assert_eq!(diffs.len(), 3);
        assert!(diffs
            .iter()
            .any(|d| d.name == "gone" && d.kind == ApiChangeKind::Removed));
        assert!(diffs
            .iter()
            .any(|d| d.name == "fresh" && d.kind == ApiChangeKind::Added));
        assert!(diffs
            .iter()
            .any(|d| d.name == "sig" && d.kind == ApiChangeKind::Changed));
    }

    #[test]
    fn read_git_show_bounded_rejects_unsafe_inputs() {
        assert!(read_git_show_bounded(Path::new("."), "--exec=id", "src/lib.rs").is_none());
        assert!(read_git_show_bounded(Path::new("."), "HEAD", "../secret.env").is_none());
    }
}
