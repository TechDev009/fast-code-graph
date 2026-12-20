//! Structural AST pattern search & syntax-gated atomic codemods (`fcg query`).
//!
//! Supports metavariable templates (`$OBJ.query($SQL)`) and native Tree-sitter S-expression
//! queries, returning exact byte/line/col captures so CLI/LSP layers can evaluate `--where-type`
//! predicates before applying syntax-gated atomic rewrites.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use tree_sitter::{Node, Query, QueryCursor, StreamingIterator};

use crate::ast_scan::{parse_tree, scan_candidates, walk_ast};
use crate::budget::BudgetedWriter;
use crate::edit::syntax::check_syntax_regression;
use crate::ir::Lang;
use crate::threads::on_parse_threads;
use crate::{is_safe_rel_path, read_bounded_bytes, walker, Engine, FcgError};

const MAX_QUERY_HITS: usize = 256;
const MAX_HITS_PER_FILE: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaCapture {
    pub name: String,
    pub text: String,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryHit {
    pub file_path: String,
    pub line: u32,
    pub col: u32,
    pub start_byte: usize,
    pub end_byte: usize,
    pub matched_text: String,
    pub captures: Vec<MetaCapture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct QueryOptions {
    pub pattern: String,
    pub path_prefix: Option<String>,
    pub include_tests: bool,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryReport {
    pub pattern: String,
    pub files_scanned: usize,
    pub hits: Vec<QueryHit>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RewriteFileSummary {
    pub file_path: String,
    pub replacements: usize,
    pub applied: bool,
    pub preview: String,
}

/// Runs a structural AST pattern query across indexed files.
pub fn run_struct_query(engine: &Engine, opts: &QueryOptions) -> Result<QueryReport, FcgError> {
    let trimmed = opts.pattern.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(FcgError::InvalidInput(
            "query pattern must be 1..=2048 bytes".into(),
        ));
    }
    let _ = engine.ensure_fresh()?;
    let manifest = engine.manifest.load()?;
    let max_bytes = engine.config.index.max_file_size_bytes;
    let files_to_scan: Vec<String> = scan_candidates(
        engine,
        &manifest,
        opts.path_prefix.as_deref(),
        opts.include_tests,
    )?
    .into_iter()
    .map(|(p, _)| p)
    .collect();
    let files_scanned = files_to_scan.len();

    let is_sexpr = trimmed.starts_with('(') && trimmed.ends_with(')');
    let pat_tokens = if is_sexpr {
        Vec::new()
    } else {
        tokenize_pattern(trimmed)
    };
    if !is_sexpr && pat_tokens.is_empty() {
        return Err(FcgError::InvalidInput(
            "pattern produced zero tokens".into(),
        ));
    }

    let repo_root = &engine.paths.repo_root;
    let mut hits: Vec<QueryHit> = on_parse_threads(|| {
        files_to_scan
            .par_iter()
            .flat_map(|rel_path| {
                let Some(bytes) = read_bounded_bytes(&repo_root.join(rel_path), max_bytes) else {
                    return Vec::new();
                };
                let lang = Lang::from_rel_path(rel_path);
                if is_sexpr {
                    match_sexpr_file(rel_path, lang, &bytes, trimmed)
                } else {
                    match_metavar_file(rel_path, lang, &bytes, &pat_tokens)
                }
            })
            .collect()
    });

    hits.sort_by(|a, b| {
        a.file_path
            .cmp(&b.file_path)
            .then_with(|| a.start_byte.cmp(&b.start_byte))
    });

    let cap = opts.limit.clamp(1, MAX_QUERY_HITS);
    let truncated = hits.len() > cap;
    hits.truncate(cap);

    Ok(QueryReport {
        pattern: trimmed.to_owned(),
        files_scanned,
        hits,
        truncated,
    })
}

/// Applies (or previews when `apply == false`) a syntax-gated metavariable rewrite across `hits`.
pub fn apply_query_rewrite(
    engine: &Engine,
    hits: &[QueryHit],
    template: &str,
    apply: bool,
) -> Result<Vec<RewriteFileSummary>, FcgError> {
    if hits.is_empty() {
        return Ok(Vec::new());
    }
    let canon_root = fs::canonicalize(&engine.paths.repo_root)?;
    let max_bytes = engine.config.index.max_file_size_bytes;

    let mut by_file: BTreeMap<&str, Vec<&QueryHit>> = BTreeMap::new();
    for hit in hits {
        if !is_safe_rel_path(&hit.file_path) {
            return Err(FcgError::InvalidInput(format!(
                "unsafe path in rewrite: {}",
                hit.file_path
            )));
        }
        by_file.entry(hit.file_path.as_str()).or_default().push(hit);
    }

    let readable = walker::readable_paths_with_config(
        &engine.paths.repo_root,
        &engine.config,
        by_file.keys().copied(),
    )?;

    struct StagedRewrite {
        rel_path: String,
        canon_file: PathBuf,
        orig_bytes: Vec<u8>,
        new_bytes: Vec<u8>,
        replacements: usize,
        preview: String,
    }

    let mut staged: Vec<StagedRewrite> = Vec::with_capacity(by_file.len());
    for (rel_path, mut file_hits) in by_file {
        if !readable.contains(rel_path) {
            return Err(FcgError::InvalidInput(format!(
                "path is ignored or outside workspace: {rel_path}"
            )));
        }
        let canon_file = fs::canonicalize(engine.paths.repo_root.join(rel_path))?;
        if !canon_file.starts_with(&canon_root) {
            return Err(FcgError::InvalidInput(format!(
                "symlink escapes workspace root: {rel_path}"
            )));
        }
        let orig_bytes = read_bounded_bytes(&canon_file, max_bytes).ok_or_else(|| {
            FcgError::InvalidInput(format!("failed to read `{rel_path}` within size cap"))
        })?;
        let orig_text = String::from_utf8(orig_bytes.clone())
            .map_err(|_| FcgError::InvalidInput(format!("file `{rel_path}` is not UTF-8")))?;

        file_hits.sort_by_key(|h| h.start_byte);
        let mut non_overlapping: Vec<&QueryHit> = Vec::new();
        let mut last_end = 0usize;
        for h in file_hits {
            if h.start_byte >= last_end
                && h.end_byte <= orig_text.len()
                && h.start_byte < h.end_byte
            {
                non_overlapping.push(h);
                last_end = h.end_byte;
            }
        }
        if non_overlapping.is_empty() {
            continue;
        }

        let mut patched = String::with_capacity(orig_text.len());
        let mut preview_lines = Vec::new();
        let mut cursor = 0usize;
        for h in &non_overlapping {
            patched.push_str(&orig_text[cursor..h.start_byte]);
            let replacement = render_template(template, &h.captures);
            preview_lines.push(format!(
                "  L{}: `- {}` -> `+ {}`",
                h.line,
                h.matched_text.replace('\n', " "),
                replacement.replace('\n', " ")
            ));
            patched.push_str(&replacement);
            cursor = h.end_byte;
        }
        patched.push_str(&orig_text[cursor..]);
        let new_bytes = patched.into_bytes();

        if new_bytes.len() as u64 > max_bytes {
            return Err(FcgError::InvalidInput(format!(
                "rewritten `{rel_path}` exceeds max_file_size_bytes"
            )));
        }
        let lang = Lang::from_rel_path(rel_path);
        if let Some((old_errs, new_errs, first_err)) =
            check_syntax_regression(lang, &orig_bytes, &new_bytes)
        {
            if new_errs > old_errs {
                let loc = first_err
                    .map(|(l, c)| format!(" at L{l}:{c}"))
                    .unwrap_or_default();
                return Err(FcgError::InvalidInput(format!(
                    "syntax gate rejected rewrite of `{rel_path}`: {} new syntax error(s){loc}",
                    new_errs - old_errs
                )));
            }
        }

        staged.push(StagedRewrite {
            rel_path: rel_path.to_owned(),
            canon_file,
            orig_bytes,
            new_bytes,
            replacements: non_overlapping.len(),
            preview: preview_lines.join("\n"),
        });
    }

    if apply {
        let mut written: Vec<usize> = Vec::with_capacity(staged.len());
        for (idx, item) in staged.iter().enumerate() {
            if let Err(err) = crate::cas::write_atomic_bytes(&item.canon_file, &item.new_bytes) {
                for prev_idx in written.into_iter().rev() {
                    let prev = &staged[prev_idx];
                    let _ = crate::cas::write_atomic_bytes(&prev.canon_file, &prev.orig_bytes);
                }
                return Err(err);
            }
            written.push(idx);
        }
        let _ = engine.sync();
    }

    Ok(staged
        .into_iter()
        .map(|s| RewriteFileSummary {
            file_path: s.rel_path,
            replacements: s.replacements,
            applied: apply,
            preview: s.preview,
        })
        .collect())
}

#[derive(Debug, Clone)]
enum PatToken {
    Meta(String),
    Literal(String),
}

fn tokenize_pattern(pattern: &str) -> Vec<PatToken> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1].is_ascii_uppercase() {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_uppercase() || chars[i].is_ascii_digit() || chars[i] == '_')
            {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            tokens.push(PatToken::Meta(name));
            continue;
        }
        if chars[i].is_ascii_alphanumeric() || chars[i] == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let lit: String = chars[start..i].iter().collect();
            tokens.push(PatToken::Literal(lit));
            continue;
        }
        // Group `::` or `->` as single tokens, otherwise single punctuation char.
        if i + 1 < chars.len()
            && matches!(
                (chars[i], chars[i + 1]),
                (':', ':') | ('-', '>') | ('=', '>')
            )
        {
            tokens.push(PatToken::Literal(format!("{}{}", chars[i], chars[i + 1])));
            i += 2;
        } else {
            tokens.push(PatToken::Literal(chars[i].to_string()));
            i += 1;
        }
    }
    tokens
}

fn match_metavar_file(
    rel_path: &str,
    lang: Lang,
    bytes: &[u8],
    pat_tokens: &[PatToken],
) -> Vec<QueryHit> {
    let Some((_, tree)) = parse_tree(lang, bytes) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    walk_ast(tree.root_node(), |node| {
        if out.len() >= MAX_HITS_PER_FILE {
            return false;
        }
        if is_query_candidate_node(node.kind()) {
            if let Some(captures) = match_node_tokens(node, bytes, pat_tokens) {
                out.push(query_hit(rel_path, node, bytes, captures));
                return false;
            }
        }
        true
    });
    out
}

fn query_hit(rel_path: &str, node: Node<'_>, bytes: &[u8], captures: Vec<MetaCapture>) -> QueryHit {
    let pos = node.start_position();
    QueryHit {
        file_path: rel_path.to_owned(),
        line: u32::try_from(pos.row + 1).unwrap_or(1),
        col: u32::try_from(pos.column + 1).unwrap_or(1),
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        matched_text: node.utf8_text(bytes).unwrap_or("").to_owned(),
        captures,
        lsp_type: None,
    }
}

fn is_query_candidate_node(kind: &str) -> bool {
    matches!(
        kind,
        "call_expression"
            | "call"
            | "method_invocation"
            | "macro_invocation"
            | "member_expression"
            | "field_expression"
            | "attribute"
    )
}

fn match_node_tokens(root: Node<'_>, bytes: &[u8], pat: &[PatToken]) -> Option<Vec<MetaCapture>> {
    // Collect leaf tokens (text, line, col) within this candidate expression.
    let mut leaves: Vec<(&str, u32, u32)> = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.child_count() == 0 {
            let txt = n.utf8_text(bytes).unwrap_or("").trim();
            if !txt.is_empty() {
                let p = n.start_position();
                leaves.push((
                    txt,
                    u32::try_from(p.row + 1).unwrap_or(1),
                    u32::try_from(p.column + 1).unwrap_or(1),
                ));
            }
            continue;
        }
        let mut cursor = n.walk();
        let mut children: Vec<Node<'_>> = n.children(&mut cursor).collect();
        children.reverse();
        for c in children {
            stack.push(c);
        }
    }

    if leaves.len() != pat.len() {
        return None;
    }

    let mut bound: HashMap<&str, &str> = HashMap::new();
    let mut captures = Vec::new();
    for (pt, &(txt, line, col)) in pat.iter().zip(&leaves) {
        match pt {
            PatToken::Literal(lit) => {
                if txt != lit {
                    return None;
                }
            }
            PatToken::Meta(name) => {
                if let Some(&prev) = bound.get(name.as_str()) {
                    if prev != txt {
                        return None;
                    }
                } else {
                    bound.insert(name.as_str(), txt);
                    captures.push(MetaCapture {
                        name: name.clone(),
                        text: txt.to_owned(),
                        line,
                        col,
                    });
                }
            }
        }
    }
    Some(captures)
}

fn match_sexpr_file(rel_path: &str, lang: Lang, bytes: &[u8], sexpr: &str) -> Vec<QueryHit> {
    let Some((ts_lang, tree)) = parse_tree(lang, bytes) else {
        return Vec::new();
    };
    let Ok(query) = Query::new(&ts_lang, sexpr) else {
        return Vec::new();
    };
    let capture_names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(&query, tree.root_node(), bytes);
    let mut out = Vec::new();
    while let Some(m) = matches.next() {
        if out.len() >= MAX_HITS_PER_FILE {
            break;
        }
        let Some(first) = m.captures().first() else {
            continue;
        };
        let node = first.node;
        let captures = m
            .captures()
            .iter()
            .map(|c| {
                let p = c.node.start_position();
                let name = capture_names
                    .get(c.index as usize)
                    .copied()
                    .unwrap_or("match");
                MetaCapture {
                    name: format!("${}", name.to_ascii_uppercase()),
                    text: c.node.utf8_text(bytes).unwrap_or("").to_owned(),
                    line: u32::try_from(p.row + 1).unwrap_or(1),
                    col: u32::try_from(p.column + 1).unwrap_or(1),
                }
            })
            .collect();
        out.push(query_hit(rel_path, node, bytes, captures));
    }
    out
}

fn render_template(template: &str, captures: &[MetaCapture]) -> String {
    let mut out = template.to_owned();
    // Replace longer metavariable names first so `$SQL_ID` isn't clobbered by `$SQL`.
    let mut sorted: Vec<&MetaCapture> = captures.iter().collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.name.len()));
    for cap in sorted {
        out = out.replace(&cap.name, &cap.text);
    }
    out
}

/// Formats a [`QueryReport`] into a compact, token-budgeted CLI output.
pub fn format_query(report: &QueryReport, max_tokens: usize) -> String {
    let header = format!(
        "# fcg_query pattern=`{}` files_scanned={} hits={} truncated={}",
        report.pattern,
        report.files_scanned,
        report.hits.len(),
        report.truncated
    );
    let mut w = BudgetedWriter::new(&header, max_tokens);
    if report.hits.is_empty() {
        let _ = w.push_line("  (no matches)");
        return w.finish(None);
    }
    for hit in &report.hits {
        let ty = hit
            .lsp_type
            .as_deref()
            .map(|t| format!(" [{t}]"))
            .unwrap_or_default();
        let line = format!(
            "  {}:{}:{} | {}{ty}",
            hit.file_path,
            hit.line,
            hit.col,
            hit.matched_text.replace('\n', " ")
        );
        if !w.push_line(&line) {
            return w.finish(Some("narrow with --path-prefix or raise --max-tokens"));
        }
    }
    w.finish(None)
}
