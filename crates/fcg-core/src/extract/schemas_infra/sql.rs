use super::{for_each_source_line, push_exported_symbol, push_unique_call};
use crate::ir::{Lang, ParsedFile, SymbolKind};
use std::collections::HashSet;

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
