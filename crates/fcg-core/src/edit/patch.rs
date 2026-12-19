use crate::edit::{BatchEditOp, ResolvedTarget, SymbolEditOp};
use crate::FcgError;

pub(crate) fn apply_batch_file_edits(
    rel_path: &str,
    orig_text: &str,
    ops: &[(ResolvedTarget, &BatchEditOp, &str)],
) -> Result<(String, String), FcgError> {
    let specs: Vec<(u32, u32, SymbolEditOp, &str)> = ops
        .iter()
        .map(|(t, item, body)| (t.line_start, t.line_end, item.op, *body))
        .collect();
    patch_file_ops(rel_path, orig_text, &specs)
}

fn patch_file_ops(
    rel_path: &str,
    orig_text: &str,
    ops: &[(u32, u32, SymbolEditOp, &str)],
) -> Result<(String, String), FcgError> {
    let line_ending = if orig_text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let trailing_newline = orig_text.ends_with('\n');
    let orig_lines: Vec<&str> = orig_text.lines().collect();
    let total = orig_lines.len();
    if total == 0 {
        return Err(FcgError::InvalidInput(format!(
            "cannot edit empty file `{rel_path}`"
        )));
    }

    let mut new_lines: Vec<&str> = Vec::with_capacity(total);
    let mut hunks: Vec<String> = Vec::with_capacity(ops.len());
    let mut cursor = 0usize;
    for &(line_start, line_end, op, body_text) in ops {
        let (replace_start, replace_end, inserted) =
            resolve_op_span(rel_path, total, line_start, line_end, op, body_text)?;
        new_lines.extend_from_slice(&orig_lines[cursor..replace_start]);
        new_lines.extend_from_slice(&inserted);
        hunks.push(format_unified_hunk(
            rel_path,
            &orig_lines,
            replace_start,
            replace_end,
            &inserted,
        ));
        cursor = replace_end;
    }
    new_lines.extend_from_slice(&orig_lines[cursor..]);

    let mut patched = new_lines.join(line_ending);
    if trailing_newline && !patched.is_empty() {
        patched.push_str(line_ending);
    }
    Ok((patched, hunks.concat()))
}

fn resolve_op_span<'a>(
    rel_path: &str,
    total: usize,
    line_start: u32,
    line_end: u32,
    op: SymbolEditOp,
    body: &'a str,
) -> Result<(usize, usize, Vec<&'a str>), FcgError> {
    let start_idx = usize::try_from(line_start.saturating_sub(1)).unwrap_or(0);
    let end_idx = usize::try_from(line_end).unwrap_or(total).min(total);
    if start_idx >= total || end_idx <= start_idx {
        return Err(FcgError::InvalidInput(format!(
            "symbol span L{line_start}-{line_end} is out of bounds for `{rel_path}` ({total} lines)"
        )));
    }

    let normalized_body: Vec<&str> = if body.is_empty() {
        Vec::new()
    } else {
        body.trim_end_matches(['\r', '\n'])
            .split('\n')
            .map(|l| l.trim_end_matches('\r'))
            .collect()
    };

    let (replace_start, replace_end, inserted) = match op {
        SymbolEditOp::Replace => (start_idx, end_idx, normalized_body),
        SymbolEditOp::InsertBefore => (start_idx, start_idx, normalized_body),
        SymbolEditOp::InsertAfter => (end_idx, end_idx, normalized_body),
        SymbolEditOp::Delete => (start_idx, end_idx, Vec::new()),
    };
    Ok((replace_start, replace_end, inserted))
}

pub(crate) fn apply_line_span_edit(
    rel_path: &str,
    orig_text: &str,
    line_start: u32,
    line_end: u32,
    op: SymbolEditOp,
    body: &str,
) -> Result<(String, String), FcgError> {
    patch_file_ops(rel_path, orig_text, &[(line_start, line_end, op, body)])
}

pub(crate) fn format_unified_hunk(
    rel_path: &str,
    orig_lines: &[&str],
    replace_start: usize,
    replace_end: usize,
    inserted: &[&str],
) -> String {
    let ctx = 2usize;
    let hunk_start = replace_start.saturating_sub(ctx);
    let hunk_old_end = (replace_end + ctx).min(orig_lines.len());
    let old_count = hunk_old_end - hunk_start;
    let new_count = old_count - (replace_end - replace_start) + inserted.len();

    let mut out = format!(
        "--- a/{rel_path}\n+++ b/{rel_path}\n@@ -{},{} +{},{} @@\n",
        hunk_start + 1,
        old_count,
        hunk_start + 1,
        new_count
    );
    for line in &orig_lines[hunk_start..replace_start] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in &orig_lines[replace_start..replace_end] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in inserted {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    for line in &orig_lines[replace_end..hunk_old_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    out
}
