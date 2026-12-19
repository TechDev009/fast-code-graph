use super::{
    advance_brace_block, docker_ci::extract_quoted_str, for_each_source_line, push_exported_symbol,
    push_unique_call, push_unique_import, strip_hash_comment,
};
use crate::ir::{Lang, ParsedFile, SymbolKind};
use std::collections::HashSet;

/// Extracts Terraform/HCL `resource`, `data`, `module`, `variable`, and `output` blocks,
/// local module `source` imports, and cross-resource/variable/module reference edges.
pub fn extract_terraform(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::GenericCode, bytes);
    let Some(text) = std::str::from_utf8(bytes).ok() else {
        return parsed;
    };

    let mut seen_imports = HashSet::new();
    let mut seen_calls = HashSet::new();
    let mut active: Option<(u32, bool, String)> = None; // (sym_idx, is_module, sym_name)
    let mut brace_depth = 0usize;

    for_each_source_line(text, Some("//"), |line_no, _raw_line, trimmed| {
        let trimmed = strip_hash_comment(trimmed).trim();
        if trimmed.is_empty() {
            return;
        }

        if brace_depth == 0 {
            if let Some((name, kind, is_mod)) = parse_terraform_block_header(trimmed) {
                let sig_src = trimmed.split('{').next().unwrap_or(trimmed);
                if let Some(sym_idx) = push_exported_symbol(
                    &mut parsed.symbols,
                    name.clone(),
                    kind,
                    line_no,
                    sig_src,
                    140,
                ) {
                    active = Some((sym_idx, is_mod, name));
                }
            }
        } else if let Some((sym_idx, is_mod, ref active_name)) = active {
            if is_mod && trimmed.starts_with("source") {
                if let Some((_, rhs)) = trimmed.split_once('=') {
                    if let Some(src_path) = extract_quoted_str(rhs) {
                        let base = src_path.split('?').next().unwrap_or(&src_path).trim();
                        let clean = base.trim_end_matches('/');
                        if (clean.starts_with("./") || clean.starts_with("../"))
                            && clean.len() <= 200
                            && !clean.contains('\0')
                            && !clean.contains("://")
                            && !clean.contains('*')
                            && !clean.contains('$')
                        {
                            push_unique_import(
                                &mut parsed.imports,
                                &mut seen_imports,
                                format!("{clean}/main.tf"),
                                line_no,
                            );
                            push_unique_import(
                                &mut parsed.imports,
                                &mut seen_imports,
                                clean.to_owned(),
                                line_no,
                            );
                        }
                    }
                }
            }
            for target in extract_terraform_refs(trimmed) {
                if target != *active_name {
                    push_unique_call(
                        &mut parsed.calls,
                        &mut seen_calls,
                        Some(sym_idx),
                        target,
                        line_no,
                    );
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

fn clean_tf_ident(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 128 {
        return None;
    }
    let bytes = t.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return None;
    }
    if bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Some(t)
    } else {
        None
    }
}

fn parse_terraform_block_header(trimmed: &str) -> Option<(String, SymbolKind, bool)> {
    let mut quoted: Vec<&str> = Vec::new();
    let mut rest = trimmed;
    while let Some(q1) = rest.find('"') {
        let after = &rest[q1 + 1..];
        let Some(q2) = after.find('"') else {
            break;
        };
        quoted.push(&after[..q2]);
        rest = &after[q2 + 1..];
    }
    if trimmed.starts_with("resource ") && quoted.len() >= 2 {
        let (r_ty, r_name) = (clean_tf_ident(quoted[0])?, clean_tf_ident(quoted[1])?);
        Some((format!("{r_ty}.{r_name}"), SymbolKind::ConfigKey, false))
    } else if trimmed.starts_with("data ") && quoted.len() >= 2 {
        let (d_ty, d_name) = (clean_tf_ident(quoted[0])?, clean_tf_ident(quoted[1])?);
        Some((
            format!("data.{d_ty}.{d_name}"),
            SymbolKind::ConfigKey,
            false,
        ))
    } else if trimmed.starts_with("module ") && !quoted.is_empty() {
        let m_name = clean_tf_ident(quoted[0])?;
        Some((format!("module.{m_name}"), SymbolKind::Module, true))
    } else if trimmed.starts_with("variable ") && !quoted.is_empty() {
        let v_name = clean_tf_ident(quoted[0])?;
        Some((format!("var.{v_name}"), SymbolKind::ConfigKey, false))
    } else if trimmed.starts_with("output ") && !quoted.is_empty() {
        let o_name = clean_tf_ident(quoted[0])?;
        Some((format!("output.{o_name}"), SymbolKind::ConfigKey, false))
    } else {
        None
    }
}

fn extract_terraform_refs(trimmed: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_tok in
        trimmed.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    {
        if raw_tok.len() > 256 || !raw_tok.contains('.') {
            continue;
        }
        let segs: Vec<&str> = raw_tok.split('.').filter(|s| !s.is_empty()).collect();
        if segs.len() < 2 {
            continue;
        }
        match segs[0] {
            "var" | "module" => {
                if let Some(name) = clean_tf_ident(segs[1]) {
                    out.push(format!("{}.{name}", segs[0]));
                }
            }
            "data" if segs.len() >= 3 => {
                if let (Some(ty), Some(name)) = (clean_tf_ident(segs[1]), clean_tf_ident(segs[2])) {
                    out.push(format!("data.{ty}.{name}"));
                }
            }
            first if first.contains('_') && clean_tf_ident(first).is_some() => {
                if let Some(name) = clean_tf_ident(segs[1]) {
                    out.push(format!("{first}.{name}"));
                }
            }
            _ => {}
        }
    }
    out
}
