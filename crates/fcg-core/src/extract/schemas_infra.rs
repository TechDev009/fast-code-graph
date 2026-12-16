use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawSymbol, RawTypeRef, SymbolKind,
    SYM_FLAG_EXPORTED,
};

const MAX_SCHEMA_SYMBOLS: usize = 512;
const MAX_SCHEMA_CALLS: usize = 2048;
const MAX_SCHEMA_LINE_LEN: usize = 2048;

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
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

fn push_unique_call(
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

fn push_unique_import(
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

fn push_exported_symbol(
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
fn strip_comments<'a>(line: &'a str, line_comment: &str, in_block: &mut bool) -> Cow<'a, str> {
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

fn find_line_comment(s: &str, marker: &str) -> Option<usize> {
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

fn for_each_source_line(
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
/// leading `schema.` prefix) and rejects SQL keywords or invalid names.
fn clean_sql_ident(raw: &str) -> Option<String> {
    let before_paren = raw.trim().trim_start_matches('(');
    let before_paren = before_paren.split('(').next().unwrap_or(before_paren);
    let trimmed = before_paren.trim_end_matches([',', ';', ')']);
    let leaf = trimmed.rsplit('.').next().unwrap_or(trimmed);
    let unquoted = leaf.trim_matches(|c| matches!(c, '"' | '`' | '[' | ']' | '\''));
    if unquoted.is_empty() || unquoted.len() > 128 {
        return None;
    }
    let bytes = unquoted.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return None;
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
    {
        return None;
    }
    let up = unquoted.to_ascii_uppercase();
    if matches!(
        up.as_str(),
        "SELECT"
            | "WHERE"
            | "SET"
            | "VALUES"
            | "LATERAL"
            | "UNNEST"
            | "ONLY"
            | "IF"
            | "NOT"
            | "EXISTS"
            | "AS"
            | "ON"
            | "USING"
            | "DEFAULT"
            | "NULL"
            | "TRUE"
            | "FALSE"
            | "GENERATE_SERIES"
    ) {
        return None;
    }
    Some(unquoted.to_owned())
}

/// Extracts SQL tables, views, functions, procedures, triggers, and enums (`CREATE ...`),
/// plus foreign-key (`REFERENCES`), `ALTER TABLE`, `CREATE INDEX ... ON`, and `FROM`/`JOIN`
/// cross-table edges.
pub fn extract_sql(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::GenericCode, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut active_sym: Option<u32> = None;
    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();

    for_each_source_line(text, Some("--"), |line_no, _raw_line, trimmed| {
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if let Some(first) = tokens.first() {
            let f_up = first.to_ascii_uppercase();
            if f_up == "CREATE" {
                if let Some((kind, name, is_index)) = parse_sql_create(&tokens) {
                    if is_index {
                        // `CREATE INDEX idx ON target_table` -> link index file to table
                        push_unique_call(&mut parsed.calls, &mut seen_calls, None, name, line_no);
                    } else if let Some(sym_idx) =
                        push_exported_symbol(&mut parsed.symbols, name, kind, line_no, trimmed, 140)
                    {
                        active_sym = Some(sym_idx);
                    }
                }
            } else if f_up == "ALTER" {
                if let Some(table) = parse_sql_alter_table(&tokens) {
                    push_unique_call(&mut parsed.calls, &mut seen_calls, None, table, line_no);
                }
            }
        }

        // Extract `REFERENCES <table_name>`, `FROM <table_name>`, `JOIN <table_name>` edges.
        for i in 0..tokens.len() {
            let tok_up = tokens[i].to_ascii_uppercase();
            if matches!(tok_up.as_str(), "REFERENCES" | "FROM" | "JOIN") {
                let mut next_i = i + 1;
                if let Some(t) = tokens.get(next_i) {
                    if t.eq_ignore_ascii_case("ONLY") {
                        next_i += 1;
                    }
                }
                if let Some(raw_target) = tokens.get(next_i) {
                    if !raw_target.starts_with('(') {
                        if let Some(target) = clean_sql_ident(raw_target) {
                            push_unique_call(
                                &mut parsed.calls,
                                &mut seen_calls,
                                active_sym,
                                target,
                                line_no,
                            );
                        }
                    }
                }
            }
        }

        if let Some(sidx) = active_sym {
            if let Some(sym) = parsed.symbols.get_mut(sidx as usize) {
                sym.line_end = line_no;
            }
            if trimmed.ends_with(';') {
                active_sym = None;
            }
        }
    });

    parsed
}

fn skip_if_not_exists(tokens: &[&str], mut i: usize) -> usize {
    if tokens.get(i).is_some_and(|t| t.eq_ignore_ascii_case("IF"))
        && tokens
            .get(i + 1)
            .is_some_and(|t| t.eq_ignore_ascii_case("NOT"))
        && tokens
            .get(i + 2)
            .is_some_and(|t| t.eq_ignore_ascii_case("EXISTS"))
    {
        i += 3;
    }
    i
}

/// Parses `CREATE [OR REPLACE] [TEMP|UNLOGGED|MATERIALIZED|UNIQUE] <OBJECT> [IF NOT EXISTS] <name>`.
/// Returns `(SymbolKind, clean_name, is_index_on_table)`.
fn parse_sql_create(tokens: &[&str]) -> Option<(SymbolKind, String, bool)> {
    let mut i = 1usize;
    while i < tokens.len() {
        let up = tokens[i].to_ascii_uppercase();
        match up.as_str() {
            "OR" | "REPLACE" | "TEMP" | "TEMPORARY" | "UNLOGGED" | "MATERIALIZED" | "UNIQUE"
            | "GLOBAL" | "LOCAL" => {
                i += 1;
            }
            "TABLE" | "VIEW" => {
                let name_i = skip_if_not_exists(tokens, i + 1);
                let name = clean_sql_ident(tokens.get(name_i)?)?;
                return Some((SymbolKind::Struct, name, false));
            }
            "FUNCTION" | "PROCEDURE" | "TRIGGER" => {
                let name_i = skip_if_not_exists(tokens, i + 1);
                let name = clean_sql_ident(tokens.get(name_i)?)?;
                return Some((SymbolKind::Function, name, false));
            }
            "TYPE" => {
                let name_i = skip_if_not_exists(tokens, i + 1);
                let name = clean_sql_ident(tokens.get(name_i)?)?;
                return Some((SymbolKind::Enum, name, false));
            }
            "INDEX" => {
                // Find `ON <table>` in `CREATE [UNIQUE] INDEX ... ON <table>(...)`
                for j in (i + 1)..tokens.len() {
                    if tokens[j].eq_ignore_ascii_case("ON") {
                        let mut ti = j + 1;
                        if tokens
                            .get(ti)
                            .is_some_and(|t| t.eq_ignore_ascii_case("ONLY"))
                        {
                            ti += 1;
                        }
                        if let Some(tbl) = tokens.get(ti).and_then(|t| clean_sql_ident(t)) {
                            return Some((SymbolKind::ConfigKey, tbl, true));
                        }
                    }
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

fn parse_sql_alter_table(tokens: &[&str]) -> Option<String> {
    if !tokens
        .get(1)
        .is_some_and(|t| t.eq_ignore_ascii_case("TABLE"))
    {
        return None;
    }
    let mut i = 2usize;
    if tokens.get(i).is_some_and(|t| t.eq_ignore_ascii_case("IF"))
        && tokens
            .get(i + 1)
            .is_some_and(|t| t.eq_ignore_ascii_case("EXISTS"))
    {
        i += 2;
    }
    if tokens
        .get(i)
        .is_some_and(|t| t.eq_ignore_ascii_case("ONLY"))
    {
        i += 1;
    }
    clean_sql_ident(tokens.get(i)?)
}

fn is_prisma_scalar(ty: &str) -> bool {
    matches!(
        ty,
        "String"
            | "Boolean"
            | "Int"
            | "BigInt"
            | "Float"
            | "Decimal"
            | "DateTime"
            | "Json"
            | "Bytes"
            | "Unsupported"
    )
}

/// Extracts Prisma `model`, `view`, `enum`, `type`, `datasource`, and `generator` blocks,
/// linking field relation types (`RawCall` + `RawTypeRef`) and `@@map("table")` SQL mappings.
pub fn extract_prisma(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::GenericCode, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut brace_depth: usize = 0;
    let mut active_block: Option<(u32, bool)> = None; // (sym_idx, is_model_like)
    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();

    for_each_source_line(text, Some("//"), |line_no, _raw_line, trimmed| {
        if brace_depth == 0 {
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            if tokens.len() >= 2 {
                let kind_and_model = match tokens[0] {
                    "model" | "view" => Some((SymbolKind::Struct, true)),
                    "enum" => Some((SymbolKind::Enum, false)),
                    "type" => Some((SymbolKind::TypeAlias, true)),
                    "datasource" | "generator" => Some((SymbolKind::ConfigKey, false)),
                    _ => None,
                };
                if let Some((kind, is_model_like)) = kind_and_model {
                    let name = tokens[1].trim_end_matches('{');
                    if !name.is_empty()
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        let sig_src = trimmed.split('{').next().unwrap_or(trimmed);
                        if let Some(sym_idx) = push_exported_symbol(
                            &mut parsed.symbols,
                            name.to_owned(),
                            kind,
                            line_no,
                            sig_src,
                            120,
                        ) {
                            active_block = Some((sym_idx, is_model_like));
                        }
                    }
                }
            }
        } else if let Some((sym_idx, true)) = active_block {
            if brace_depth == 1 {
                // `@@map("users")` connects Prisma model to SQL table name.
                if let Some(rest) = trimmed.strip_prefix("@@map(") {
                    if let Some(mapped) = extract_quoted_str(rest) {
                        push_unique_call(
                            &mut parsed.calls,
                            &mut seen_calls,
                            Some(sym_idx),
                            mapped,
                            line_no,
                        );
                    }
                } else if !trimmed.starts_with('@') && !trimmed.starts_with('}') {
                    // Field line: `author User? @relation(...)` or `posts Post[]`
                    let mut parts = trimmed.split_whitespace();
                    let _field = parts.next();
                    if let Some(raw_ty) = parts.next() {
                        let base_ty = raw_ty.trim_end_matches(['?', '[', ']']);
                        if base_ty
                            .as_bytes()
                            .first()
                            .is_some_and(u8::is_ascii_uppercase)
                            && base_ty
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                            && !is_prisma_scalar(base_ty)
                        {
                            push_unique_call(
                                &mut parsed.calls,
                                &mut seen_calls,
                                Some(sym_idx),
                                base_ty.to_owned(),
                                line_no,
                            );
                            if parsed.type_refs.len() < MAX_SCHEMA_CALLS {
                                parsed.type_refs.push(RawTypeRef {
                                    source_sym_idx: Some(sym_idx),
                                    target_name: base_ty.to_owned(),
                                    is_implements: false,
                                    line: line_no,
                                });
                            }
                        }
                    }
                }
            }
        }

        for b in trimmed.bytes() {
            match b {
                b'{' => brace_depth = brace_depth.saturating_add(1),
                b'}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }

        if let Some((sidx, _)) = active_block {
            if let Some(sym) = parsed.symbols.get_mut(sidx as usize) {
                sym.line_end = line_no;
            }
            if brace_depth == 0 && trimmed.contains('}') {
                active_block = None;
            }
        }
    });

    parsed
}

fn extract_quoted_str(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let quote = trimmed.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let rest = &trimmed[1..];
    let end = rest.find(quote as char)?;
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_owned())
}

/// Extracts Dockerfile build stages (`FROM ... AS <stage>`), `COPY --from=<stage>` edges,
/// `ARG`/`ENV`/`EXPOSE` config keys, and local script/file `COPY`/`CMD`/`ENTRYPOINT`/`RUN` refs.
pub fn extract_dockerfile(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::Text, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut active_stage: Option<u32> = None;
    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();
    let mut seen_imports: HashSet<String> = HashSet::new();

    for_each_source_line(text, None, |line_no, _raw_line, trimmed| {
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let Some(&instr) = tokens.first() else {
            return;
        };
        let up = instr.to_ascii_uppercase();

        match up.as_str() {
            "FROM" => {
                // Close previous stage span before starting a new stage.
                active_stage = None;
                for i in 1..tokens.len() {
                    if tokens[i].eq_ignore_ascii_case("AS") {
                        if let Some(&stage_name) = tokens.get(i + 1) {
                            if !stage_name.is_empty() {
                                active_stage = push_exported_symbol(
                                    &mut parsed.symbols,
                                    stage_name.to_owned(),
                                    SymbolKind::Module,
                                    line_no,
                                    trimmed,
                                    140,
                                );
                            }
                        }
                        break;
                    }
                }
            }
            "COPY" | "ADD" => {
                let mut from_stage: Option<&str> = None;
                let mut positional: Vec<&str> = Vec::new();
                for &tok in &tokens[1..] {
                    if let Some(stage) = tok.strip_prefix("--from=") {
                        from_stage = Some(stage);
                    } else if tok.starts_with("--") {
                        continue;
                    } else {
                        positional.push(tok);
                    }
                }
                if let Some(stage) = from_stage {
                    push_unique_call(
                        &mut parsed.calls,
                        &mut seen_calls,
                        active_stage,
                        stage.to_owned(),
                        line_no,
                    );
                } else if positional.len() >= 2 {
                    // All args except the final container destination are build-context sources.
                    for &src in &positional[..positional.len() - 1] {
                        if let Some(path) = clean_repo_path_token(src) {
                            push_unique_import(
                                &mut parsed.imports,
                                &mut seen_imports,
                                path,
                                line_no,
                            );
                        }
                    }
                }
            }
            "ARG" | "ENV" => {
                if let Some(&raw_kv) = tokens.get(1) {
                    let key = raw_kv.split('=').next().unwrap_or("").trim();
                    if !key.is_empty()
                        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        let _ = push_exported_symbol(
                            &mut parsed.symbols,
                            key.to_owned(),
                            SymbolKind::ConfigKey,
                            line_no,
                            trimmed,
                            120,
                        );
                    }
                }
            }
            "EXPOSE" => {
                for &port_tok in &tokens[1..] {
                    let port = port_tok.split('/').next().unwrap_or("");
                    if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
                        let _ = push_exported_symbol(
                            &mut parsed.symbols,
                            format!("port:{port}"),
                            SymbolKind::ConfigKey,
                            line_no,
                            trimmed,
                            120,
                        );
                    }
                }
            }
            "ENTRYPOINT" | "CMD" | "RUN" => {
                collect_local_script_imports(
                    trimmed,
                    line_no,
                    &mut parsed.imports,
                    &mut seen_imports,
                );
            }
            _ => {}
        }

        if let Some(sidx) = active_stage {
            if let Some(sym) = parsed.symbols.get_mut(sidx as usize) {
                sym.line_end = line_no;
            }
        }
    });

    parsed
}

/// Enriches a parsed GitHub Actions workflow YAML with cross-boundary edges:
/// - `needs:` job dependencies (`RawCall` between `jobs.<id>` symbols)
/// - local reusable workflows & composite actions (`uses: ./.github/...` -> `RawImport`)
/// - `run:` commands invoking local repo scripts (`RawImport`)
pub fn enrich_github_actions(text: &str, parsed: &mut ParsedFile) {
    // Map `(line_start, line_end, sym_idx)` for top-level job symbols (`parent == Some("jobs")`).
    let job_spans: Vec<(u32, u32, u32)> = parsed
        .symbols
        .iter()
        .enumerate()
        .filter_map(|(idx, sym)| {
            if sym.parent.as_deref() == Some("jobs") {
                Some((sym.line_start, sym.line_end, u32::try_from(idx).ok()?))
            } else {
                None
            }
        })
        .collect();

    let job_by_name: HashMap<String, u32> = parsed
        .symbols
        .iter()
        .enumerate()
        .filter_map(|(idx, sym)| {
            if sym.parent.as_deref() == Some("jobs") {
                Some((sym.name.clone(), u32::try_from(idx).ok()?))
            } else {
                None
            }
        })
        .collect();

    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();
    let mut seen_imports: HashSet<String> = HashSet::new();
    let mut in_needs_list: Option<(usize, Option<u32>)> = None;

    for_each_source_line(text, None, |line_no, raw_line, trimmed| {
        let indent = raw_line.bytes().take_while(|&b| b == b' ').count();

        let enclosing_job = job_spans
            .iter()
            .find(|&&(s, e, _)| line_no >= s && line_no <= e)
            .map(|&(_, _, sid)| sid);

        // Multi-line `needs:\n  - lint\n  - test`
        if let Some((needs_indent, caller_job)) = in_needs_list {
            if indent > needs_indent && trimmed.starts_with("- ") {
                let dep = trimmed[2..]
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches(['"', '\'']);
                if job_by_name.contains_key(dep) {
                    push_unique_call(
                        &mut parsed.calls,
                        &mut seen_calls,
                        caller_job,
                        dep.to_owned(),
                        line_no,
                    );
                }
                return;
            }
            in_needs_list = None;
        }

        let body = trimmed.strip_prefix("- ").unwrap_or(trimmed).trim_start();
        if let Some(after_needs) = body.strip_prefix("needs:") {
            let val = after_needs.split('#').next().unwrap_or("").trim();
            if val.is_empty() {
                in_needs_list = Some((indent, enclosing_job));
            } else if val.starts_with('[') && val.ends_with(']') {
                for item in val[1..val.len() - 1].split(',') {
                    let dep = item.trim().trim_matches(['"', '\'']);
                    if job_by_name.contains_key(dep) {
                        push_unique_call(
                            &mut parsed.calls,
                            &mut seen_calls,
                            enclosing_job,
                            dep.to_owned(),
                            line_no,
                        );
                    }
                }
            } else {
                let dep = val.trim_matches(['"', '\'']);
                if job_by_name.contains_key(dep) {
                    push_unique_call(
                        &mut parsed.calls,
                        &mut seen_calls,
                        enclosing_job,
                        dep.to_owned(),
                        line_no,
                    );
                }
            }
            return;
        }

        if let Some(after_uses) = body.strip_prefix("uses:") {
            let val = after_uses
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['"', '\'']);
            if let Some(local_path) = val.strip_prefix("./") {
                let clean = local_path.split('@').next().unwrap_or(local_path).trim();
                if !clean.is_empty() {
                    push_unique_import(
                        &mut parsed.imports,
                        &mut seen_imports,
                        clean.to_owned(),
                        line_no,
                    );
                    if !ends_with_ignore_ascii_case(clean, ".yml")
                        && !ends_with_ignore_ascii_case(clean, ".yaml")
                    {
                        let trimmed_dir = clean.trim_end_matches('/');
                        push_unique_import(
                            &mut parsed.imports,
                            &mut seen_imports,
                            format!("{trimmed_dir}/action.yml"),
                            line_no,
                        );
                        push_unique_import(
                            &mut parsed.imports,
                            &mut seen_imports,
                            format!("{trimmed_dir}/action.yaml"),
                            line_no,
                        );
                    }
                }
            }
            return;
        }

        // Extract repo script paths invoked in `run:` steps (inline or multi-line block lines).
        collect_local_script_imports(trimmed, line_no, &mut parsed.imports, &mut seen_imports);
    });
}

fn is_safe_repo_path_token(tok: &str) -> bool {
    !tok.is_empty()
        && tok.len() <= 200
        && !tok.starts_with('/')
        && !tok.starts_with('-')
        && !tok.contains("://")
        && !tok.contains('*')
        && !tok.contains('$')
        && !tok.contains("..")
}

fn clean_repo_path_token(raw: &str) -> Option<String> {
    let cleaned = raw
        .trim_matches(|c| matches!(c, '"' | '\'' | '[' | ']' | ',' | ';'))
        .trim_start_matches("./");
    if !is_safe_repo_path_token(cleaned) || (!cleaned.contains('.') && !cleaned.contains('/')) {
        return None;
    }
    Some(cleaned.to_owned())
}

fn collect_local_script_imports(
    line: &str,
    line_no: u32,
    imports: &mut Vec<RawImport>,
    seen: &mut HashSet<String>,
) {
    const SCRIPT_EXTS: &[&str] = &[
        ".sh", ".bash", ".py", ".js", ".mjs", ".cjs", ".ts", ".mts", ".rb", ".pl", ".ps1", ".sql",
        ".yml", ".yaml",
    ];
    for raw_tok in
        line.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '[' | ']' | ',' | ';'))
    {
        let tok = raw_tok.trim_start_matches("./");
        if !is_safe_repo_path_token(tok) {
            continue;
        }
        if SCRIPT_EXTS
            .iter()
            .any(|ext| ends_with_ignore_ascii_case(tok, ext))
        {
            push_unique_import(imports, seen, tok.to_owned(), line_no);
        }
    }
}
