use super::{
    advance_brace_block, clean_schema_ident,
    docker_ci::{extract_quoted_str, is_safe_repo_path_token},
    for_each_source_line, push_exported_symbol, push_schema_route, push_type_and_call,
    push_unique_import,
};
use crate::ir::{Lang, ParsedFile, SymbolKind};
use std::collections::HashSet;

fn is_proto_scalar(ty: &str) -> bool {
    matches!(
        ty,
        "double"
            | "float"
            | "int32"
            | "int64"
            | "uint32"
            | "uint64"
            | "sint32"
            | "sint64"
            | "fixed32"
            | "fixed64"
            | "sfixed32"
            | "sfixed64"
            | "bool"
            | "string"
            | "bytes"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProtoBlock {
    Service,
    Message,
    Enum,
}

/// Extracts Protobuf services, `grpc:<Service>.<Rpc>` routes, messages, enums, `import` paths,
/// and RPC request/response + message field type references.
pub fn extract_proto(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::GenericCode, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut brace_depth: usize = 0;
    let mut active: Option<(u32, ProtoBlock, String)> = None;
    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();
    let mut seen_imports: HashSet<String> = HashSet::new();

    for_each_source_line(text, Some("//"), |line_no, _raw_line, trimmed| {
        if let Some(after_imp) = trimmed.strip_prefix("import ") {
            let rest = after_imp
                .trim_start()
                .strip_prefix("public ")
                .or_else(|| after_imp.trim_start().strip_prefix("weak "))
                .unwrap_or(after_imp);
            if let Some(path) = extract_quoted_str(rest) {
                let norm = path.trim_start_matches("./");
                if is_safe_repo_path_token(norm) && !norm.contains('\0') {
                    push_unique_import(
                        &mut parsed.imports,
                        &mut seen_imports,
                        norm.to_owned(),
                        line_no,
                    );
                }
            }
            return;
        }

        if brace_depth == 0 {
            let decl = if let Some(rest) = trimmed.strip_prefix("service ") {
                Some((SymbolKind::Interface, ProtoBlock::Service, rest))
            } else if let Some(rest) = trimmed.strip_prefix("message ") {
                Some((SymbolKind::Struct, ProtoBlock::Message, rest))
            } else {
                trimmed
                    .strip_prefix("enum ")
                    .map(|rest| (SymbolKind::Enum, ProtoBlock::Enum, rest))
            };
            if let Some((kind, blk, rest)) = decl {
                if let Some(name) = clean_schema_ident(rest) {
                    let sig_src = trimmed.split('{').next().unwrap_or(trimmed);
                    if let Some(sym_idx) = push_exported_symbol(
                        &mut parsed.symbols,
                        name.clone(),
                        kind,
                        line_no,
                        sig_src,
                        140,
                    ) {
                        active = Some((sym_idx, blk, name));
                    }
                }
            }
        } else if brace_depth == 1 {
            if let Some((sym_idx, blk, ref blk_name)) = active {
                match blk {
                    ProtoBlock::Service => {
                        if let Some(after_rpc) = trimmed.strip_prefix("rpc ") {
                            if let Some(rpc_name) = clean_schema_ident(after_rpc) {
                                let route_name = format!("grpc:{blk_name}.{rpc_name}");
                                let sig = format!("GRPC {blk_name}.{trimmed}");
                                if let Some(route_idx) = push_schema_route(
                                    &mut parsed,
                                    &mut seen_calls,
                                    route_name,
                                    blk_name,
                                    rpc_name,
                                    line_no,
                                    &sig,
                                ) {
                                    for msg_ty in extract_proto_rpc_types(after_rpc) {
                                        push_type_and_call(
                                            &mut parsed,
                                            &mut seen_calls,
                                            Some(route_idx),
                                            msg_ty,
                                            false,
                                            line_no,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    ProtoBlock::Message => {
                        for field_ty in extract_proto_field_types(trimmed) {
                            push_type_and_call(
                                &mut parsed,
                                &mut seen_calls,
                                Some(sym_idx),
                                field_ty,
                                false,
                                line_no,
                            );
                        }
                    }
                    ProtoBlock::Enum => {}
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

fn extract_proto_rpc_types(after_rpc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = after_rpc;
    while let Some(open) = rest.find('(') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(')') else {
            break;
        };
        let inner = after_open[..close].trim();
        let ty_raw = inner.strip_prefix("stream ").unwrap_or(inner).trim();
        let leaf = ty_raw.rsplit('.').next().unwrap_or(ty_raw);
        if let Some(ident) = clean_schema_ident(leaf) {
            if !is_proto_scalar(&ident) {
                out.push(ident);
            }
        }
        rest = &after_open[close + 1..];
    }
    out
}

fn extract_proto_field_types(trimmed: &str) -> Vec<String> {
    if !trimmed.contains('=') || trimmed.starts_with("option ") || trimmed.starts_with("reserved ")
    {
        return Vec::new();
    }
    let lhs = trimmed.split('=').next().unwrap_or("").trim();
    if let Some(after_map) = lhs.strip_prefix("map<") {
        if let Some(end) = after_map.find('>') {
            let mut out = Vec::new();
            for part in after_map[..end].split(',') {
                let leaf = part.trim().rsplit('.').next().unwrap_or("");
                if let Some(ident) = clean_schema_ident(leaf) {
                    if !is_proto_scalar(&ident) {
                        out.push(ident);
                    }
                }
            }
            return out;
        }
    }
    let tokens: Vec<&str> = lhs.split_whitespace().collect();
    let mut i = 0usize;
    while i < tokens.len() && matches!(tokens[i], "optional" | "repeated" | "required") {
        i += 1;
    }
    if tokens.len() >= i + 2 {
        let leaf = tokens[i].rsplit('.').next().unwrap_or(tokens[i]);
        if let Some(ident) = clean_schema_ident(leaf) {
            if !is_proto_scalar(&ident)
                && ident.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            {
                return vec![ident];
            }
        }
    }
    Vec::new()
}
