mod fs;
mod patch;
pub(crate) mod syntax;
mod validate;

use std::collections::{BTreeMap, HashSet};
use std::fs as std_fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ids::SymbolId;
use crate::ir::Lang;
use crate::{read_bounded_bytes, walker, Engine, FcgError};

use self::fs::write_file_atomic;
use self::patch::{apply_batch_file_edits, apply_line_span_edit};
use self::syntax::check_syntax_regression;
use self::validate::{
    check_expected_hash, check_non_overlapping_ops, check_safe_delete, collect_caller_files,
    resolve_edit_target, validate_op_body,
};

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

pub(crate) struct ResolvedTarget {
    pub(crate) rel_path: String,
    pub(crate) sym_name: String,
    pub(crate) sym_id: SymbolId,
    pub(crate) line_start: u32,
    pub(crate) line_end: u32,
}

struct StagedFileEdit {
    pub(crate) rel_path: String,
    canon_file: PathBuf,
    orig_bytes: Vec<u8>,
    patched_bytes: Vec<u8>,
    ops_count: usize,
    old_hash: String,
    new_hash: String,
    diff: String,
}

/// In-memory preview of a symbolic edit plus its 1-hop caller files for speculative LSP checks.
#[derive(Debug, Clone)]
pub struct StagedEditPreview {
    pub rel_path: String,
    pub proposed_text: String,
    pub caller_files: Vec<String>,
    pub result: SymbolEditResult,
}

/// In-memory preview of a multi-file batch edit plus deduplicated 1-hop caller files.
#[derive(Debug, Clone)]
pub struct StagedBatchPreview {
    pub files: Vec<(String, String)>,
    pub caller_files: Vec<String>,
    pub result: BatchEditResult,
}

impl Engine {
    /// Performs a tree-sitter symbolic edit (preview by default, atomic write when `req.apply`).
    pub fn edit_symbol(&self, req: SymbolEditRequest<'_>) -> Result<SymbolEditResult, FcgError> {
        let (canon_file, patched_bytes, preview) = self.stage_single_symbol_edit(&req)?;
        if req.apply {
            write_file_atomic(&canon_file, &patched_bytes)?;
            let _ = self.sync();
        }
        Ok(preview.result)
    }

    /// Computes a syntax-gated in-memory buffer and 1-hop caller file list without touching disk.
    pub fn preview_edit_buffer(
        &self,
        req: SymbolEditRequest<'_>,
    ) -> Result<StagedEditPreview, FcgError> {
        let mut preview_req = req;
        preview_req.apply = false;
        let (_, _, preview) = self.stage_single_symbol_edit(&preview_req)?;
        Ok(preview)
    }

    fn stage_single_symbol_edit(
        &self,
        req: &SymbolEditRequest<'_>,
    ) -> Result<(PathBuf, Vec<u8>, StagedEditPreview), FcgError> {
        let graph = self.load_graph()?;
        let target = resolve_edit_target(&graph, req.target)?;
        let body_text = validate_op_body(req.op, req.body)?;
        if req.op == SymbolEditOp::Delete && !req.force {
            check_safe_delete(&graph, target.sym_id, &target.rel_path, &target.sym_name)?;
        }

        let canon_root = std_fs::canonicalize(&self.paths.repo_root)?;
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
        let patched_bytes = patched_text.as_bytes().to_vec();
        self.check_patched_bounds_and_syntax(
            &target.rel_path,
            &target.sym_name,
            &orig_bytes,
            &patched_bytes,
        )?;

        let excluded = HashSet::from([target.rel_path.as_str()]);
        let caller_files = collect_caller_files(&graph, &[target.sym_id], &excluded);

        let new_hash = blake3::hash(&patched_bytes).to_hex().to_string();
        let result = SymbolEditResult {
            path: target.rel_path.clone(),
            symbol: target.sym_name,
            op: req.op.as_str().to_owned(),
            applied: req.apply,
            line_start: target.line_start,
            line_end: target.line_end,
            old_hash,
            new_hash,
            diff,
        };
        Ok((
            canon_file,
            patched_bytes,
            StagedEditPreview {
                rel_path: target.rel_path,
                proposed_text: patched_text,
                caller_files,
                result,
            },
        ))
    }

    /// Executes a declarative multi-file symbolic edit transaction with all-or-nothing
    /// preflight validation, syntax gating, safe-delete checks, and rollback on write failure.
    pub fn edit_batch(&self, req: BatchEditRequest) -> Result<BatchEditResult, FcgError> {
        let (staged, caller_files) = self.stage_batch_edits(&req)?;
        let _ = caller_files;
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
        Ok(build_batch_result(staged, req.apply, req.ops.len()))
    }

    /// Computes syntax-gated in-memory buffers and 1-hop caller files for a batch without touching disk.
    pub fn preview_batch_buffers(
        &self,
        mut req: BatchEditRequest,
    ) -> Result<StagedBatchPreview, FcgError> {
        req.apply = false;
        let (staged, caller_files) = self.stage_batch_edits(&req)?;
        let files: Vec<(String, String)> = staged
            .iter()
            .map(|s| {
                (
                    s.rel_path.clone(),
                    String::from_utf8_lossy(&s.patched_bytes).into_owned(),
                )
            })
            .collect();
        let result = build_batch_result(staged, false, req.ops.len());
        Ok(StagedBatchPreview {
            files,
            caller_files,
            result,
        })
    }

    fn stage_batch_edits(
        &self,
        req: &BatchEditRequest,
    ) -> Result<(Vec<StagedFileEdit>, Vec<String>), FcgError> {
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
        let mut edited_sym_ids: Vec<SymbolId> = Vec::with_capacity(req.ops.len());

        for item in &req.ops {
            let target = resolve_edit_target(&graph, &item.target)?;
            let body_text = validate_op_body(item.op, item.body.as_deref())?;
            if item.op == SymbolEditOp::Delete && !item.force {
                check_safe_delete(&graph, target.sym_id, &target.rel_path, &target.sym_name)?;
            }
            edited_sym_ids.push(target.sym_id);
            by_file
                .entry(target.rel_path.clone())
                .or_default()
                .push((target, item, body_text));
        }

        let edited_paths: HashSet<&str> = by_file.keys().map(String::as_str).collect();
        let caller_files = collect_caller_files(&graph, &edited_sym_ids, &edited_paths);

        let canon_root = std_fs::canonicalize(&self.paths.repo_root)?;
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
        Ok((staged, caller_files))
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
        let canon_file = std_fs::canonicalize(&abs)?;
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

fn build_batch_result(
    staged: Vec<StagedFileEdit>,
    applied: bool,
    total_ops: usize,
) -> BatchEditResult {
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
    BatchEditResult {
        applied,
        total_ops,
        files,
    }
}

#[cfg(test)]
mod tests;
