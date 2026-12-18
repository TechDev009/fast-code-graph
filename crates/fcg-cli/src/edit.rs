use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use fcg_core::edit::{
    BatchEditRequest, BatchEditResult, SymbolEditOp, SymbolEditRequest, SymbolEditResult,
    MAX_BATCH_JSON_BYTES,
};
use fcg_core::{Engine, FcgError};

#[derive(Debug, Subcommand)]
pub enum EditAction {
    /// Replace a symbol's entire AST span (`path#Symbol` or unique `Symbol`).
    Replace {
        /// Target symbol (`path#Symbol` or unique `Symbol`).
        target: String,
        /// Replacement source text (or use `--body-file` / `--stdin`).
        #[arg(long)]
        body: Option<String>,
        /// Read replacement source text from a file.
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Read replacement source text from stdin.
        #[arg(long)]
        stdin: bool,
        /// Optional blake3 file hash guard (rejects edit if file changed since read).
        #[arg(long)]
        expected_hash: Option<String>,
        /// Commit the edit atomically to disk (defaults to read-only diff preview).
        #[arg(long)]
        apply: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Insert source text immediately before a symbol (`path#Symbol` or unique `Symbol`).
    InsertBefore {
        target: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        expected_hash: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Insert source text immediately after a symbol (`path#Symbol` or unique `Symbol`).
    InsertAfter {
        target: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        expected_hash: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Delete a symbol's entire AST span (`path#Symbol` or unique `Symbol`).
    Delete {
        target: String,
        #[arg(long)]
        expected_hash: Option<String>,
        /// Override safe-delete check when incoming graph references exist.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        apply: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Apply a declarative JSON batch of symbolic edits atomically (`<file>` or `-` for stdin).
    Batch {
        /// Path to JSON batch request file, or `-` to read from stdin.
        file: String,
        /// Commit all validated edits atomically (defaults to read-only diff preview).
        #[arg(long)]
        apply: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

pub fn run_edit(action: EditAction, no_sync: bool) -> Result<(), FcgError> {
    match action {
        EditAction::Replace {
            target,
            body,
            body_file,
            stdin,
            expected_hash,
            apply,
            path,
            json,
        } => {
            let content = resolve_body(body, body_file.as_deref(), stdin)?;
            exec_edit(
                &path,
                no_sync,
                SymbolEditOp::Replace,
                &target,
                Some(content),
                expected_hash,
                false,
                apply,
                json,
            )
        }
        EditAction::InsertBefore {
            target,
            body,
            body_file,
            stdin,
            expected_hash,
            apply,
            path,
            json,
        } => {
            let content = resolve_body(body, body_file.as_deref(), stdin)?;
            exec_edit(
                &path,
                no_sync,
                SymbolEditOp::InsertBefore,
                &target,
                Some(content),
                expected_hash,
                false,
                apply,
                json,
            )
        }
        EditAction::InsertAfter {
            target,
            body,
            body_file,
            stdin,
            expected_hash,
            apply,
            path,
            json,
        } => {
            let content = resolve_body(body, body_file.as_deref(), stdin)?;
            exec_edit(
                &path,
                no_sync,
                SymbolEditOp::InsertAfter,
                &target,
                Some(content),
                expected_hash,
                false,
                apply,
                json,
            )
        }
        EditAction::Delete {
            target,
            expected_hash,
            force,
            apply,
            path,
            json,
        } => exec_edit(
            &path,
            no_sync,
            SymbolEditOp::Delete,
            &target,
            None,
            expected_hash,
            force,
            apply,
            json,
        ),
        EditAction::Batch {
            file,
            apply,
            path,
            json,
        } => exec_batch(&path, no_sync, &file, apply, json),
    }
}

fn read_bounded_utf8(path: Option<&Path>, max_bytes: u64, label: &str) -> Result<String, FcgError> {
    let mut buf = Vec::new();
    match path {
        Some(p) => fs::File::open(p)?
            .take(max_bytes + 1)
            .read_to_end(&mut buf)?,
        None => io::stdin()
            .lock()
            .take(max_bytes + 1)
            .read_to_end(&mut buf)?,
    };
    if buf.len() as u64 > max_bytes {
        return Err(FcgError::InvalidInput(format!(
            "{label} exceeds {max_bytes} bytes"
        )));
    }
    String::from_utf8(buf)
        .map_err(|_| FcgError::InvalidInput(format!("{label} is not valid UTF-8")))
}

fn resolve_body(
    body: Option<String>,
    body_file: Option<&Path>,
    read_stdin: bool,
) -> Result<String, FcgError> {
    const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;
    if let Some(b) = body {
        return Ok(b);
    }
    if let Some(path) = body_file {
        return read_bounded_utf8(Some(path), MAX_BODY_BYTES, "body file");
    }
    if read_stdin {
        return read_bounded_utf8(None, MAX_BODY_BYTES, "stdin body");
    }
    Err(FcgError::InvalidInput(
        "provide replacement text via --body, --body-file, or --stdin".into(),
    ))
}

// 1:1 mapping from CLI edit subcommand flags.
#[allow(clippy::too_many_arguments)]
fn exec_edit(
    repo: &Path,
    no_sync: bool,
    op: SymbolEditOp,
    target: &str,
    body: Option<String>,
    expected_hash: Option<String>,
    force: bool,
    apply: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let res = engine.edit_symbol(SymbolEditRequest {
        target,
        op,
        body: body.as_deref(),
        expected_hash: expected_hash.as_deref(),
        force,
        apply,
    })?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", format_edit_result(&res));
    }
    Ok(())
}

fn exec_batch(
    repo: &Path,
    no_sync: bool,
    file: &str,
    apply: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let raw = if file == "-" {
        read_bounded_utf8(None, MAX_BATCH_JSON_BYTES as u64, "batch stdin")?
    } else {
        read_bounded_utf8(
            Some(Path::new(file)),
            MAX_BATCH_JSON_BYTES as u64,
            "batch file",
        )?
    };
    let mut req: BatchEditRequest = serde_json::from_str(&raw)
        .map_err(|e| FcgError::InvalidInput(format!("invalid batch JSON: {e}")))?;
    if apply {
        req.apply = true;
    }
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let res = engine.edit_batch(req)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", format_batch_result(&res));
    }
    Ok(())
}

fn format_edit_result(res: &SymbolEditResult) -> String {
    let mode = if res.applied { "applied" } else { "preview" };
    let mut out = format!(
        "edit {} ({mode}): {}#{} (L{}-L{}, {} -> {})\n",
        res.op,
        res.path,
        res.symbol,
        res.line_start,
        res.line_end,
        &res.old_hash[..12.min(res.old_hash.len())],
        &res.new_hash[..12.min(res.new_hash.len())]
    );
    out.push_str(&res.diff);
    out
}

fn format_batch_result(res: &BatchEditResult) -> String {
    let mode = if res.applied { "applied" } else { "preview" };
    let mut out = format!(
        "edit batch ({mode}): {} op(s) across {} file(s)\n",
        res.total_ops,
        res.files.len()
    );
    for f in &res.files {
        out.push_str(&format!(
            "## {} ({} op(s), {} -> {})\n",
            f.path,
            f.ops_count,
            &f.old_hash[..12.min(f.old_hash.len())],
            &f.new_hash[..12.min(f.new_hash.len())]
        ));
        out.push_str(&f.diff);
    }
    out
}
