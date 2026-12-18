use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tree_sitter::{Language, Node, Parser};

use crate::graph::{CodeGraph, EdgeKind};
use crate::ids::SymbolId;
use crate::ir::Lang;
use crate::{
    is_safe_rel_path, read_bounded_bytes, resolve_slice_symbols, walker, Engine, FcgError,
};

/// Maximum number of operations allowed in a single `edit_batch` transaction.
pub const MAX_BATCH_OPS: usize = 32;

/// Maximum JSON payload size (256 KiB) accepted for `fcg edit --batch`.
pub const MAX_BATCH_JSON_BYTES: usize = 256 * 1024;

/// Supported symbolic edit operations powered by tree-sitter spans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SymbolEditOp {
    Replace,
    InsertBefore,
    InsertAfter,
    Delete,
}

impl SymbolEditOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::InsertBefore => "insert-before",
            Self::InsertAfter => "insert-after",
            Self::Delete => "delete",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, FcgError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "replace" => Ok(Self::Replace),
            "insert-before" | "insert_before" | "before" => Ok(Self::InsertBefore),
            "insert-after" | "insert_after" | "after" => Ok(Self::InsertAfter),
            "delete" | "remove" => Ok(Self::Delete),
            other => Err(FcgError::InvalidInput(format!(
                "unknown edit op '{other}' (expected replace|insert-before|insert-after|delete)"
            ))),
        }
    }
}

/// Request parameters for a single-file symbolic edit.
#[derive(Debug, Clone)]
pub struct SymbolEditRequest<'a> {
    /// Target in `path#SymbolName`, `path#Parent::method`, or `path#Parent.method` format.
    pub target: &'a str,
    pub op: SymbolEditOp,
    /// Replacement or inserted text (required for `Replace`, `InsertBefore`, `InsertAfter`).
    pub body: Option<&'a str>,
    /// Optional expected `blake3` hex hash of the file before editing (optimistic concurrency).
    pub expected_hash: Option<&'a str>,
    /// Allow `Delete` even when incoming CSR graph references exist.
    pub force: bool,
    /// When `false` (default), computes preview + unified diff without touching disk.
    pub apply: bool,
}

/// Result of a symbolic edit preview or applied write.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolEditResult {
    pub path: String,
    pub symbol: String,
    pub op: String,
    pub applied: bool,
    pub line_start: u32,
    pub line_end: u32,
    pub old_hash: String,
    pub new_hash: String,
    pub diff: String,
}

/// Single operation inside a declarative multi-file [`BatchEditRequest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchEditOp {
    pub target: String,
    pub op: SymbolEditOp,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default, alias = "expectedHash")]
    pub expected_hash: Option<String>,
    #[serde(default)]
    pub force: bool,
}

/// Declarative atomic multi-edit transaction across one or more files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchEditRequest {
    pub ops: Vec<BatchEditOp>,
    #[serde(default)]
    pub apply: bool,
}

/// Per-file summary inside a [`BatchEditResult`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchEditFileResult {
    pub path: String,
    pub ops_count: usize,
    pub old_hash: String,
    pub new_hash: String,
    pub diff: String,
}

/// Result of a declarative multi-file symbolic edit preview or commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchEditResult {
    pub applied: bool,
    pub total_ops: usize,
    pub files: Vec<BatchEditFileResult>,
}

struct ResolvedTarget {
    rel_path: String,
    sym_name: String,
    sym_id: SymbolId,
    line_start: u32,
    line_end: u32,
}

struct StagedFileEdit {
    rel_path: String,
    canon_file: PathBuf,
    orig_bytes: Vec<u8>,
    patched_bytes: Vec<u8>,
    ops_count: usize,
    old_hash: String,
    new_hash: String,
    diff: String,
}

impl Engine {
    /// Performs a tree-sitter symbolic edit (preview by default, atomic write when `req.apply`).
    pub fn edit_symbol(&self, req: SymbolEditRequest<'_>) -> Result<SymbolEditResult, FcgError> {
        let graph = self.load_graph()?;
        let target = resolve_edit_target(&graph, req.target)?;
        let body_text = validate_op_body(req.op, req.body)?;
        if req.op == SymbolEditOp::Delete && !req.force {
            check_safe_delete(&graph, target.sym_id, &target.rel_path, &target.sym_name)?;
        }

        let canon_root = fs::canonicalize(&self.paths.repo_root)?;
        let readable = walker::readable_paths_with_config(
            &self.paths.repo_root,
            &self.config,
            std::iter::once(target.rel_path.as_str()),
        )?;
        let (canon_file, orig_bytes, orig_text, old_hash) =
            self.load_confined_edit_file(&target.rel_path, &canon_root, &readable)?;
        check_expected_hash(&target.rel_path, req.expected_hash, &old_hash)?;

        let (patched_text, diff) = apply_line_span_edit(
            &target.rel_path,
            &orig_text,
            target.line_start,
            target.line_end,
            req.op,
            body_text,
        )?;
        let patched_bytes = patched_text.as_bytes();
        self.check_patched_bounds_and_syntax(
            &target.rel_path,
            &target.sym_name,
            &orig_bytes,
            patched_bytes,
        )?;

        let new_hash = blake3::hash(patched_bytes).to_hex().to_string();
        if req.apply {
            write_file_atomic(&canon_file, patched_bytes)?;
            let _ = self.sync();
        }

        Ok(SymbolEditResult {
            path: target.rel_path,
            symbol: target.sym_name,
            op: req.op.as_str().to_owned(),
            applied: req.apply,
            line_start: target.line_start,
            line_end: target.line_end,
            old_hash,
            new_hash,
            diff,
        })
    }

    /// Executes a declarative multi-file symbolic edit transaction with all-or-nothing
    /// preflight validation, syntax gating, safe-delete checks, and rollback on write failure.
    pub fn edit_batch(&self, req: BatchEditRequest) -> Result<BatchEditResult, FcgError> {
        if req.ops.is_empty() {
            return Err(FcgError::InvalidInput("batch `ops` cannot be empty".into()));
        }
        if req.ops.len() > MAX_BATCH_OPS {
            return Err(FcgError::InvalidInput(format!(
                "batch exceeds maximum of {MAX_BATCH_OPS} operations (got {})",
                req.ops.len()
            )));
        }

        let graph = self.load_graph()?;
        let mut by_file: BTreeMap<String, Vec<(ResolvedTarget, &BatchEditOp, &str)>> =
            BTreeMap::new();

        for item in &req.ops {
            let target = resolve_edit_target(&graph, &item.target)?;
            let body_text = validate_op_body(item.op, item.body.as_deref())?;
            if item.op == SymbolEditOp::Delete && !item.force {
                check_safe_delete(&graph, target.sym_id, &target.rel_path, &target.sym_name)?;
            }
            by_file
                .entry(target.rel_path.clone())
                .or_default()
                .push((target, item, body_text));
        }

        let canon_root = fs::canonicalize(&self.paths.repo_root)?;
        let readable = walker::readable_paths_with_config(
            &self.paths.repo_root,
            &self.config,
            by_file.keys().map(String::as_str),
        )?;
        let mut staged: Vec<StagedFileEdit> = Vec::with_capacity(by_file.len());
        for (rel_path, mut file_ops) in by_file {
            let (canon_file, orig_bytes, orig_text, old_hash) =
                self.load_confined_edit_file(&rel_path, &canon_root, &readable)?;
            for (_, item, _) in &file_ops {
                check_expected_hash(&rel_path, item.expected_hash.as_deref(), &old_hash)?;
            }

            file_ops.sort_by_key(|(t, _, _)| (t.line_start, t.line_end));
            check_non_overlapping_ops(&rel_path, &file_ops)?;

            let ops_count = file_ops.len();
            let (patched_text, diff) = apply_batch_file_edits(&rel_path, &orig_text, &file_ops)?;
            let patched_bytes = patched_text.into_bytes();
            self.check_patched_bounds_and_syntax(
                &rel_path,
                &format!("batch({ops_count} ops)"),
                &orig_bytes,
                &patched_bytes,
            )?;

            let new_hash = blake3::hash(&patched_bytes).to_hex().to_string();
            staged.push(StagedFileEdit {
                rel_path,
                canon_file,
                orig_bytes,
                patched_bytes,
                ops_count,
                old_hash,
                new_hash,
                diff,
            });
        }

        if req.apply {
            let mut written: Vec<usize> = Vec::with_capacity(staged.len());
            for (idx, item) in staged.iter().enumerate() {
                if let Err(err) = write_file_atomic(&item.canon_file, &item.patched_bytes) {
                    for prev_idx in written.into_iter().rev() {
                        let prev = &staged[prev_idx];
                        let _ = write_file_atomic(&prev.canon_file, &prev.orig_bytes);
                    }
                    return Err(err);
                }
                written.push(idx);
            }
            let _ = self.sync();
        }

        let files = staged
            .into_iter()
            .map(|s| BatchEditFileResult {
                path: s.rel_path,
                ops_count: s.ops_count,
                old_hash: s.old_hash,
                new_hash: s.new_hash,
                diff: s.diff,
            })
            .collect();

        Ok(BatchEditResult {
            applied: req.apply,
            total_ops: req.ops.len(),
            files,
        })
    }

    fn load_confined_edit_file(
        &self,
        rel_path: &str,
        canon_root: &Path,
        readable: &HashSet<String>,
    ) -> Result<(PathBuf, Vec<u8>, String, String), FcgError> {
        if !readable.contains(rel_path) {
            return Err(FcgError::InvalidInput(format!(
                "path is ignored or outside workspace: {rel_path}"
            )));
        }

        let abs = self.paths.repo_root.join(rel_path);
        let canon_file = fs::canonicalize(&abs)?;
        if !canon_file.starts_with(canon_root) {
            return Err(FcgError::InvalidInput(format!(
                "symlink escapes workspace root: {rel_path}"
            )));
        }

        let max_bytes = self.config.index.max_file_size_bytes;
        let orig_bytes = read_bounded_bytes(&canon_file, max_bytes).ok_or_else(|| {
            FcgError::InvalidInput(format!(
                "failed to read `{rel_path}` (missing, non-regular, or exceeds {max_bytes} bytes)"
            ))
        })?;
        let orig_text = String::from_utf8(orig_bytes.clone())
            .map_err(|_| FcgError::InvalidInput(format!("file `{rel_path}` is not valid UTF-8")))?;
        let old_hash = blake3::hash(&orig_bytes).to_hex().to_string();
        Ok((canon_file, orig_bytes, orig_text, old_hash))
    }

    fn check_patched_bounds_and_syntax(
        &self,
        rel_path: &str,
        label: &str,
        orig_bytes: &[u8],
        patched_bytes: &[u8],
    ) -> Result<(), FcgError> {
        let max_bytes = self.config.index.max_file_size_bytes;
        if patched_bytes.len() as u64 > max_bytes {
            return Err(FcgError::InvalidInput(format!(
                "patched file `{rel_path}` exceeds max_file_size_bytes ({max_bytes})"
            )));
        }
        let lang = Lang::from_rel_path(rel_path);
        if let Some((old_errs, new_errs, first_err)) =
            check_syntax_regression(lang, orig_bytes, patched_bytes)
        {
            if new_errs > old_errs {
                let loc = first_err
                    .map(|(l, c)| format!(" at L{l}:{c}"))
                    .unwrap_or_default();
                return Err(FcgError::InvalidInput(format!(
                    "syntax gate rejected edit to `{rel_path}#{label}`: introduced {} new syntax error(s){loc}",
                    new_errs - old_errs
                )));
            }
        }
        Ok(())
    }
}

fn validate_op_body(op: SymbolEditOp, body: Option<&str>) -> Result<&str, FcgError> {
    match op {
        SymbolEditOp::Delete => Ok(""),
        SymbolEditOp::Replace | SymbolEditOp::InsertBefore | SymbolEditOp::InsertAfter => body
            .ok_or_else(|| {
                FcgError::InvalidInput(format!(
                    "`body` is required for `{}` operation",
                    op.as_str()
                ))
            }),
    }
}

fn resolve_edit_target(graph: &CodeGraph, raw_target: &str) -> Result<ResolvedTarget, FcgError> {
    let (rel_raw, sym_raw) = raw_target.rsplit_once('#').ok_or_else(|| {
        FcgError::InvalidInput(
            "target must be in `path#SymbolName` (or `path#Parent::method`) format".into(),
        )
    })?;
    let rel_path = rel_raw.trim().trim_start_matches("./").replace('\\', "/");
    let sym_name = sym_raw.trim();
    if sym_name.is_empty() || !is_safe_rel_path(&rel_path) {
        return Err(FcgError::InvalidInput(format!(
            "invalid edit target: {raw_target}"
        )));
    }
    if is_sensitive_edit_path(&rel_path) {
        return Err(FcgError::InvalidInput(format!(
            "refusing to edit sensitive path: {rel_path}"
        )));
    }
    if graph.file_id_by_path(&rel_path).is_none() {
        return Err(FcgError::InvalidInput(format!(
            "file is not indexed: {rel_path}"
        )));
    }
    let matches = resolve_slice_symbols(graph, Some(&rel_path), sym_name, 8);
    let sym = match matches.as_slice() {
        [] => {
            return Err(FcgError::InvalidInput(format!(
                "symbol `{sym_name}` not found in `{rel_path}`"
            )));
        }
        [single] => *single,
        many => {
            let locs: Vec<String> = many
                .iter()
                .map(|s| match s.parent {
                    Some(p) => format!("{p}::{} (L{}-{})", s.name, s.line_start, s.line_end),
                    None => format!("{} (L{}-{})", s.name, s.line_start, s.line_end),
                })
                .collect();
            return Err(FcgError::InvalidInput(format!(
                "ambiguous symbol `{sym_name}` in `{rel_path}` ({}); qualify with Parent::name",
                locs.join(", ")
            )));
        }
    };
    Ok(ResolvedTarget {
        rel_path,
        sym_name: sym_name.to_owned(),
        sym_id: sym.id,
        line_start: sym.line_start,
        line_end: sym.line_end,
    })
}

fn check_expected_hash(
    rel_path: &str,
    expected: Option<&str>,
    actual: &str,
) -> Result<(), FcgError> {
    if let Some(exp) = expected {
        if !exp.trim().eq_ignore_ascii_case(actual) {
            return Err(FcgError::InvalidInput(format!(
                "stale file hash for `{rel_path}`: expected {}, found {actual}",
                exp.trim()
            )));
        }
    }
    Ok(())
}

fn check_safe_delete(
    graph: &CodeGraph,
    sym_id: SymbolId,
    rel_path: &str,
    sym_name: &str,
) -> Result<(), FcgError> {
    const MAX_LISTED: usize = 10;
    let mut total = 0usize;
    let mut callers: Vec<String> = Vec::new();
    for edge in graph.incoming_edges(sym_id) {
        if edge.target == sym_id || edge.kind == EdgeKind::Contains {
            continue;
        }
        total += 1;
        if callers.len() < MAX_LISTED {
            if let Some(caller) = graph.symbol(edge.target) {
                let caller_file = graph.file_path(caller.file_id).unwrap_or("?");
                let line = if edge.line > 0 {
                    edge.line
                } else {
                    caller.line_start
                };
                callers.push(format!("{caller_file}:{line} ({})", caller.name));
            }
        }
    }
    if total == 0 {
        return Ok(());
    }
    let extra = total.saturating_sub(callers.len());
    let mut list = callers.join(", ");
    if extra > 0 {
        list.push_str(&format!(", ... +{extra} more"));
    }
    Err(FcgError::InvalidInput(format!(
        "safe-delete blocked for `{rel_path}#{sym_name}`: {total} incoming reference(s) ({list}); pass --force to delete anyway"
    )))
}

fn check_non_overlapping_ops(
    rel_path: &str,
    ops: &[(ResolvedTarget, &BatchEditOp, &str)],
) -> Result<(), FcgError> {
    for pair in ops.windows(2) {
        let (a, _, _) = &pair[0];
        let (b, _, _) = &pair[1];
        if a.line_end >= b.line_start {
            return Err(FcgError::InvalidInput(format!(
                "overlapping batch edit spans in `{rel_path}`: {} (L{}-{}) and {} (L{}-{})",
                a.sym_name, a.line_start, a.line_end, b.sym_name, b.line_start, b.line_end
            )));
        }
    }
    Ok(())
}

fn apply_batch_file_edits(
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

fn is_sensitive_edit_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    for seg in lower.split('/') {
        if matches!(seg, ".git" | ".jj" | ".ssh" | ".aws" | ".gnupg") {
            return true;
        }
    }
    let file_name = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if (file_name == ".env" || file_name.starts_with(".env."))
        && !matches!(
            file_name,
            ".env.example" | ".env.sample" | ".env.template" | ".env.dist"
        )
    {
        return true;
    }
    if matches!(
        file_name,
        "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
            | ".npmrc"
            | ".pypirc"
            | ".netrc"
            | "vault.json"
    ) {
        return true;
    }
    matches!(
        Path::new(file_name).extension().and_then(|e| e.to_str()),
        Some("pem" | "key" | "p8" | "p12" | "pfx" | "jwk" | "kdbx" | "jks" | "keystore")
    )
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

fn apply_line_span_edit(
    rel_path: &str,
    orig_text: &str,
    line_start: u32,
    line_end: u32,
    op: SymbolEditOp,
    body: &str,
) -> Result<(String, String), FcgError> {
    patch_file_ops(rel_path, orig_text, &[(line_start, line_end, op, body)])
}

fn format_unified_hunk(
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

type SyntaxRegression = (usize, usize, Option<(u32, u32)>);

fn check_syntax_regression(
    lang: Lang,
    old_bytes: &[u8],
    new_bytes: &[u8],
) -> Option<SyntaxRegression> {
    let ts_lang = ts_language_for_syntax_gate(lang)?;
    let (old_count, _) = count_syntax_errors(&ts_lang, old_bytes)?;
    let (new_count, first_pos) = count_syntax_errors(&ts_lang, new_bytes)?;
    Some((old_count, new_count, first_pos))
}

fn ts_language_for_syntax_gate(lang: Lang) -> Option<Language> {
    match lang {
        Lang::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
        Lang::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        Lang::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        Lang::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
        other => crate::extract::polyglot::ts_language(other),
    }
}

fn count_syntax_errors(ts_lang: &Language, bytes: &[u8]) -> Option<(usize, Option<(u32, u32)>)> {
    let mut parser = Parser::new();
    parser.set_language(ts_lang).ok()?;
    let tree = parser.parse(bytes, None)?;
    let root = tree.root_node();
    if !root.has_error() {
        return Some((0, None));
    }
    let mut count = 0usize;
    let mut first: Option<(u32, u32)> = None;
    let mut stack: Vec<Node<'_>> = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            count += 1;
            if first.is_none() {
                let p = node.start_position();
                first = Some((
                    u32::try_from(p.row + 1).unwrap_or(u32::MAX),
                    u32::try_from(p.column + 1).unwrap_or(u32::MAX),
                ));
            }
            continue;
        }
        if node.has_error() {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.has_error() || child.is_error() || child.is_missing() {
                    stack.push(child);
                }
            }
        }
    }
    Some((count, first))
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), FcgError> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = target.with_file_name(format!(".{name}.fcg.edit.{pid}.{nanos}.{seq}"));
    let existing_perms = fs::metadata(target).ok().map(|m| m.permissions());

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let write_res = opts.open(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        if let Some(perms) = existing_perms {
            f.set_permissions(perms)?;
        }
        Ok(())
    });
    if let Err(err) = write_res.and_then(|()| fs::rename(&tmp, target)) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_repo(label: &str) -> tempfile::TempDir {
        let _ = label;
        tempfile::tempdir().expect("tempdir")
    }

    #[test]
    fn symbolic_edit_preview_apply_syntax_gate_and_stale_hash() {
        let dir = temp_repo("edit");
        let src = dir.path().join("src");
        fs::create_dir_all(&src).expect("mkdir");
        let file = src.join("math.rs");
        fs::write(
            &file,
            "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\npub fn sub(a: i32, b: i32) -> i32 {\n    a - b\n}\n",
        )
        .expect("write");

        let engine = Engine::open(dir.path()).expect("open");
        engine.sync().expect("sync");

        // 1. Preview does not touch disk.
        let preview = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/math.rs#add",
                op: SymbolEditOp::Replace,
                body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}"),
                expected_hash: None,
                force: false,
                apply: false,
            })
            .expect("preview");
        assert!(!preview.applied);
        assert!(preview.diff.contains("+    a.saturating_add(b)"));
        assert!(fs::read_to_string(&file).expect("read").contains("a + b"));

        // 2. Syntax gate blocks broken Rust body before touching disk.
        let bad = engine.edit_symbol(SymbolEditRequest {
            target: "src/math.rs#add",
            op: SymbolEditOp::Replace,
            body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a + (\n}"),
            expected_hash: Some(&preview.old_hash),
            force: false,
            apply: true,
        });
        assert!(bad.is_err());
        assert!(fs::read_to_string(&file).expect("read").contains("a + b"));

        // 3. Stale hash is rejected.
        let stale = engine.edit_symbol(SymbolEditRequest {
            target: "src/math.rs#add",
            op: SymbolEditOp::Replace,
            body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}"),
            expected_hash: Some("0000000000000000"),
            force: false,
            apply: true,
        });
        assert!(stale.is_err());

        // 4. Valid apply writes atomically and re-indexes.
        let applied = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/math.rs#add",
                op: SymbolEditOp::Replace,
                body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}"),
                expected_hash: Some(&preview.old_hash),
                force: false,
                apply: true,
            })
            .expect("apply");
        assert!(applied.applied);
        assert!(fs::read_to_string(&file)
            .expect("read")
            .contains("saturating_add"));

        // 5. InsertAfter + Delete roundtrip.
        let ins = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/math.rs#sub",
                op: SymbolEditOp::InsertAfter,
                body: Some("\npub fn mul(a: i32, b: i32) -> i32 {\n    a * b\n}"),
                expected_hash: None,
                force: false,
                apply: true,
            })
            .expect("insert");
        assert!(ins.applied);
        assert!(fs::read_to_string(&file).expect("read").contains("fn mul"));

        let del = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/math.rs#mul",
                op: SymbolEditOp::Delete,
                body: None,
                expected_hash: None,
                force: false,
                apply: true,
            })
            .expect("delete");
        assert!(del.applied);
        assert!(!fs::read_to_string(&file).expect("read").contains("fn mul"));
    }

    #[test]
    fn zig_html_css_extract_and_syntax_gate() {
        let dir = temp_repo("zig_html_css");
        let src = dir.path().join("src");
        fs::create_dir_all(&src).expect("mkdir");
        fs::write(
            src.join("math.zig"),
            "pub fn add(a: i32, b: i32) i32 {\n    return a + b;\n}\n",
        )
        .expect("write zig");
        fs::write(
            src.join("index.html"),
            "<!doctype html>\n<html><head><link href=\"./styles.css\" rel=\"stylesheet\"></head>\n<body><section id=\"hero\"><h1>Hi</h1></section></body></html>\n",
        )
        .expect("write html");
        fs::write(
            src.join("styles.css"),
            ":root {\n  --brand-accent: #10b981;\n}\n.primaryButton {\n  color: var(--brand-accent);\n}\n",
        )
        .expect("write css");

        let engine = Engine::open(dir.path()).expect("open");
        engine.sync().expect("sync");

        // Zig syntax gate blocks broken Zig code.
        let bad_zig = engine.edit_symbol(SymbolEditRequest {
            target: "src/math.zig#add",
            op: SymbolEditOp::Replace,
            body: Some("pub fn add(a: i32, b: i32) i32 {\n    return a + (;\n}"),
            expected_hash: None,
            force: false,
            apply: true,
        });
        assert!(bad_zig.is_err());

        // Valid Zig edit applies cleanly.
        let ok_zig = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/math.zig#add",
                op: SymbolEditOp::Replace,
                body: Some("pub fn add(a: i32, b: i32) i32 {\n    return a + b + 1;\n}"),
                expected_hash: None,
                force: false,
                apply: true,
            })
            .expect("zig edit");
        assert!(ok_zig.applied);

        // HTML `#hero` and CSS `primaryButton` symbols are indexed and preview-editable.
        let html_preview = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/index.html#hero",
                op: SymbolEditOp::Replace,
                body: Some("<body><section id=\"hero\"><h1>Hello</h1></section></body></html>"),
                expected_hash: None,
                force: false,
                apply: false,
            })
            .expect("html preview");
        assert!(html_preview.diff.contains("Hello"));

        let css_preview = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/styles.css#primaryButton",
                op: SymbolEditOp::Replace,
                body: Some(".primaryButton {\n  color: var(--brand-accent);\n  padding: 8px;\n}"),
                expected_hash: None,
                force: false,
                apply: false,
            })
            .expect("css preview");
        assert!(css_preview.diff.contains("padding: 8px;"));
    }

    #[test]
    fn safe_delete_blocks_referenced_symbol_and_batch_is_atomic() {
        let dir = temp_repo("safe_delete_batch");
        let src = dir.path().join("src");
        fs::create_dir_all(&src).expect("mkdir");
        fs::write(
            src.join("a.rs"),
            "pub fn helper(x: i32) -> i32 {\n    x + 1\n}\n\npub fn unused() -> i32 {\n    0\n}\n",
        )
        .expect("write a.rs");
        fs::write(
            src.join("b.rs"),
            "use crate::a::helper;\n\npub fn run() -> i32 {\n    helper(1)\n}\n",
        )
        .expect("write b.rs");

        let engine = Engine::open(dir.path()).expect("open");
        engine.sync().expect("sync");

        // 1. Safe delete rejects deleting `helper` because `run` calls it.
        let blocked = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/a.rs#helper",
                op: SymbolEditOp::Delete,
                body: None,
                expected_hash: None,
                force: false,
                apply: true,
            })
            .expect_err("expected safe-delete error");
        let msg = blocked.to_string();
        assert!(msg.contains("safe-delete blocked"), "msg={msg}");
        assert!(msg.contains("run"), "msg={msg}");

        // 2. `--force` overrides safe-delete on preview.
        let forced = engine
            .edit_symbol(SymbolEditRequest {
                target: "src/a.rs#helper",
                op: SymbolEditOp::Delete,
                body: None,
                expected_hash: None,
                force: true,
                apply: false,
            })
            .expect("forced preview");
        assert!(!forced.applied);

        // 3. Batch preflight failure on file B leaves file A completely untouched.
        let bad_batch = engine.edit_batch(BatchEditRequest {
            ops: vec![
                BatchEditOp {
                    target: "src/a.rs#unused".to_owned(),
                    op: SymbolEditOp::Replace,
                    body: Some("pub fn unused() -> i32 {\n    99\n}".to_owned()),
                    expected_hash: None,
                    force: false,
                },
                BatchEditOp {
                    target: "src/b.rs#run".to_owned(),
                    op: SymbolEditOp::Replace,
                    body: Some("pub fn run() -> i32 {\n    helper((\n}".to_owned()),
                    expected_hash: None,
                    force: false,
                },
            ],
            apply: true,
        });
        assert!(bad_batch.is_err());
        assert!(fs::read_to_string(src.join("a.rs"))
            .expect("read a")
            .contains("0"));

        // 4. Valid multi-op batch across both files applies atomically.
        let ok_batch = engine
            .edit_batch(BatchEditRequest {
                ops: vec![
                    BatchEditOp {
                        target: "src/a.rs#helper".to_owned(),
                        op: SymbolEditOp::Replace,
                        body: Some("pub fn helper(x: i32) -> i32 {\n    x + 2\n}".to_owned()),
                        expected_hash: None,
                        force: false,
                    },
                    BatchEditOp {
                        target: "src/a.rs#unused".to_owned(),
                        op: SymbolEditOp::Delete,
                        body: None,
                        expected_hash: None,
                        force: false,
                    },
                    BatchEditOp {
                        target: "src/b.rs#run".to_owned(),
                        op: SymbolEditOp::Replace,
                        body: Some("pub fn run() -> i32 {\n    helper(40)\n}".to_owned()),
                        expected_hash: None,
                        force: false,
                    },
                ],
                apply: true,
            })
            .expect("ok batch");
        assert!(ok_batch.applied);
        assert_eq!(ok_batch.total_ops, 3);
        assert_eq!(ok_batch.files.len(), 2);
        let a_after = fs::read_to_string(src.join("a.rs")).expect("read a");
        let b_after = fs::read_to_string(src.join("b.rs")).expect("read b");
        assert!(a_after.contains("x + 2"));
        assert!(!a_after.contains("fn unused"));
        assert!(b_after.contains("helper(40)"));
    }
}
