use super::{
    advance_brace_block, clean_schema_ident, for_each_source_line, push_exported_symbol,
    push_schema_route, push_type_and_call, strip_hash_comment,
};
use crate::ir::{Lang, ParsedFile, SymbolKind};
use std::collections::HashSet;

fn is_graphql_scalar(ty: &str) -> bool {
    matches!(ty, "String" | "Int" | "Float" | "Boolean" | "ID")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GqlBlock {
    RootOp,
    Object,
    Enum,
}

/// Extracts GraphQL `Query`/`Mutation`/`Subscription` routes (`gql:<Op>.<field>`), object/input/
/// interface/enum/union/scalar types, `implements` edges, and field return-type references.
pub fn extract_graphql(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::GenericCode, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut in_docstring = false;
    let mut brace_depth: usize = 0;
    let mut active: Option<(u32, GqlBlock, String)> = None;
    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();

    for_each_source_line(text, None, |line_no, _raw_line, trimmed| {
        let triple_count = trimmed.matches("\"\"\"").count();
        if triple_count > 0 {
            if triple_count % 2 == 1 {
                in_docstring = !in_docstring;
            }
            return;
        }
        if in_docstring || trimmed.starts_with('"') {
            return;
        }
        let trimmed = strip_hash_comment(trimmed).trim();
        if trimmed.is_empty() {
            return;
        }

        if brace_depth == 0 {
            let body = trimmed
                .strip_prefix("extend ")
                .unwrap_or(trimmed)
                .trim_start();
            if let Some(rest) = body.strip_prefix("union ") {
                if let Some(name) = clean_schema_ident(rest) {
                    if let Some(sym_idx) = push_exported_symbol(
                        &mut parsed.symbols,
                        name,
                        SymbolKind::TypeAlias,
                        line_no,
                        trimmed,
                        140,
                    ) {
                        if let Some((_, rhs)) = rest.split_once('=') {
                            for member in rhs.split('|') {
                                if let Some(m) = clean_schema_ident(member) {
                                    if !is_graphql_scalar(&m) {
                                        push_type_and_call(
                                            &mut parsed,
                                            &mut seen_calls,
                                            Some(sym_idx),
                                            m,
                                            false,
                                            line_no,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                return;
            }
            if let Some(rest) = body.strip_prefix("scalar ") {
                if let Some(name) = clean_schema_ident(rest) {
                    let _ = push_exported_symbol(
                        &mut parsed.symbols,
                        name,
                        SymbolKind::TypeAlias,
                        line_no,
                        trimmed,
                        120,
                    );
                }
                return;
            }

            let decl = if let Some(rest) = body.strip_prefix("type ") {
                Some((SymbolKind::Struct, GqlBlock::Object, rest))
            } else if let Some(rest) = body.strip_prefix("interface ") {
                Some((SymbolKind::Interface, GqlBlock::Object, rest))
            } else if let Some(rest) = body.strip_prefix("input ") {
                Some((SymbolKind::Struct, GqlBlock::Object, rest))
            } else {
                body.strip_prefix("enum ")
                    .map(|rest| (SymbolKind::Enum, GqlBlock::Enum, rest))
            };
            if let Some((kind, mut blk, rest)) = decl {
                if let Some(name) = clean_schema_ident(rest) {
                    if matches!(name.as_str(), "Query" | "Mutation" | "Subscription") {
                        blk = GqlBlock::RootOp;
                    }
                    let sig_src = trimmed.split('{').next().unwrap_or(trimmed);
                    if let Some(sym_idx) = push_exported_symbol(
                        &mut parsed.symbols,
                        name.clone(),
                        kind,
                        line_no,
                        sig_src,
                        140,
                    ) {
                        if let Some((_, after_impl)) = sig_src.split_once(" implements ") {
                            let impl_head = after_impl.split('@').next().unwrap_or(after_impl);
                            for iface in impl_head.split('&') {
                                if let Some(iname) = clean_schema_ident(iface) {
                                    push_type_and_call(
                                        &mut parsed,
                                        &mut seen_calls,
                                        Some(sym_idx),
                                        iname,
                                        true,
                                        line_no,
                                    );
                                }
                            }
                        }
                        active = Some((sym_idx, blk, name));
                    }
                }
            }
        } else if brace_depth == 1 {
            if let Some((sym_idx, blk, ref blk_name)) = active {
                if !trimmed.starts_with('}') && !trimmed.starts_with('@') {
                    if let Some((field_name, ret_ty)) = parse_graphql_field_and_return(trimmed) {
                        match blk {
                            GqlBlock::RootOp => {
                                let route_name = format!("gql:{blk_name}.{field_name}");
                                let sig = format!("GQL {blk_name}.{trimmed}");
                                if let Some(route_idx) = push_schema_route(
                                    &mut parsed,
                                    &mut seen_calls,
                                    route_name,
                                    blk_name,
                                    field_name,
                                    line_no,
                                    &sig,
                                ) {
                                    if let Some(rty) = ret_ty {
                                        push_type_and_call(
                                            &mut parsed,
                                            &mut seen_calls,
                                            Some(route_idx),
                                            rty,
                                            false,
                                            line_no,
                                        );
                                    }
                                }
                            }
                            GqlBlock::Object => {
                                if let Some(rty) = ret_ty {
                                    push_type_and_call(
                                        &mut parsed,
                                        &mut seen_calls,
                                        Some(sym_idx),
                                        rty,
                                        false,
                                        line_no,
                                    );
                                }
                            }
                            GqlBlock::Enum => {}
                        }
                    }
                }
            }
        }

        if advance_brace_block(
            trimmed,
            line_no,
            &mut brace_depth,
            &mut parsed.symbols,
            active.as_ref().map(|(sidx, _, _)| *sidx),
        ) {
            active = None;
        }
    });

    parsed
}

fn parse_graphql_field_and_return(trimmed: &str) -> Option<(String, Option<String>)> {
    let field_name = clean_schema_ident(trimmed)?;
    if !field_name
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
    {
        return None;
    }
    // Find the `:` outside parameter parentheses `(...)`.
    let mut paren_depth = 0usize;
    let mut colon_pos = None;
    for (idx, b) in trimmed.bytes().enumerate() {
        match b {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b':' if paren_depth == 0 => {
                colon_pos = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let pos = colon_pos?;
    let after_colon = trimmed[pos + 1..].trim();
    let ty_tok = after_colon
        .split(['@', '=', '#'])
        .next()
        .unwrap_or("")
        .trim();
    let base = ty_tok.trim_matches(|c| matches!(c, '[' | ']' | '!' | ' '));
    let ret_ty = clean_schema_ident(base).filter(|t| {
        !is_graphql_scalar(t) && t.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
    });
    Some((field_name, ret_ty))
}
