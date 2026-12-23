pub(crate) mod framework;
pub mod generic;
pub mod notebook;
pub mod polyglot;
pub mod rust;
mod rust_calls;
mod rust_macros;
pub mod schemas_infra;
mod shared;
pub(crate) use rust::unwrap_rust_type_name;
pub(crate) use ts_js::{extract_ts_awaited_type_name, extract_ts_type_name};
pub mod structured;
pub mod ts_js;
pub mod web_sfc;

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawSymbol, SymbolKind, SYM_FLAG_DEFAULT_EXPORT,
    SYM_FLAG_EXPORTED,
};
use tree_sitter::Node;

pub(super) fn node_text<'a>(src: &'a [u8], node: Node<'_>) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

pub(super) fn node_line_start(node: Node<'_>) -> u32 {
    u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX)
}

pub(super) fn node_line_end(node: Node<'_>) -> u32 {
    u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX)
}

pub(super) fn sig_before_brace(src: &[u8], node: Node<'_>) -> String {
    let raw = node_text(src, node);
    let head = raw.split('{').next().unwrap_or(raw);
    compact_signature(head, 150)
}

pub(super) fn call_positional_args(call_node: Node<'_>) -> Vec<Node<'_>> {
    let Some(args) = call_node.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut cursor = args.walk();
    args.children(&mut cursor)
        .filter(|c| !matches!(c.kind(), "(" | ")" | ","))
        .collect()
}

pub(super) fn push_raw_symbol(
    parsed: &mut ParsedFile,
    name: String,
    parent: Option<String>,
    kind: SymbolKind,
    node: Node<'_>,
    signature: String,
    flags: u8,
) -> u32 {
    let idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
    parsed.symbols.push(RawSymbol {
        name,
        parent,
        kind,
        line_start: node_line_start(node),
        line_end: node_line_end(node),
        signature,
        flags,
    });
    idx
}

/// Dispatches extraction for any non-binary file based on its language and `ast_eligible` flag.
/// The extractors recurse once or twice per tree level, so this bounds their stack use.
const MAX_TREE_DEPTH: usize = 1_000;

fn exceeds_max_depth(root: Node<'_>) -> bool {
    let mut cursor = root.walk();
    let mut depth = 0usize;
    loop {
        if cursor.goto_first_child() {
            depth += 1;
            if depth > MAX_TREE_DEPTH {
                return true;
            }
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return false;
            }
            depth -= 1;
        }
    }
}

/// The text-scan result to use in place of walking a tree that is too deep.
pub(crate) fn flat_fallback(root: Node<'_>, lang: Lang, bytes: &[u8]) -> Option<ParsedFile> {
    exceeds_max_depth(root).then(|| {
        let mut parsed = generic::extract_generic_code(bytes);
        parsed.lang = lang;
        parsed
    })
}

pub fn extract_file(rel_path: &str, bytes: &[u8], ast_eligible: bool) -> ParsedFile {
    let lang = Lang::from_rel_path(rel_path);
    if !ast_eligible {
        return ParsedFile::empty(lang, bytes);
    }
    if notebook::is_notebook_path(rel_path) {
        return notebook::extract_notebook(bytes);
    }
    if web_sfc::is_astro_path(rel_path) {
        let mut pf = web_sfc::extract_astro(bytes);
        attach_frontend_page_route(rel_path, &mut pf);
        return pf;
    }

    if rel_path.ends_with(".csproj") || rel_path.ends_with(".props") {
        return structured::extract_project_file(lang, bytes);
    }

    if lang.is_polyglot_ast() {
        return polyglot::extract_polyglot(lang, bytes);
    }

    match lang {
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            let mut pf = ts_js::extract_ts_js(lang, bytes);
            ts_js::attach_nextjs_app_route(rel_path, &mut pf);
            ts_js::attach_nextjs_middleware_routes(rel_path, &mut pf, bytes);
            attach_frontend_page_route(rel_path, &mut pf);
            pf
        }
        Lang::Rust => rust::extract_rust(bytes),
        Lang::Svelte | Lang::Vue => {
            let mut pf = web_sfc::extract_web_sfc(lang, bytes);
            attach_frontend_page_route(rel_path, &mut pf);
            pf
        }
        Lang::Markdown | Lang::Json | Lang::Toml => structured::extract_structured(lang, bytes),
        Lang::Yaml => {
            let mut pf = structured::extract_structured(lang, bytes);
            if schemas_infra::is_github_workflow_path(rel_path) {
                if let Ok(text) = std::str::from_utf8(bytes) {
                    schemas_infra::enrich_github_actions(text, &mut pf);
                }
            }
            pf
        }
        Lang::GenericCode => {
            if schemas_infra::is_sql_path(rel_path) {
                schemas_infra::extract_sql(bytes)
            } else if schemas_infra::is_prisma_path(rel_path) {
                schemas_infra::extract_prisma(bytes)
            } else if schemas_infra::is_proto_path(rel_path) {
                schemas_infra::extract_proto(bytes)
            } else if schemas_infra::is_graphql_path(rel_path) {
                schemas_infra::extract_graphql(bytes)
            } else if schemas_infra::is_terraform_path(rel_path) {
                schemas_infra::extract_terraform(bytes)
            } else {
                generic::extract_generic_code(bytes)
            }
        }
        Lang::Text => {
            if structured::is_stylesheet_path(rel_path) {
                structured::extract_stylesheet(rel_path, bytes)
            } else if schemas_infra::is_dockerfile_path(rel_path) {
                schemas_infra::extract_dockerfile(bytes)
            } else {
                ParsedFile::empty(lang, bytes)
            }
        }
        _ => ParsedFile::empty(lang, bytes),
    }
}

/// Canonicalizes a frontend navigation route path into `nav:<normalized_path>`.
/// Dynamic segments (`[id]`, `[...slug]`, `:id`, `$id`, `${expr}`) normalize to `:*`,
/// route groups `(group)` and slots `@slot` are stripped, and external/API/asset URLs are ignored.
pub(crate) fn normalize_nav_route(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() > 256 || !trimmed.starts_with('/') || trimmed.starts_with("//") {
        return None;
    }
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed).trim();
    if without_query.is_empty() || without_query == "/api" || without_query.starts_with("/api/") {
        return None;
    }

    // Ignore static asset paths (images, stylesheets, icons, etc.).
    let lower = without_query.to_ascii_lowercase();
    const ASSET_EXTS: &[&str] = &[
        ".png", ".jpg", ".jpeg", ".gif", ".svg", ".ico", ".webp", ".avif", ".css", ".js", ".mjs",
        ".json", ".xml", ".txt", ".pdf", ".woff", ".woff2", ".ttf", ".map",
    ];
    if ASSET_EXTS.iter().any(|ext| lower.ends_with(ext)) {
        return None;
    }

    let mut segs: Vec<&str> = Vec::new();
    for seg in without_query.split('/') {
        if seg.is_empty() {
            continue;
        }
        // Strip Next.js / Expo / SvelteKit route groups `(auth)` and parallel slots `@modal`.
        if (seg.starts_with('(') && seg.ends_with(')')) || seg.starts_with('@') {
            continue;
        }
        if (seg.starts_with('[') && seg.ends_with(']'))
            || seg.starts_with(':')
            || seg.starts_with('$')
            || (seg.contains("${") && seg.contains('}'))
            || seg == "*"
        {
            segs.push(":*");
        } else {
            segs.push(seg);
        }
    }

    if segs.is_empty() {
        Some("nav:/".to_owned())
    } else {
        Some(format!("nav:/{}", segs.join("/")))
    }
}

/// Emits a `SymbolKind::Route` (`nav:<path>`) for file-based frontend page routers:
/// - Next.js App Router & Expo Router: `(src/)?app/**/page.{tsx,ts,jsx,js}`
/// - Next.js Pages Router: `(src/)?pages/**/*.{tsx,ts,jsx,js}` (excluding `api/` and `_app`/`_document`)
/// - SvelteKit: `(src/)?routes/**/+page.svelte`
/// - Nuxt / Vue Pages: `(src/)?pages/**/*.vue`
pub(crate) fn attach_frontend_page_route(rel_path: &str, parsed: &mut ParsedFile) {
    let Some(display_path) = derive_file_based_nav_path(rel_path) else {
        return;
    };
    let Some(nav_key) = normalize_nav_route(&display_path) else {
        return;
    };

    // Find the primary page component symbol (prefer default export, else first exported fn/class/const).
    let target_sym = parsed
        .symbols
        .iter()
        .find(|s| (s.flags & SYM_FLAG_DEFAULT_EXPORT) != 0 && s.kind != SymbolKind::Route)
        .or_else(|| {
            parsed.symbols.iter().find(|s| {
                (s.flags & SYM_FLAG_EXPORTED) != 0
                    && matches!(
                        s.kind,
                        SymbolKind::Function | SymbolKind::Class | SymbolKind::Const
                    )
            })
        })
        .map(|s| (s.name.clone(), s.line_start));

    let line = target_sym.as_ref().map_or(1, |(_, l)| *l);
    let sig = match &target_sym {
        Some((name, _)) => compact_signature(&format!("NAV_PAGE {display_path} -> {name}"), 150),
        None => compact_signature(&format!("NAV_PAGE {display_path}"), 150),
    };
    let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
    parsed.symbols.push(RawSymbol {
        name: nav_key,
        parent: None,
        kind: SymbolKind::Route,
        line_start: line,
        line_end: line,
        signature: sig,
        flags: SYM_FLAG_EXPORTED,
    });
    if let Some((name, hline)) = target_sym {
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver: None,
            callee: name,
            line: hline,
        });
    }
}

fn derive_file_based_nav_path(rel_path: &str) -> Option<String> {
    let norm = rel_path.trim_start_matches("./");

    // 1. Next.js App Router / Expo Router: `(src/)?app/**/page.{tsx,ts,jsx,js}`
    if let Some(after_app) = norm
        .strip_prefix("src/app/")
        .or_else(|| norm.strip_prefix("app/"))
    {
        for suffix in ["/page.tsx", "/page.ts", "/page.jsx", "/page.js"] {
            if let Some(dir) = after_app.strip_suffix(suffix) {
                return Some(format_clean_route_segments(dir));
            }
        }
        if matches!(after_app, "page.tsx" | "page.ts" | "page.jsx" | "page.js") {
            return Some("/".to_owned());
        }
        return None;
    }

    // 2. SvelteKit: `(src/)?routes/**/+page.svelte`
    if let Some(after_routes) = norm
        .strip_prefix("src/routes/")
        .or_else(|| norm.strip_prefix("routes/"))
    {
        if after_routes == "+page.svelte" {
            return Some("/".to_owned());
        }
        if let Some(dir) = after_routes.strip_suffix("/+page.svelte") {
            return Some(format_clean_route_segments(dir));
        }
        return None;
    }

    // 3. Next.js Pages Router & Nuxt Pages: `(src/)?pages/**/*.{tsx,ts,jsx,js,vue}`
    if let Some(after_pages) = norm
        .strip_prefix("src/pages/")
        .or_else(|| norm.strip_prefix("pages/"))
    {
        if after_pages.starts_with("api/") {
            return None;
        }
        let stem = after_pages
            .strip_suffix(".tsx")
            .or_else(|| after_pages.strip_suffix(".ts"))
            .or_else(|| after_pages.strip_suffix(".jsx"))
            .or_else(|| after_pages.strip_suffix(".js"))
            .or_else(|| after_pages.strip_suffix(".vue"))?;
        let leaf = stem.rsplit('/').next().unwrap_or(stem);
        if leaf.starts_with('_') || matches!(leaf, "404" | "500") {
            return None;
        }
        let stripped =
            stem.strip_suffix("/index")
                .unwrap_or(if stem == "index" { "" } else { stem });
        return Some(format_clean_route_segments(stripped));
    }

    None
}

fn format_clean_route_segments(raw_dir: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for seg in raw_dir.split('/') {
        if seg.is_empty() || (seg.starts_with('(') && seg.ends_with(')')) || seg.starts_with('@') {
            continue;
        }
        segs.push(seg);
    }
    if segs.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", segs.join("/"))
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
