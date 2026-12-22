use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::LspError;
use crate::security::{
    file_uri_to_path, is_sensitive_rel_path, read_bounded_utf8, resolve_contained_file,
    MAX_DOCUMENT_BYTES,
};

/// Formats a rename preview or applied result for compact CLI output.
pub fn format_rename(res: &LspRenameResult) -> String {
    if res.files.is_empty() {
        return format!("rename `{}`: 0 edits across 0 files", res.new_name);
    }
    let status = if res.applied { "applied" } else { "preview" };
    let mut out = format!(
        "rename `{}` ({status}): {} edit(s) across {} file(s)\n",
        res.new_name, res.total_edits, res.total_files
    );
    for f in &res.files {
        out.push_str(&format!(
            "\n{} ({} edit(s), {} -> {})\n{}",
            f.path,
            f.edit_count,
            &f.old_hash[..12.min(f.old_hash.len())],
            &f.new_hash[..12.min(f.new_hash.len())],
            f.diff
        ));
    }
    out
}

/// Per-file edit plan produced by `LspBroker::rename`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspFileRenamePlan {
    pub path: String,
    pub old_hash: String,
    pub new_hash: String,
    pub edit_count: usize,
    pub diff: String,
    #[serde(skip)]
    pub(crate) canonical_path: PathBuf,
    #[serde(skip)]
    pub(crate) orig_bytes: Vec<u8>,
    #[serde(skip)]
    pub(crate) patched_bytes: Vec<u8>,
}

/// Complete result of a cross-file LSP rename preview or applied commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspRenameResult {
    pub new_name: String,
    pub applied: bool,
    pub total_files: usize,
    pub total_edits: usize,
    pub files: Vec<LspFileRenamePlan>,
}

#[derive(Debug, Clone)]
struct RawTextEdit {
    start_line: usize,
    start_char: usize,
    end_line: usize,
    end_char: usize,
    new_text: String,
}

/// Validates a target identifier name for `textDocument/rename`.
pub fn validate_new_name(new_name: &str) -> Result<&str, LspError> {
    let trimmed = new_name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(LspError::InvalidInput(
            "new_name must be a non-empty identifier without whitespace or control characters"
                .into(),
        ));
    }
    Ok(trimmed)
}

/// Parses an LSP `WorkspaceEdit`, jails every target URI inside `canonical_root`,
/// applies all edits in memory (all-or-nothing preflight), and optionally commits
/// them atomically when `apply` is `true`.
pub fn plan_and_optionally_apply_workspace_edit(
    canonical_root: &Path,
    new_name: &str,
    workspace_edit: &Value,
    apply: bool,
) -> Result<LspRenameResult, LspError> {
    if workspace_edit.is_null() {
        return Ok(LspRenameResult {
            new_name: new_name.to_owned(),
            applied: false,
            total_files: 0,
            total_edits: 0,
            files: Vec::new(),
        });
    }

    let grouped = extract_workspace_edits(workspace_edit)?;
    let mut file_plans: Vec<LspFileRenamePlan> = Vec::with_capacity(grouped.len());
    let mut total_edits = 0usize;

    // Grouped by file, not URI: two spellings of one file must not overwrite each other's edits.
    let mut by_file: BTreeMap<PathBuf, (String, Vec<RawTextEdit>)> = BTreeMap::new();
    for (uri, edits) in grouped {
        if edits.is_empty() {
            continue;
        }
        let raw_path =
            file_uri_to_path(&uri).ok_or_else(|| LspError::PathEscape(PathBuf::from(&uri)))?;
        let (canonical_file, rel_path) = resolve_contained_file(canonical_root, &raw_path)?;
        if is_sensitive_rel_path(&rel_path) {
            return Err(LspError::PathEscape(PathBuf::from(&rel_path)));
        }
        by_file
            .entry(canonical_file)
            .or_insert_with(|| (rel_path, Vec::new()))
            .1
            .extend(edits);
    }

    // Preflight 100% of files in memory before writing anything to disk.
    for (canonical_file, (rel_path, edits)) in by_file {
        let orig_text = read_bounded_utf8(&canonical_file, MAX_DOCUMENT_BYTES)?;
        let old_hash = blake3::hash(orig_text.as_bytes()).to_hex().to_string();

        let patched_text = apply_utf16_edits(&rel_path, &orig_text, &edits)?;
        if patched_text.len() > MAX_DOCUMENT_BYTES {
            return Err(LspError::InvalidInput(format!(
                "renamed file `{rel_path}` exceeds {MAX_DOCUMENT_BYTES} byte limit"
            )));
        }
        let patched_bytes = patched_text.as_bytes().to_vec();
        let new_hash = blake3::hash(&patched_bytes).to_hex().to_string();
        let diff = build_line_diff(&rel_path, &orig_text, &patched_text);

        total_edits += edits.len();
        file_plans.push(LspFileRenamePlan {
            path: rel_path,
            old_hash,
            new_hash,
            edit_count: edits.len(),
            diff,
            canonical_path: canonical_file,
            orig_bytes: orig_text.into_bytes(),
            patched_bytes,
        });
    }

    file_plans.sort_by(|a, b| a.path.cmp(&b.path));

    if apply {
        verify_unchanged(&file_plans)?;
        let mut written: Vec<usize> = Vec::with_capacity(file_plans.len());
        for (idx, plan) in file_plans.iter().enumerate() {
            if let Err(err) =
                write_atomic_preserving_mode(&plan.canonical_path, &plan.patched_bytes)
            {
                for prev_idx in written.into_iter().rev() {
                    let prev = &file_plans[prev_idx];
                    let _ = write_atomic_preserving_mode(&prev.canonical_path, &prev.orig_bytes);
                }
                return Err(err);
            }
            written.push(idx);
        }
    }

    Ok(LspRenameResult {
        new_name: new_name.to_owned(),
        applied: apply && !file_plans.is_empty(),
        total_files: file_plans.len(),
        total_edits,
        files: file_plans,
    })
}

/// Rejects the apply when any file changed after it was read for planning, so concurrent edits are not overwritten.
fn verify_unchanged(plans: &[LspFileRenamePlan]) -> Result<(), LspError> {
    for plan in plans {
        let current = read_bounded_utf8(&plan.canonical_path, MAX_DOCUMENT_BYTES)?;
        if current.as_bytes() != plan.orig_bytes.as_slice() {
            return Err(LspError::InvalidInput(format!(
                "`{}` changed since the rename was planned; re-run the rename",
                plan.path
            )));
        }
    }
    Ok(())
}

fn extract_workspace_edits(
    workspace_edit: &Value,
) -> Result<BTreeMap<String, Vec<RawTextEdit>>, LspError> {
    let mut grouped: BTreeMap<String, Vec<RawTextEdit>> = BTreeMap::new();

    if let Some(doc_changes) = workspace_edit
        .get("documentChanges")
        .and_then(Value::as_array)
    {
        for entry in doc_changes {
            if let Some(kind) = entry.get("kind").and_then(Value::as_str) {
                return Err(LspError::Protocol(format!(
                    "refusing unsupported WorkspaceEdit resource operation `{kind}`"
                )));
            }
            let uri = entry
                .get("textDocument")
                .and_then(|td| td.get("uri"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    LspError::Protocol("documentChanges item missing textDocument.uri".into())
                })?;
            let edits_arr = entry
                .get("edits")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    LspError::Protocol("documentChanges item missing edits array".into())
                })?;
            let target = grouped.entry(uri.to_owned()).or_default();
            for raw in edits_arr {
                target.push(parse_text_edit(raw)?);
            }
        }
        return Ok(grouped);
    }

    if let Some(changes) = workspace_edit.get("changes").and_then(Value::as_object) {
        for (uri, raw_edits) in changes {
            let edits_arr = raw_edits.as_array().ok_or_else(|| {
                LspError::Protocol(format!("changes[{uri}] must be an array of TextEdit"))
            })?;
            let target = grouped.entry(uri.clone()).or_default();
            for raw in edits_arr {
                target.push(parse_text_edit(raw)?);
            }
        }
    }

    Ok(grouped)
}

fn parse_text_edit(raw: &Value) -> Result<RawTextEdit, LspError> {
    let range = raw
        .get("range")
        .ok_or_else(|| LspError::Protocol("TextEdit missing range".into()))?;
    let start = range
        .get("start")
        .ok_or_else(|| LspError::Protocol("TextEdit.range missing start".into()))?;
    let end = range
        .get("end")
        .ok_or_else(|| LspError::Protocol("TextEdit.range missing end".into()))?;
    let start_line = start
        .get("line")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| LspError::Protocol("invalid TextEdit start.line".into()))?;
    let start_char = start
        .get("character")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| LspError::Protocol("invalid TextEdit start.character".into()))?;
    let end_line = end
        .get("line")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| LspError::Protocol("invalid TextEdit end.line".into()))?;
    let end_char = end
        .get("character")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| LspError::Protocol("invalid TextEdit end.character".into()))?;
    let new_text = raw
        .get("newText")
        .and_then(Value::as_str)
        .ok_or_else(|| LspError::Protocol("TextEdit missing newText".into()))?
        .to_owned();

    Ok(RawTextEdit {
        start_line,
        start_char,
        end_line,
        end_char,
        new_text,
    })
}

fn apply_utf16_edits(
    rel_path: &str,
    text: &str,
    edits: &[RawTextEdit],
) -> Result<String, LspError> {
    let line_starts = compute_line_starts(text);
    let mut byte_edits: Vec<(usize, usize, &str)> = Vec::with_capacity(edits.len());

    for e in edits {
        let start =
            utf16_pos_to_byte(text, &line_starts, e.start_line, e.start_char).ok_or_else(|| {
                LspError::Protocol(format!(
                    "out-of-bounds rename start {}:{} in `{rel_path}`",
                    e.start_line, e.start_char
                ))
            })?;
        let end =
            utf16_pos_to_byte(text, &line_starts, e.end_line, e.end_char).ok_or_else(|| {
                LspError::Protocol(format!(
                    "out-of-bounds rename end {}:{} in `{rel_path}`",
                    e.end_line, e.end_char
                ))
            })?;
        if end < start {
            return Err(LspError::Protocol(format!(
                "inverted rename range in `{rel_path}`"
            )));
        }
        byte_edits.push((start, end, e.new_text.as_str()));
    }

    byte_edits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for pair in byte_edits.windows(2) {
        let (later_start, _, _) = pair[0];
        let (_, earlier_end, _) = pair[1];
        if earlier_end > later_start {
            return Err(LspError::Protocol(format!(
                "overlapping rename edits in `{rel_path}`"
            )));
        }
    }

    let mut out = text.to_owned();
    for (start, end, replacement) in byte_edits {
        out.replace_range(start..end, replacement);
    }
    Ok(out)
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn utf16_pos_to_byte(
    text: &str,
    line_starts: &[usize],
    line: usize,
    utf16_col: usize,
) -> Option<usize> {
    let line_start = *line_starts.get(line)?;
    let line_end = line_starts.get(line + 1).copied().unwrap_or(text.len());
    let slice = text.get(line_start..line_end)?;
    let slice_no_nl = slice.trim_end_matches(['\r', '\n']);

    let mut units = 0usize;
    for (byte_idx, ch) in slice_no_nl.char_indices() {
        if units == utf16_col {
            return Some(line_start + byte_idx);
        }
        units += ch.len_utf16();
        if units > utf16_col {
            return None;
        }
    }
    if units == utf16_col {
        Some(line_start + slice_no_nl.len())
    } else {
        None
    }
}

fn build_line_diff(rel_path: &str, old_text: &str, new_text: &str) -> String {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    if prefix == old_end && prefix == new_end {
        return String::new();
    }
    let old_count = old_end - prefix;
    let new_count = new_end - prefix;
    let mut out = format!(
        "--- a/{rel_path}\n+++ b/{rel_path}\n@@ -{},{} +{},{} @@\n",
        prefix + 1,
        old_count,
        prefix + 1,
        new_count
    );
    for ol in &old_lines[prefix..old_end] {
        out.push('-');
        out.push_str(ol);
        out.push('\n');
    }
    for nl in &new_lines[prefix..new_end] {
        out.push('+');
        out.push_str(nl);
        out.push('\n');
    }
    out
}

fn write_atomic_preserving_mode(target: &Path, bytes: &[u8]) -> Result<(), LspError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = target.with_file_name(format!(".{name}.fcg.rename.{pid}.{nanos}"));
    let perms = fs::metadata(target).ok().map(|m| m.permissions());

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let write_res = opts.open(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        if let Some(p) = perms {
            f.set_permissions(p)?;
        }
        Ok(())
    });
    if let Err(err) = write_res.and_then(|()| fs::rename(&tmp, target)) {
        let _ = fs::remove_file(&tmp);
        return Err(LspError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{canonicalize_root, path_to_file_uri};
    use serde_json::json;

    fn edit_for(root: &Path, file: &str) -> Value {
        let uri = path_to_file_uri(&root.join(file)).expect("uri");
        json!({ "changes": { uri: [{
            "range": { "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 6 } },
            "newText": "bar"
        }] } })
    }

    #[test]
    fn apply_refuses_files_changed_after_planning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = canonicalize_root(dir.path()).expect("root");
        std::fs::write(root.join("a.rs"), "fn foo() {}\n").expect("write");
        let edit = edit_for(&root, "a.rs");

        let plan =
            plan_and_optionally_apply_workspace_edit(&root, "bar", &edit, false).expect("preview");
        assert!(verify_unchanged(&plan.files).is_ok());

        std::fs::write(root.join("a.rs"), "fn foo() {} // edited meanwhile\n").expect("edit");
        assert!(verify_unchanged(&plan.files).is_err());

        // A fresh plan against the new content applies normally.
        let applied =
            plan_and_optionally_apply_workspace_edit(&root, "bar", &edit, true).expect("apply");
        assert!(applied.applied);
        let text = std::fs::read_to_string(root.join("a.rs")).expect("read");
        assert!(text.starts_with("fn bar()"), "{text}");
    }

    #[test]
    fn two_uri_spellings_of_one_file_keep_both_edits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = canonicalize_root(dir.path()).expect("root");
        fs::write(root.join("a.ts"), "x x\n").expect("write");
        let plain = path_to_file_uri(&root.join("a.ts")).expect("uri");
        let encoded = plain.replace("a.ts", "%61.ts");
        let at = |col: u32| {
            json!([{
                "range": { "start": { "line": 0, "character": col }, "end": { "line": 0, "character": col + 1 } },
                "newText": "y"
            }])
        };
        let edit = json!({ "changes": { plain: at(0), encoded: at(2) } });
        let result =
            plan_and_optionally_apply_workspace_edit(&root, "y", &edit, true).expect("apply");
        assert_eq!((result.total_files, result.total_edits), (1, 2));
        assert_eq!(
            fs::read_to_string(root.join("a.ts")).expect("read"),
            "y y\n"
        );
    }
}
