pub mod generic;
pub mod polyglot;
pub mod rust;
pub mod structured;
pub mod ts_js;
pub mod web_sfc;

use crate::ir::{Lang, ParsedFile};

/// Dispatches extraction for any non-binary file based on its language and `ast_eligible` flag.
pub fn extract_file(rel_path: &str, bytes: &[u8], ast_eligible: bool) -> ParsedFile {
    let lang = Lang::from_rel_path(rel_path);
    if !ast_eligible {
        return ParsedFile::empty(lang, bytes);
    }

    match lang {
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            let mut pf = ts_js::extract_ts_js(lang, bytes);
            ts_js::attach_nextjs_app_route(rel_path, &mut pf);
            pf
        }
        Lang::Rust => rust::extract_rust(bytes),
        Lang::Svelte | Lang::Vue => web_sfc::extract_web_sfc(lang, bytes),
        Lang::Python
        | Lang::Go
        | Lang::Java
        | Lang::C
        | Lang::Cpp
        | Lang::CSharp
        | Lang::Ruby
        | Lang::Php
        | Lang::Bash => polyglot::extract_polyglot(lang, bytes),
        Lang::Markdown | Lang::Json | Lang::Toml | Lang::Yaml => {
            structured::extract_structured(lang, bytes)
        }
        Lang::GenericCode => generic::extract_generic_code(bytes),
        Lang::Text => ParsedFile::empty(lang, bytes),
    }
}

/// Normalizes a gRPC service name (stripping generated client/server stub affixes) and
/// RPC method name (`snake_case` / `camelCase` / `PascalCase` -> `PascalCase`) into the
/// canonical cross-boundary key `grpc:<Service>.<Method>` matching `.proto` definitions.
pub(crate) fn grpc_route_key(service_raw: &str, method_raw: &str) -> Option<String> {
    let mut svc = service_raw
        .rsplit("::")
        .next()
        .unwrap_or(service_raw)
        .rsplit('.')
        .next()
        .unwrap_or(service_raw)
        .trim();
    for prefix in ["Unimplemented", "Unsafe", "Register", "New"] {
        if let Some(rest) = svc.strip_prefix(prefix) {
            if rest.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                svc = rest;
            }
        }
    }
    if let Some(rest) = svc.strip_suffix("ServiceService") {
        // `@grpc/grpc-js` emits `<ServiceName>Service` for `service <ServiceName>`.
        if !rest.is_empty() {
            svc = &svc[..svc.len() - "Service".len()];
        }
    } else if let Some(rest) = svc.strip_suffix("Client") {
        if !rest.is_empty() {
            svc = rest;
        }
    } else if let Some(rest) = svc.strip_suffix("Server") {
        if !rest.is_empty() {
            svc = rest;
        }
    }

    if svc.is_empty() || !svc.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }

    let method = to_pascal_ident(method_raw);
    if method.is_empty() {
        return None;
    }
    Some(format!("grpc:{svc}.{method}"))
}

fn to_pascal_ident(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return String::new();
    }
    if trimmed.contains('_') {
        let mut out = String::with_capacity(trimmed.len());
        for part in trimmed.split('_') {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
        }
        return out;
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(trimmed.len());
    out.push(first.to_ascii_uppercase());
    out.push_str(chars.as_str());
    out
}
