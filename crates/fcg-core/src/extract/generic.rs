use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawSymbol, SymbolKind,
    SYM_FLAG_EXPORTED,
};

/// Lightweight, zero-panic universal fallback extractor for languages without a dedicated
/// Tree-sitter grammar (Swift, Kotlin, Dart, Zig, Scala, Elixir, Lua, Perl, R, SQL, Solidity,
/// Haskell, OCaml, Clojure, PowerShell, Julia, Terraform/HCL, GraphQL, Protobuf).
pub fn extract_generic_code(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::GenericCode, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut active_gql_root: Option<&'static str> = None;
    let mut active_proto_service: Option<String> = None;
    let mut block_depth: i32 = 0;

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

        let opens = i32::try_from(trimmed.bytes().filter(|&b| b == b'{').count()).unwrap_or(0);
        let closes = i32::try_from(trimmed.bytes().filter(|&b| b == b'}').count()).unwrap_or(0);

        // Track GraphQL root operation blocks (`type Query {`, `type Mutation {`, `type Subscription {`)
        if let Some(root_op) = detect_graphql_root_block(trimmed) {
            active_gql_root = Some(root_op);
            block_depth = opens.saturating_sub(closes);
        } else if let Some(svc_name) = detect_proto_service_block(trimmed) {
            active_proto_service = Some(svc_name);
            block_depth = opens.saturating_sub(closes);
        } else if active_gql_root.is_some() || active_proto_service.is_some() {
            if let Some(op) = active_gql_root {
                if block_depth == 1 {
                    if let Some(field_name) = parse_graphql_field_name(trimmed) {
                        let route_name = format!("gql:{op}.{field_name}");
                        let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
                        parsed.symbols.push(RawSymbol {
                            name: route_name,
                            parent: Some(op.to_owned()),
                            kind: SymbolKind::Route,
                            line_start: line_no,
                            line_end: line_no,
                            signature: compact_signature(&format!("GQL {op}.{trimmed}"), 140),
                            flags: SYM_FLAG_EXPORTED,
                        });
                        parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: field_name,
                            line: line_no,
                        });
                    }
                }
            } else if let Some(ref svc) = active_proto_service {
                if block_depth == 1 {
                    if let Some(rpc_name) = parse_proto_rpc_name(trimmed) {
                        let route_name = format!("grpc:{svc}.{rpc_name}");
                        let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
                        parsed.symbols.push(RawSymbol {
                            name: route_name,
                            parent: Some(svc.clone()),
                            kind: SymbolKind::Route,
                            line_start: line_no,
                            line_end: line_no,
                            signature: compact_signature(&format!("GRPC {svc}.{trimmed}"), 140),
                            flags: SYM_FLAG_EXPORTED,
                        });
                        parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: rpc_name,
                            line: line_no,
                        });
                    }
                }
            }
            block_depth = block_depth.saturating_add(opens.saturating_sub(closes));
            if block_depth <= 0 {
                active_gql_root = None;
                active_proto_service = None;
                block_depth = 0;
            }
        }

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

fn detect_graphql_root_block(line: &str) -> Option<&'static str> {
    let rest = line
        .strip_prefix("extend type ")
        .or_else(|| line.strip_prefix("type "))?;
    let name = extract_ident(rest.trim_start());
    if !line.contains('{') {
        return None;
    }
    match name.as_str() {
        "Query" => Some("Query"),
        "Mutation" => Some("Mutation"),
        "Subscription" => Some("Subscription"),
        _ => None,
    }
}

fn parse_graphql_field_name(line: &str) -> Option<String> {
    if line.starts_with('}') || line.starts_with('"') || line.starts_with('@') {
        return None;
    }
    if !line.contains(':') {
        return None;
    }
    let name = extract_ident(line);
    if name.is_empty() || !name.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    Some(name)
}

fn detect_proto_service_block(line: &str) -> Option<String> {
    let rest = line.strip_prefix("service ")?;
    if !line.contains('{') {
        return None;
    }
    let name = extract_ident(rest.trim_start());
    (!name.is_empty()).then_some(name)
}

fn parse_proto_rpc_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("rpc ")?;
    let name = extract_ident(rest.trim_start());
    (!name.is_empty()).then_some(name)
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
        ("(defn ", SymbolKind::Function),
        ("(defn- ", SymbolKind::Function),
        ("(defmacro ", SymbolKind::Function),
        ("(defprotocol ", SymbolKind::Trait),
        ("(ns ", SymbolKind::Module),
        ("@interface ", SymbolKind::Class),
        ("@implementation ", SymbolKind::Class),
        ("@protocol ", SymbolKind::Trait),
        ("mixin ", SymbolKind::Trait),
        ("extension ", SymbolKind::Module),
        ("defmacro ", SymbolKind::Function),
        ("defmacrop ", SymbolKind::Function),
        ("defprotocol ", SymbolKind::Trait),
        ("defimpl ", SymbolKind::Class),
        ("let rec ", SymbolKind::Function),
        ("member ", SymbolKind::Method),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_tier1_generic_language_declarations() {
        let src = concat!(
            "@interface MyController : NSObject\n",
            "@protocol MyDelegate\n",
            "(defn compute-sum [a b] (+ a b))\n",
            "(ns my.app.core)\n",
            "mixin Printable {}\n",
            "defmacro unless(cond, do: block)\n",
            "local function helper()\n",
            "let rec factorial n = n\n",
            "member this.Run() = ()\n",
        );
        let pf = extract_generic_code(src.as_bytes());
        let names: Vec<&str> = pf.symbols.iter().map(|s| s.name.as_str()).collect();
        for expected in [
            "MyController",
            "MyDelegate",
            "compute-sum",
            "my.app.core",
            "Printable",
            "unless",
            "helper",
            "factorial",
            "this.Run",
        ] {
            assert!(
                names.contains(&expected),
                "missing `{expected}` in {names:?}"
            );
        }
    }
}
