use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use fcg_core::edit::{SymbolEditOp, SymbolEditRequest, SymbolEditResult};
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
                apply,
                json,
            )
        }
        EditAction::Delete {
            target,
            expected_hash,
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
            apply,
            json,
        ),
    }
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
        let mut buf = Vec::new();
        fs::File::open(path)?
            .take(MAX_BODY_BYTES + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_BODY_BYTES {
            return Err(FcgError::InvalidInput(format!(
                "body file exceeds {MAX_BODY_BYTES} bytes"
            )));
        }
        return String::from_utf8(buf)
            .map_err(|_| FcgError::InvalidInput("body file is not valid UTF-8".into()));
    }
    if read_stdin {
        let mut buf = Vec::new();
        io::stdin()
            .lock()
            .take(MAX_BODY_BYTES + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_BODY_BYTES {
            return Err(FcgError::InvalidInput(format!(
                "stdin body exceeds {MAX_BODY_BYTES} bytes"
            )));
        }
        return String::from_utf8(buf)
            .map_err(|_| FcgError::InvalidInput("stdin body is not valid UTF-8".into()));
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
    apply: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let res = engine.edit_symbol(SymbolEditRequest {
        target,
        op,
        body: body.as_deref(),
        expected_hash: expected_hash.as_deref(),
        apply,
    })?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", format_edit_result(&res));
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
