use super::{
    advance_brace_block, docker_ci::extract_quoted_str, for_each_source_line, push_exported_symbol,
    push_unique_call, MAX_SCHEMA_CALLS,
};
use crate::ir::{Lang, ParsedFile, RawTypeRef, SymbolKind};
use std::collections::HashSet;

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

        if advance_brace_block(
            trimmed,
            line_no,
            &mut brace_depth,
            &mut parsed.symbols,
            active_block.map(|(sidx, _)| sidx),
        ) {
            active_block = None;
        }
    });

    parsed
}
