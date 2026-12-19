mod docker_ci;
mod graphql;
mod prisma;
mod proto;
mod sql;
mod terraform;

pub use docker_ci::{enrich_github_actions, extract_dockerfile};
pub use graphql::extract_graphql;
pub use prisma::extract_prisma;
pub use proto::extract_proto;
pub use sql::extract_sql;
pub use terraform::extract_terraform;

use std::borrow::Cow;
use std::collections::HashSet;

use crate::ir::{
    compact_signature, ParsedFile, RawCall, RawImport, RawSymbol, RawTypeRef, SymbolKind,
    SYM_FLAG_EXPORTED,
};

pub(crate) const MAX_SCHEMA_SYMBOLS: usize = 512;
pub(crate) const MAX_SCHEMA_CALLS: usize = 2048;
pub(crate) const MAX_SCHEMA_LINE_LEN: usize = 2048;

pub(crate) fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

pub(crate) fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

pub fn is_sql_path(rel_path: &str) -> bool {
    ends_with_ignore_ascii_case(rel_path, ".sql")
}

pub fn is_prisma_path(rel_path: &str) -> bool {
    ends_with_ignore_ascii_case(rel_path, ".prisma")
}

pub fn is_dockerfile_path(rel_path: &str) -> bool {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    file_name.eq_ignore_ascii_case("dockerfile")
        || file_name.eq_ignore_ascii_case("containerfile")
        || starts_with_ignore_ascii_case(file_name, "dockerfile.")
        || starts_with_ignore_ascii_case(file_name, "containerfile.")
        || ends_with_ignore_ascii_case(file_name, ".dockerfile")
        || ends_with_ignore_ascii_case(file_name, ".containerfile")
}

pub fn is_github_workflow_path(rel_path: &str) -> bool {
    let norm = rel_path.trim_start_matches("./");
    (norm.starts_with(".github/workflows/") || norm.contains("/.github/workflows/"))
        && (ends_with_ignore_ascii_case(norm, ".yml") || ends_with_ignore_ascii_case(norm, ".yaml"))
}

pub(crate) fn push_unique_call(
    calls: &mut Vec<RawCall>,
    seen: &mut HashSet<(Option<u32>, String)>,
    caller: Option<u32>,
    callee: String,
    line: u32,
) {
    if calls.len() >= MAX_SCHEMA_CALLS || callee.is_empty() {
        return;
    }
    if seen.insert((caller, callee.clone())) {
        calls.push(RawCall {
            caller_sym_idx: caller,
            receiver: None,
            callee,
            line,
        });
    }
}

pub(crate) fn push_unique_import(
    imports: &mut Vec<RawImport>,
    seen: &mut HashSet<String>,
    specifier: String,
    line: u32,
) {
    if imports.len() >= MAX_SCHEMA_CALLS || specifier.is_empty() {
        return;
    }
    if seen.insert(specifier.clone()) {
        imports.push(RawImport {
            specifier,
            names: Vec::new(),
            namespace: None,
            line,
            is_type_only: false,
        });
    }
}

pub(crate) fn push_exported_symbol(
    symbols: &mut Vec<RawSymbol>,
    name: String,
    kind: SymbolKind,
    line_no: u32,
    sig_src: &str,
    sig_cap: usize,
) -> Option<u32> {
    if symbols.len() >= MAX_SCHEMA_SYMBOLS {
        return None;
    }
    let sym_idx = u32::try_from(symbols.len()).unwrap_or(u32::MAX);
    symbols.push(RawSymbol {
        name,
        parent: None,
        kind,
        line_start: line_no,
        line_end: line_no,
        signature: compact_signature(sig_src, sig_cap),
        flags: SYM_FLAG_EXPORTED,
    });
    Some(sym_idx)
}

/// Strips `/* ... */` block comments (preserving state across lines) and single-line comments
/// starting with `line_comment` (e.g. `"--"` for SQL or `"//"` for Prisma).
pub(crate) fn strip_comments<'a>(
    line: &'a str,
    line_comment: &str,
    in_block: &mut bool,
) -> Cow<'a, str> {
    if !*in_block && !line.contains("/*") && !line.contains(line_comment) {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        if *in_block {
            if let Some(end) = rest.find("*/") {
                *in_block = false;
                rest = &rest[end + 2..];
                continue;
            }
            return Cow::Owned(out);
        }
        let blk_pos = rest.find("/*");
        let lc_pos = find_line_comment(rest, line_comment);
        match (blk_pos, lc_pos) {
            (Some(b), Some(l)) if b < l => {
                out.push_str(&rest[..b]);
                out.push(' ');
                *in_block = true;
                rest = &rest[b + 2..];
            }
            (Some(b), None) => {
                out.push_str(&rest[..b]);
                out.push(' ');
                *in_block = true;
                rest = &rest[b + 2..];
            }
            (_, Some(l)) => {
                out.push_str(&rest[..l]);
                return Cow::Owned(out);
            }
            (None, None) => {
                out.push_str(rest);
                break;
            }
        }
    }
    Cow::Owned(out)
}

pub(crate) fn find_line_comment(s: &str, marker: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(rel) = s[offset..].find(marker) {
        let pos = offset + rel;
        if marker == "//" && pos > 0 && s.as_bytes()[pos - 1] == b':' {
            offset = pos + marker.len();
            continue;
        }
        return Some(pos);
    }
    None
}

pub(crate) fn for_each_source_line(
    text: &str,
    line_comment: Option<&str>,
    mut f: impl FnMut(u32, &str, &str),
) {
    let mut in_block = false;
    for (idx, raw_line) in text.lines().enumerate() {
        if raw_line.len() > MAX_SCHEMA_LINE_LEN {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        if let Some(marker) = line_comment {
            let cleaned = strip_comments(raw_line, marker, &mut in_block);
            let trimmed = cleaned.trim();
            if !trimmed.is_empty() {
                f(line_no, raw_line, trimmed);
            }
        } else {
            let trimmed = raw_line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                f(line_no, raw_line, trimmed);
            }
        }
    }
}

/// Cleans a SQL identifier token (strips quotes/backticks/brackets, trailing punctuation, and
pub fn is_proto_path(rel_path: &str) -> bool {
    ends_with_ignore_ascii_case(rel_path, ".proto")
}

pub fn is_graphql_path(rel_path: &str) -> bool {
    ends_with_ignore_ascii_case(rel_path, ".graphql")
        || ends_with_ignore_ascii_case(rel_path, ".gql")
}

pub fn is_terraform_path(rel_path: &str) -> bool {
    ends_with_ignore_ascii_case(rel_path, ".tf")
}

pub(crate) fn push_type_and_call(
    parsed: &mut ParsedFile,
    seen_calls: &mut HashSet<(Option<u32>, String)>,
    source_sym: Option<u32>,
    target: String,
    is_implements: bool,
    line_no: u32,
) {
    if target.is_empty() {
        return;
    }
    push_unique_call(
        &mut parsed.calls,
        seen_calls,
        source_sym,
        target.clone(),
        line_no,
    );
    if parsed.type_refs.len() < MAX_SCHEMA_CALLS {
        parsed.type_refs.push(RawTypeRef {
            source_sym_idx: source_sym,
            target_name: target,
            is_implements,
            line: line_no,
        });
    }
}

pub(crate) fn push_schema_route(
    parsed: &mut ParsedFile,
    seen_calls: &mut HashSet<(Option<u32>, String)>,
    route_name: String,
    parent_name: &str,
    callee_name: String,
    line_no: u32,
    sig: &str,
) -> Option<u32> {
    let route_idx = push_exported_symbol(
        &mut parsed.symbols,
        route_name,
        SymbolKind::Route,
        line_no,
        sig,
        140,
    )?;
    if let Some(sym) = parsed.symbols.get_mut(route_idx as usize) {
        sym.parent = Some(parent_name.to_owned());
    }
    push_unique_call(
        &mut parsed.calls,
        seen_calls,
        Some(route_idx),
        callee_name,
        line_no,
    );
    Some(route_idx)
}

pub(crate) fn strip_hash_comment(line: &str) -> &str {
    let mut in_quote: Option<u8> = None;
    let mut escaped = false;
    for (idx, b) in line.bytes().enumerate() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => in_quote = Some(b),
            b'#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

pub(crate) fn advance_brace_block(
    trimmed: &str,
    line_no: u32,
    brace_depth: &mut usize,
    symbols: &mut [RawSymbol],
    active_sym_idx: Option<u32>,
) -> bool {
    let mut in_quote: Option<u8> = None;
    let mut escaped = false;
    let mut saw_close_brace = false;
    for b in trimmed.bytes() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => in_quote = Some(b),
            b'{' => *brace_depth = brace_depth.saturating_add(1),
            b'}' => {
                *brace_depth = brace_depth.saturating_sub(1);
                saw_close_brace = true;
            }
            _ => {}
        }
    }
    if let Some(sidx) = active_sym_idx {
        if let Some(sym) = symbols.get_mut(sidx as usize) {
            sym.line_end = line_no;
        }
        if *brace_depth == 0 && saw_close_brace {
            return true;
        }
    }
    false
}

pub(crate) fn clean_schema_ident(raw: &str) -> Option<String> {
    let ident: String = raw
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!ident.is_empty()).then_some(ident)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_extractor_parses_tables_and_foreign_keys() {
        let sql = b"-- schema\nCREATE TABLE IF NOT EXISTS users (id INT PRIMARY KEY);\nCREATE TABLE orders (id INT, user_id INT REFERENCES users(id));\n";
        let parsed = extract_sql(sql);
        let names: Vec<&str> = parsed.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"users"));
        assert!(names.contains(&"orders"));
        assert!(parsed.calls.iter().any(|c| c.callee == "users"));
    }

    #[test]
    fn prisma_extractor_parses_models_enums_and_relations() {
        let prisma = b"enum Role {\n  ADMIN\n  USER\n}\nmodel User {\n  id Int @id\n}\nmodel Post {\n  id Int @id\n  author User\n}\n";
        let parsed = extract_prisma(prisma);
        let names: Vec<&str> = parsed.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"Role"));
        assert!(names.contains(&"User"));
        assert!(names.contains(&"Post"));
        assert!(parsed.type_refs.iter().any(|r| r.target_name == "User"));
    }

    #[test]
    fn dockerfile_extractor_parses_multistage_builds() {
        let df = b"FROM rust:1.80 AS builder\nRUN cargo build\nFROM debian:bookworm-slim AS runtime\nCOPY --from=builder /app/fcg /usr/local/bin/fcg\n";
        let parsed = extract_dockerfile(df);
        let names: Vec<&str> = parsed.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"builder"));
        assert!(names.contains(&"runtime"));
        assert!(parsed.calls.iter().any(|c| c.callee == "builder"));
    }

    #[test]
    fn proto_graphql_and_terraform_extractors_extract_core_symbols() {
        let proto = b"syntax = \"proto3\";\nmessage Req { string id = 1; }\nmessage Res { string ok = 1; }\nservice Api { rpc Get (Req) returns (Res); }\n";
        let p = extract_proto(proto);
        assert!(p.symbols.iter().any(|s| s.name == "Api"));
        assert!(p.symbols.iter().any(|s| s.name == "Req"));

        let gql = b"type User {\n  id: ID!\n}\ntype Query {\n  user(id: ID!): User\n}\n";
        let g = extract_graphql(gql);
        assert!(g.symbols.iter().any(|s| s.name == "User"));
        assert!(g.symbols.iter().any(|s| s.kind == SymbolKind::Route));

        let tf =
            b"variable \"env\" {}\nresource \"aws_s3_bucket\" \"logs\" {\n  bucket = var.env\n}\n";
        let t = extract_terraform(tf);
        assert!(t.symbols.iter().any(|s| s.name == "var.env"));
        assert!(t.symbols.iter().any(|s| s.name == "aws_s3_bucket.logs"));
        assert!(t.calls.iter().any(|c| c.callee == "var.env"));
    }
}
