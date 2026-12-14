use crate::ir::{
    compact_signature, Lang, ParsedFile, RawImport, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED,
};

/// Lightweight, zero-panic universal fallback extractor for languages without a dedicated
/// Tree-sitter grammar (Swift, Kotlin, Dart, Zig, Scala, Elixir, Lua, Perl, R, SQL, Solidity,
/// Haskell, OCaml, Clojure, PowerShell, Julia, Terraform/HCL, GraphQL, Protobuf).
pub fn extract_generic_code(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::GenericCode, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('#')
            || trimmed.starts_with("--")
            || trimmed.starts_with("/*")
            || trimmed.starts_with('*')
        {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);

        if let Some(spec) = parse_generic_import(trimmed) {
            parsed.imports.push(RawImport {
                specifier: spec,
                names: Vec::new(),
                namespace: None,
                line: line_no,
                is_type_only: false,
            });
            continue;
        }

        if let Some((kind, name)) = parse_generic_declaration(trimmed) {
            parsed.symbols.push(RawSymbol {
                name,
                parent: None,
                kind,
                line_start: line_no,
                line_end: line_no,
                signature: compact_signature(trimmed.split('{').next().unwrap_or(trimmed), 140),
                flags: SYM_FLAG_EXPORTED,
            });
        }
    }

    parsed
}

fn parse_generic_import(line: &str) -> Option<String> {
    for prefix in ["import ", "use ", "require ", "include ", "source "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let token = rest
                .split([';', ' ', '(', '{'])
                .next()
                .unwrap_or("")
                .trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>'));
            if !token.is_empty() {
                return Some(token.to_owned());
            }
        }
    }
    None
}

fn parse_generic_declaration(line: &str) -> Option<(SymbolKind, String)> {
    // Strip common leading visibility/modifier keywords.
    let mut rest = line;
    loop {
        let mut stripped = false;
        for kw in [
            "public ",
            "private ",
            "protected ",
            "internal ",
            "open ",
            "final ",
            "abstract ",
            "static ",
            "override ",
            "suspend ",
            "async ",
            "pub ",
            "export ",
            "extern ",
            "inline ",
            "virtual ",
            "sealed ",
            "data ",
            "case ",
            "local ",
        ] {
            if let Some(after) = rest.strip_prefix(kw) {
                rest = after.trim_start();
                stripped = true;
            }
        }
        if !stripped {
            break;
        }
    }

    // SQL DDL support (`CREATE [OR REPLACE] TABLE|VIEW|FUNCTION|PROCEDURE <name>`).
    let upper_prefix = rest.get(..24).unwrap_or(rest).to_ascii_uppercase();
    if upper_prefix.starts_with("CREATE ") {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        for (i, tok) in tokens.iter().enumerate() {
            let up = tok.to_ascii_uppercase();
            if matches!(
                up.as_str(),
                "TABLE" | "VIEW" | "FUNCTION" | "PROCEDURE" | "TRIGGER"
            ) {
                if let Some(raw_name) = tokens.get(i + 1) {
                    let clean = extract_ident(raw_name);
                    if !clean.is_empty() {
                        let kind = if matches!(up.as_str(), "FUNCTION" | "PROCEDURE") {
                            SymbolKind::Function
                        } else {
                            SymbolKind::Struct
                        };
                        return Some((kind, clean));
                    }
                }
            }
        }
    }

    let patterns: &[(&str, SymbolKind)] = &[
        ("func ", SymbolKind::Function),
        ("fun ", SymbolKind::Function),
        ("fn ", SymbolKind::Function),
        ("def ", SymbolKind::Function),
        ("defp ", SymbolKind::Function),
        ("function ", SymbolKind::Function),
        ("sub ", SymbolKind::Function),
        ("class ", SymbolKind::Class),
        ("contract ", SymbolKind::Class),
        ("actor ", SymbolKind::Class),
        ("object ", SymbolKind::Class),
        ("struct ", SymbolKind::Struct),
        ("message ", SymbolKind::Struct),
        ("record ", SymbolKind::Struct),
        ("enum ", SymbolKind::Enum),
        ("trait ", SymbolKind::Trait),
        ("protocol ", SymbolKind::Trait),
        ("interface ", SymbolKind::Interface),
        ("service ", SymbolKind::Interface),
        ("type ", SymbolKind::TypeAlias),
        ("typealias ", SymbolKind::TypeAlias),
        ("module ", SymbolKind::Module),
        ("defmodule ", SymbolKind::Module),
        ("resource ", SymbolKind::ConfigKey),
    ];

    for &(kw, kind) in patterns {
        if let Some(after) = rest.strip_prefix(kw) {
            let name = extract_ident(after.trim_start());
            if !name.is_empty() {
                return Some((kind, name));
            }
        }
    }

    None
}

fn extract_ident(raw: &str) -> String {
    raw.trim_start_matches('"')
        .trim_start_matches('\'')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .collect()
}
