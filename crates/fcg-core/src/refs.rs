//! Syntax-aware field, property, and member reference finder (`fcg refs` / `fcg_find kind=refs`).
//!
//! Uses the existing trigram index for O(1) candidate file narrowing, then runs a
//! single-pass comment- and string-literal-aware scanner to classify every occurrence
//! as a `Write`, `Read`, or `Decl` with zero index-format bloat.

use rayon::prelude::*;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::budget::BudgetedWriter;
use crate::graph::CodeGraph;
use crate::ids::FileId;
use crate::ir::SymbolKind;
use crate::{read_confined_text, walker, Engine, FcgError, ScanBudget};

/// Hard cap on candidate files scanned per reference query.
const MAX_REF_SCAN_FILES: usize = 1_500;
/// Hard cap on total source bytes scanned per reference query (16 MiB).
const MAX_REF_SCAN_BYTES: usize = 16 * 1024 * 1024;
/// Hard cap on collected hits before returning.
const MAX_REF_HITS: usize = 500;
/// Maximum display characters per trimmed source line snippet.
const MAX_SNIPPET_CHARS: usize = 140;
/// Maximum dot/colon-separated segments accepted in a reference target.
const MAX_TARGET_SEGMENTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefAccessKind {
    Write,
    Read,
    Decl,
}

impl RefAccessKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Read => "read",
            Self::Decl => "decl",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefAccessFilter {
    All,
    Write,
    Read,
    Decl,
}

impl RefAccessFilter {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "write" | "writes" | "w" => Self::Write,
            "read" | "reads" | "r" => Self::Read,
            "decl" | "decls" | "declaration" | "d" => Self::Decl,
            _ => Self::All,
        }
    }

    fn matches(self, kind: RefAccessKind) -> bool {
        match self {
            Self::All => true,
            Self::Write => kind == RefAccessKind::Write,
            Self::Read => kind == RefAccessKind::Read,
            Self::Decl => kind == RefAccessKind::Decl,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefHit {
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub access: RefAccessKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<String>,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefReport {
    pub target: String,
    pub total: usize,
    pub writes: usize,
    pub reads: usize,
    pub decls: usize,
    pub truncated: bool,
    pub hits: Vec<RefHit>,
}

/// Find syntax-aware read/write/declaration references for a field, property, or member expression.
pub fn find_references(
    engine: &Engine,
    target: &str,
    path_prefix: Option<&str>,
    access_filter: RefAccessFilter,
    limit: usize,
) -> Result<RefReport, FcgError> {
    let trimmed = target.trim();
    let effective_limit = limit.clamp(1, MAX_REF_HITS);
    if trimmed.is_empty() {
        return Ok(RefReport {
            target: String::new(),
            total: 0,
            writes: 0,
            reads: 0,
            decls: 0,
            truncated: false,
            hits: Vec::new(),
        });
    }

    let segments = split_member_segments(trimmed);
    if segments.is_empty() {
        return Ok(RefReport {
            target: trimmed.to_owned(),
            total: 0,
            writes: 0,
            reads: 0,
            decls: 0,
            truncated: false,
            hits: Vec::new(),
        });
    }

    let graph = engine.load_graph()?;
    let trigram_idx = engine.load_trigrams()?;
    let mut intersected: Option<HashSet<FileId>> = None;
    for &seg in &segments {
        if seg.len() < 3 {
            continue;
        }
        if let Some(cands) = trigram_idx.query_candidates(seg) {
            let cand_set: HashSet<FileId> = cands.into_iter().collect();
            intersected = Some(match intersected {
                Some(prev) => prev.intersection(&cand_set).copied().collect(),
                None => cand_set,
            });
        }
    }
    let candidate_files: Vec<(FileId, &str)> = match intersected {
        Some(fids) => {
            let mut list: Vec<(FileId, &str)> = fids
                .into_iter()
                .filter_map(|fid| graph.file_path(fid).map(|p| (fid, p)))
                .filter(|(_, p)| path_matches_prefix(p, path_prefix))
                .collect();
            list.sort_by(|a, b| a.1.cmp(b.1));
            list
        }
        None => graph
            .files_iter()
            .filter(|(_, p)| path_matches_prefix(p, path_prefix))
            .collect(),
    };
    let mut truncated = candidate_files.len() > MAX_REF_SCAN_FILES;
    let scan_files: Vec<(FileId, &str)> = candidate_files
        .into_iter()
        .take(MAX_REF_SCAN_FILES)
        .collect();
    let readable = walker::readable_paths_with_config(
        &engine.paths.repo_root,
        &engine.config,
        scan_files.iter().map(|(_, p)| *p),
    )?;

    let budget = ScanBudget::new(MAX_REF_SCAN_BYTES, MAX_REF_HITS, false);
    let repo_root = &engine.paths.repo_root;
    let max_file_bytes = engine.config.index.max_file_size_bytes;

    let per_file_hits: Vec<Vec<RefHit>> = scan_files
        .par_iter()
        .filter_map(|&(fid, path)| {
            if budget.exhausted() || !readable.contains(path) {
                return None;
            }
            let content = read_confined_text(&readable, repo_root, path, max_file_bytes)?;
            budget.record_bytes(content.len());

            let raw_hits = scan_file_references(&content, &segments, uses_hash_comments(path));
            if raw_hits.is_empty() {
                return None;
            }
            let mut local = Vec::new();
            for (line_no, col_no, access, snippet) in raw_hits {
                if !access_filter.matches(access) {
                    continue;
                }
                if !budget.claim_hit() {
                    break;
                }
                let enclosing = find_enclosing_symbol(&graph, fid, line_no);
                local.push(RefHit {
                    path: path.to_owned(),
                    line: line_no,
                    column: col_no,
                    access,
                    enclosing,
                    snippet,
                });
            }
            (!local.is_empty()).then_some(local)
        })
        .collect();

    if budget.was_capped() {
        truncated = true;
    }

    let mut hits: Vec<RefHit> = Vec::new();
    let mut seen: HashSet<(String, u32, u32)> = HashSet::new();
    let mut writes = 0usize;
    let mut reads = 0usize;
    let mut decls = 0usize;
    for batch in per_file_hits {
        for hit in batch {
            if !seen.insert((hit.path.clone(), hit.line, hit.column)) {
                continue;
            }
            match hit.access {
                RefAccessKind::Write => writes += 1,
                RefAccessKind::Read => reads += 1,
                RefAccessKind::Decl => decls += 1,
            }
            hits.push(hit);
            if hits.len() >= MAX_REF_HITS {
                truncated = true;
                break;
            }
        }
    }

    // Order writes first, then decls, then reads; deterministic path + line tie-break.
    hits.sort_by(|a, b| {
        access_rank(a.access)
            .cmp(&access_rank(b.access))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.column.cmp(&b.column))
    });

    let total = hits.len();
    if hits.len() > effective_limit {
        hits.truncate(effective_limit);
        truncated = true;
    }

    Ok(RefReport {
        target: trimmed.to_owned(),
        total,
        writes,
        reads,
        decls,
        truncated,
        hits,
    })
}

/// Format reference hits into a compact, token-efficient table with a hard token budget.
pub fn format_references(report: &RefReport, max_tokens: usize) -> String {
    let header = format!(
        "# fcg_refs target={} total={} (writes={} reads={} decls={})",
        report.target, report.total, report.writes, report.reads, report.decls
    );
    let mut w = BudgetedWriter::new(&header, max_tokens);
    // Group rows by file path to avoid repeating long path prefixes on every hit.
    let mut by_file: Vec<(&str, Vec<&RefHit>)> = Vec::new();
    for hit in &report.hits {
        if let Some((_, list)) = by_file.iter_mut().find(|(p, _)| *p == hit.path.as_str()) {
            list.push(hit);
        } else {
            by_file.push((hit.path.as_str(), vec![hit]));
        }
    }
    'outer: for (path, file_hits) in by_file {
        if !w.push_line(&format!("## {path}")) {
            break;
        }
        for hit in file_hits {
            let row = match &hit.enclosing {
                Some(sym) => format!(
                    "  :{} [{}] (in {}) {}",
                    hit.line,
                    hit.access.as_str(),
                    sym,
                    hit.snippet
                ),
                None => format!("  :{} [{}] {}", hit.line, hit.access.as_str(), hit.snippet),
            };
            if !w.push_line(&row) {
                break 'outer;
            }
        }
    }
    let extra = if report.truncated || w.omitted() > 0 {
        Some("narrow with --prefix or --access write|read|decl")
    } else {
        None
    };
    w.finish(extra)
}

fn access_rank(kind: RefAccessKind) -> u8 {
    match kind {
        RefAccessKind::Write => 0,
        RefAccessKind::Decl => 1,
        RefAccessKind::Read => 2,
    }
}

fn path_matches_prefix(path: &str, prefix: Option<&str>) -> bool {
    match prefix {
        Some(p) if !p.is_empty() => path.starts_with(p.trim_start_matches("./")),
        _ => true,
    }
}

fn split_member_segments(target: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = target.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && !is_ident_char(bytes[i]) {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && is_ident_char(bytes[i]) {
            i += 1;
        }
        if i > start {
            out.push(&target[start..i]);
            if out.len() >= MAX_TARGET_SEGMENTS {
                break;
            }
        }
    }
    out
}

fn uses_hash_comments(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".py")
        || lower.ends_with(".pyi")
        || lower.ends_with(".rb")
        || lower.ends_with(".sh")
        || lower.ends_with(".bash")
        || lower.ends_with(".zsh")
        || lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".toml")
        || lower.ends_with(".tf")
        || lower.ends_with(".hcl")
}

pub(crate) fn find_enclosing_symbol_id(
    graph: &CodeGraph,
    file_id: FileId,
    line: u32,
) -> Option<crate::ids::SymbolId> {
    let mut best: Option<(u32, crate::ids::SymbolId)> = None;
    for sym_id in graph.file_symbol_ids(file_id) {
        let Some(sym) = graph.symbol(sym_id) else {
            continue;
        };
        if matches!(sym.kind, SymbolKind::File | SymbolKind::Route) {
            continue;
        }
        if sym.line_start <= line && line <= sym.line_end {
            let span = sym.line_end.saturating_sub(sym.line_start);
            if best.is_none_or(|(best_span, _)| span < best_span) {
                best = Some((span, sym_id));
            }
        }
    }
    best.map(|(_, id)| id)
}

pub(crate) fn find_enclosing_symbol(
    graph: &CodeGraph,
    file_id: FileId,
    line: u32,
) -> Option<String> {
    let sid = find_enclosing_symbol_id(graph, file_id, line)?;
    graph.symbol(sid).map(|s| s.name.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LexState {
    Code,
    LineComment,
    BlockComment,
    SingleQuote,
    DoubleQuote,
    Backtick,
}

/// Single-pass scanner that skips comments and string literals, matches exact identifier
/// chains (supporting `.`, `?.`, `!.`, `::`, `->`), and classifies each site.
fn scan_file_references(
    content: &str,
    segments: &[&str],
    hash_comments: bool,
) -> Vec<(u32, u32, RefAccessKind, String)> {
    let bytes = content.as_bytes();
    let Some(&first_seg) = segments.first() else {
        return Vec::new();
    };
    let first_bytes = first_seg.as_bytes();
    let mut state = LexState::Code;
    let mut line_no = 1u32;
    let mut line_start = 0usize;
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            if state == LexState::LineComment {
                state = LexState::Code;
            }
            line_no = line_no.saturating_add(1);
            line_start = i + 1;
            i += 1;
            continue;
        }

        match state {
            LexState::LineComment => {
                i += 1;
            }
            LexState::BlockComment => {
                if b == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    state = LexState::Code;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            LexState::SingleQuote => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'\'' {
                    state = LexState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            LexState::DoubleQuote => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'"' {
                    state = LexState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            LexState::Backtick => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'`' {
                    state = LexState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            LexState::Code => {
                if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                    state = LexState::LineComment;
                    i += 2;
                    continue;
                }
                if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    state = LexState::BlockComment;
                    i += 2;
                    continue;
                }
                if hash_comments && b == b'#' {
                    state = LexState::LineComment;
                    i += 1;
                    continue;
                }
                if b == b'"' {
                    state = LexState::DoubleQuote;
                    i += 1;
                    continue;
                }
                if b == b'\'' {
                    // In Rust, `'a` lifetimes start with `'` followed by an identifier without a closing `'`.
                    let is_rust_lifetime = bytes.get(i + 1).is_some_and(|c| is_ident_start(*c))
                        && bytes.get(i + 2) != Some(&b'\'');
                    if !is_rust_lifetime {
                        state = LexState::SingleQuote;
                    }
                    i += 1;
                    continue;
                }
                if b == b'`' {
                    state = LexState::Backtick;
                    i += 1;
                    continue;
                }

                if b == first_bytes[0]
                    && (i == 0 || !is_ident_char(bytes[i - 1]))
                    && bytes[i..].starts_with(first_bytes)
                {
                    let seg_end = i + first_bytes.len();
                    if seg_end == bytes.len() || !is_ident_char(bytes[seg_end]) {
                        if let Some(match_end) =
                            match_remaining_segments(bytes, seg_end, &segments[1..])
                        {
                            let line_end = bytes[line_start..]
                                .iter()
                                .position(|&c| c == b'\n')
                                .map_or(bytes.len(), |off| line_start + off);
                            let line_str = content[line_start..line_end].trim_end_matches('\r');
                            let rel_start = i.saturating_sub(line_start);
                            let rel_end = match_end.min(line_end).saturating_sub(line_start);
                            let access =
                                classify_access(line_str, rel_start, rel_end, segments.len() > 1);
                            let col_no = u32::try_from(rel_start + 1).unwrap_or(u32::MAX);
                            out.push((line_no, col_no, access, truncate_snippet(line_str)));
                            i = match_end;
                            continue;
                        }
                    }
                }
                i += 1;
            }
        }
    }
    out
}

/// Match `.seg`, `?.seg`, `!.seg`, `::seg`, or `->seg` for all remaining segments.
fn match_remaining_segments(bytes: &[u8], mut pos: usize, rest: &[&str]) -> Option<usize> {
    for seg in rest {
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'.') {
            pos += 1;
        } else if matches!(
            (bytes.get(pos), bytes.get(pos + 1)),
            (Some(b'?'), Some(b'.'))
                | (Some(b'!'), Some(b'.'))
                | (Some(b':'), Some(b':'))
                | (Some(b'-'), Some(b'>'))
        ) {
            pos += 2;
        } else {
            return None;
        }
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
            pos += 1;
        }
        let seg_bytes = seg.as_bytes();
        if !bytes[pos..].starts_with(seg_bytes) {
            return None;
        }
        pos += seg_bytes.len();
        if pos < bytes.len() && is_ident_char(bytes[pos]) {
            return None;
        }
    }
    Some(pos)
}

fn classify_access(line: &str, start: usize, end: usize, is_qualified: bool) -> RefAccessKind {
    let before = line.get(..start).unwrap_or("").trim_end();
    let after = line.get(end..).unwrap_or("").trim_start();

    // 1. Check write operators immediately following the reference.
    if is_write_suffix(after) || is_write_prefix(before) {
        return RefAccessKind::Write;
    }

    // 2. Check field / property / accessor declarations (only for unqualified or `this`-free decls).
    if !is_qualified && !has_receiver_before(before) && is_property_declaration(before, after) {
        return RefAccessKind::Decl;
    }

    RefAccessKind::Read
}

fn is_write_prefix(before: &str) -> bool {
    if before.ends_with("++") || before.ends_with("--") {
        return true;
    }
    if before.ends_with("delete")
        && before
            .as_bytes()
            .get(before.len().saturating_sub(7))
            .is_none_or(|c| !is_ident_char(*c))
    {
        return true;
    }
    if before.ends_with("&mut") {
        return true;
    }
    false
}

fn is_write_suffix(after: &str) -> bool {
    // Allow TS non-null assertion `foo.bar! = 1` before assignment.
    let s = after
        .strip_prefix('!')
        .filter(|rest| !rest.starts_with('='))
        .map_or(after, str::trim_start);

    if s.starts_with("++") || s.starts_with("--") {
        return true;
    }
    // Single `=` assignment, excluding `==`, `===`, `=>`.
    if let Some(rest) = s.strip_prefix('=') {
        return !rest.starts_with('=') && !rest.starts_with('>');
    }
    // Compound assignments.
    const COMPOUND: &[&str] = &[
        "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ">>>=", "??=", "&&=", "||=",
        ":=",
    ];
    COMPOUND.iter().any(|op| s.starts_with(op))
}

fn has_receiver_before(before: &str) -> bool {
    before.ends_with('.') || before.ends_with("::") || before.ends_with("->")
}

fn is_property_declaration(before: &str, after: &str) -> bool {
    let last_word = before
        .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    const DECL_KEYWORDS: &[&str] = &[
        "get",
        "set",
        "readonly",
        "public",
        "private",
        "protected",
        "static",
        "pub",
        "var",
        "let",
        "const",
        "val",
        "field",
        "property",
    ];
    if DECL_KEYWORDS.contains(&last_word) {
        return true;
    }
    // Bare `prop: Type` or `prop?: Type` or `prop!: Type` at the start of a line (interface/struct/class field).
    if before.is_empty()
        && (after.starts_with(':') || after.starts_with("?:") || after.starts_with("!:"))
        && !after.starts_with("::")
    {
        return true;
    }
    false
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn truncate_snippet(line: &str) -> String {
    let cleaned: String = line
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if cleaned.chars().count() <= MAX_SNIPPET_CHARS {
        return cleaned;
    }
    let mut out: String = cleaned.chars().take(MAX_SNIPPET_CHARS).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_reads_writes_decls_and_skips_comments_strings() {
        let src = r#"
class Source {
  readonly asyncScope?: Scope;
  get asyncScope() { return this._scope; }
}
// source.asyncScope = ignoredInComment;
const msg = "source.asyncScope = ignoredInString";
function handle(source: Source) {
  source.asyncScope = createScope();
  if (source?.asyncScope && source.asyncScope === expected) {
    source.asyncScope.run();
  }
  delete source.asyncScope;
}
"#;
        let segs = split_member_segments("source.asyncScope");
        let hits = scan_file_references(src, &segs, false);
        assert_eq!(hits.len(), 5, "expected 5 code hits, got: {hits:?}");
        assert_eq!(hits[0].2, RefAccessKind::Write); // source.asyncScope = createScope()
        assert_eq!(hits[1].2, RefAccessKind::Read); // source?.asyncScope
        assert_eq!(hits[2].2, RefAccessKind::Read); // source.asyncScope === expected
        assert_eq!(hits[3].2, RefAccessKind::Read); // source.asyncScope.run()
        assert_eq!(hits[4].2, RefAccessKind::Write); // delete source.asyncScope

        let bare = split_member_segments("asyncScope");
        let bare_hits = scan_file_references(src, &bare, false);
        assert!(bare_hits.iter().any(|h| h.2 == RefAccessKind::Decl));
        assert!(bare_hits.iter().any(|h| h.2 == RefAccessKind::Write));
        assert!(bare_hits.iter().any(|h| h.2 == RefAccessKind::Read));
    }
}
