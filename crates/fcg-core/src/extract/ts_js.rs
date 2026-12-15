use std::collections::HashMap;

use tree_sitter::{Language, Node, Parser};

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawReexport, RawSymbol, RawTypeRef,
    SymbolKind, SYM_FLAG_DEFAULT_EXPORT, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
};

pub fn extract_ts_js(lang: Lang, bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(lang, bytes);
    let ts_lang: Language = match lang {
        Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        _ => tree_sitter_javascript::LANGUAGE.into(),
    };

    let mut parser = Parser::new();
    if parser.set_language(&ts_lang).is_err() {
        return parsed;
    }
    let Some(tree) = parser.parse(bytes, None) else {
        return parsed;
    };

    let mut ctx = ExtractCtx {
        src: bytes,
        parsed: &mut parsed,
        class_route_prefix: None,
        var_types: HashMap::new(),
        class_field_types: HashMap::new(),
        current_fn_params: Vec::new(),
        tauri_wrappers: HashMap::new(),
        deferred_wrapper_calls: Vec::new(),
        file_middlewares: Vec::new(),
    };
    ctx.walk_node(tree.root_node(), None, None, 0);
    ctx.resolve_deferred_tauri_wrappers();
    parsed
}

/// Emits a `SymbolKind::Route` for Next.js App Router API/page route files
/// (`app/**/route.{ts,tsx,js,mjs}` or `src/app/**/route.{ts,tsx,js,mjs}`)
/// and wires it to exported HTTP method handlers (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`).
pub fn attach_nextjs_app_route(rel_path: &str, parsed: &mut ParsedFile) {
    let norm = rel_path.trim_start_matches("./");
    let after_app = if let Some(rest) = norm.strip_prefix("src/app/") {
        rest
    } else if let Some(rest) = norm.strip_prefix("app/") {
        rest
    } else {
        return;
    };
    let Some(dir_part) = after_app
        .strip_suffix("/route.ts")
        .or_else(|| after_app.strip_suffix("/route.tsx"))
        .or_else(|| after_app.strip_suffix("/route.js"))
        .or_else(|| after_app.strip_suffix("/route.mjs"))
    else {
        return;
    };

    let mut clean_segments: Vec<&str> = Vec::new();
    for seg in dir_part.split('/') {
        if seg.is_empty() || (seg.starts_with('(') && seg.ends_with(')')) {
            continue;
        }
        clean_segments.push(seg);
    }
    let route_path = format!("/{}", clean_segments.join("/"));

    let mut http_handlers: Vec<(String, u32)> = Vec::new();
    for sym in &parsed.symbols {
        if (sym.flags & SYM_FLAG_EXPORTED) != 0
            && matches!(
                sym.name.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
            )
        {
            http_handlers.push((sym.name.clone(), sym.line_start));
        }
    }
    if http_handlers.is_empty() {
        return;
    }
    let methods: Vec<&str> = http_handlers.iter().map(|(m, _)| m.as_str()).collect();
    let line = http_handlers[0].1;
    let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
    parsed.symbols.push(RawSymbol {
        name: route_path.clone(),
        parent: None,
        kind: SymbolKind::Route,
        line_start: line,
        line_end: line,
        signature: compact_signature(
            &format!("NEXT_ROUTE {route_path} ({})", methods.join(", ")),
            150,
        ),
        flags: SYM_FLAG_EXPORTED,
    });
    for (handler, hline) in http_handlers {
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver: None,
            callee: handler,
            line: hline,
        });
    }
}

/// Connects Next.js `middleware.{ts,js}` / `proxy.{ts,js}` `config.matcher` patterns to
/// their matched `nav:<path>` or `/api/...` routes so `fcg impact` and `fcg trace` surface
/// middleware that executes before route/page handlers.
pub fn attach_nextjs_middleware_routes(rel_path: &str, parsed: &mut ParsedFile, bytes: &[u8]) {
    let norm = rel_path.trim_start_matches("./");
    let is_mw_file = matches!(
        norm,
        "middleware.ts"
            | "middleware.js"
            | "src/middleware.ts"
            | "src/middleware.js"
            | "proxy.ts"
            | "proxy.js"
            | "src/proxy.ts"
            | "src/proxy.js"
    );
    if !is_mw_file {
        return;
    }
    let mw_sym = parsed
        .symbols
        .iter()
        .enumerate()
        .find(|(_, s)| {
            matches!(s.name.as_str(), "middleware" | "proxy")
                && matches!(s.kind, SymbolKind::Function | SymbolKind::Const)
        })
        .map(|(i, s)| {
            (
                u32::try_from(i).unwrap_or(u32::MAX),
                s.name.clone(),
                s.line_start,
            )
        });
    let Some((_, mw_name, mw_line)) = mw_sym else {
        return;
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    // Locate `matcher:` outside `//` line comments.
    let mut after_colon: Option<&str> = None;
    let mut search_from = 0usize;
    while let Some(rel_pos) = text[search_from..].find("matcher") {
        let pos = search_from + rel_pos;
        let line_start = text[..pos].rfind('\n').map_or(0, |n| n + 1);
        let prefix_on_line = text[line_start..pos].trim_start();
        let tail = &text[pos + "matcher".len()..];
        let trimmed_tail = tail.trim_start();
        if !prefix_on_line.starts_with("//") && trimmed_tail.starts_with(':') {
            after_colon = Some(trimmed_tail[1..].trim_start());
            break;
        }
        search_from = pos + "matcher".len();
    }
    let Some(after_colon) = after_colon else {
        return;
    };
    let snippet = if let Some(arr_start) = after_colon.find('[') {
        let Some(arr_end) = after_colon[arr_start..].find(']') else {
            return;
        };
        &after_colon[arr_start..arr_start + arr_end + 1]
    } else {
        after_colon.lines().next().unwrap_or("")
    };

    let mut matched_routes: Vec<String> = Vec::new();
    let mut scan = snippet;
    while let Some(q_idx) = scan.find(['"', '\'']) {
        let quote = scan.as_bytes()[q_idx] as char;
        let tail = &scan[q_idx + 1..];
        let Some(end_idx) = tail.find(quote) else {
            break;
        };
        let raw_pat = tail[..end_idx].trim();
        scan = &tail[end_idx + 1..];
        if !raw_pat.starts_with('/') || raw_pat.len() > 256 {
            continue;
        }
        // Strip Next.js wildcard suffixes like `/:path*` or `/(.*)` to get the base route prefix.
        let base = raw_pat
            .split("/:")
            .next()
            .unwrap_or(raw_pat)
            .split("/(")
            .next()
            .unwrap_or(raw_pat)
            .trim_end_matches('/');
        let clean = if base.is_empty() { "/" } else { base };
        let route_key = if clean == "/api" || clean.starts_with("/api/") {
            clean.to_owned()
        } else if let Some(nav) = crate::extract::normalize_nav_route(clean) {
            nav
        } else {
            continue;
        };
        if !matched_routes.contains(&route_key) && matched_routes.len() < 16 {
            matched_routes.push(route_key);
        }
    }

    for route_key in matched_routes {
        let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
        parsed.symbols.push(RawSymbol {
            name: route_key.clone(),
            parent: None,
            kind: SymbolKind::Route,
            line_start: mw_line,
            line_end: mw_line,
            signature: compact_signature(&format!("NEXT_MIDDLEWARE {route_key} -> {mw_name}"), 150),
            flags: SYM_FLAG_EXPORTED,
        });
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver: None,
            callee: mw_name.clone(),
            line: mw_line,
        });
    }
}

struct DeferredWrapperCall {
    caller_sym_idx: Option<u32>,
    callee: String,
    string_args: Vec<Option<String>>,
    line: u32,
}

struct ExtractCtx<'a> {
    src: &'a [u8],
    parsed: &'a mut ParsedFile,
    class_route_prefix: Option<String>,
    var_types: HashMap<String, String>,
    class_field_types: HashMap<String, String>,
    current_fn_params: Vec<String>,
    tauri_wrappers: HashMap<String, usize>,
    deferred_wrapper_calls: Vec<DeferredWrapperCall>,
    file_middlewares: Vec<(String, String)>,
}

impl<'a> ExtractCtx<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    fn line_start(node: Node<'_>) -> u32 {
        u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX)
    }

    fn line_end(node: Node<'_>) -> u32 {
        u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX)
    }

    fn sig_before_body(&self, node: Node<'_>) -> String {
        let raw = self.text(node);
        let head = raw.split('{').next().unwrap_or(raw);
        compact_signature(head, 150)
    }

    fn walk_node(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "export_statement" => {
                self.handle_export(node, enclosing_sym, parent_name, inherited_flags);
                return;
            }
            "import_statement" => {
                self.handle_import(node);
                return;
            }
            "function_declaration" | "generator_function_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Function,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    let saved_types = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    let saved_params = std::mem::take(&mut self.current_fn_params);
                    self.record_ts_param_types(node);
                    self.walk_children(node, Some(sym_idx), Some(&name), inherited_flags);
                    self.current_fn_params = saved_params;
                    if let Some(prev) = saved_types {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
            }
            "class_declaration" | "abstract_class_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Class,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.extract_class_heritage(node, sym_idx);
                    let prev_prefix = self.class_route_prefix.take();
                    let prev_fields = std::mem::take(&mut self.class_field_types);
                    self.class_route_prefix = self.extract_nestjs_controller_prefix(node);
                    // Pre-scan class fields & constructor DI (`@Inject`, `private readonly svc: BillingService`)
                    self.record_class_di_fields(node, sym_idx);
                    self.walk_children(node, Some(sym_idx), Some(&name), inherited_flags);
                    self.class_route_prefix = prev_prefix;
                    self.class_field_types = prev_fields;
                    return;
                }
            }
            "method_definition" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Method,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.maybe_record_nestjs_method_route(node, &name);
                    let saved_types = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    let saved_params = std::mem::take(&mut self.current_fn_params);
                    self.record_ts_param_types(node);
                    self.walk_children(node, Some(sym_idx), parent_name, inherited_flags);
                    self.current_fn_params = saved_params;
                    if let Some(prev) = saved_types {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
            }
            "jsx_opening_element" | "jsx_self_closing_element" => {
                self.handle_jsx_navigation(node, enclosing_sym);
            }
            "object" => {
                self.maybe_record_route_config_object(node);
            }
            "pair" => {
                if self.handle_object_pair(node, enclosing_sym, parent_name, inherited_flags) {
                    return;
                }
            }
            "interface_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::Interface,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.extract_class_heritage(node, sym_idx);
                    return;
                }
            }
            "type_alias_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sig = compact_signature(self.text(node), 150);
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        sig,
                        inherited_flags,
                    );
                    return;
                }
            }
            "enum_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::Enum,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    return;
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                self.handle_var_decl(node, enclosing_sym, parent_name, inherited_flags);
                return;
            }
            "call_expression" | "new_expression" => {
                let route_enclosing = self.handle_call(node, enclosing_sym, parent_name);
                // Detect test runner blocks like describe/it/test and propagate SYM_FLAG_IS_TEST.
                let next_flags = if self.is_test_call(node) {
                    inherited_flags | SYM_FLAG_IS_TEST
                } else {
                    inherited_flags
                };
                if let Some(route_idx) = route_enclosing {
                    // Walk receiver/function with original enclosing_sym, and inline handler args with route_idx.
                    if let Some(func) = node.child_by_field_name("function") {
                        self.walk_node(func, enclosing_sym, parent_name, next_flags);
                    }
                    if let Some(args) = node.child_by_field_name("arguments") {
                        self.walk_node(args, Some(route_idx), parent_name, next_flags);
                    }
                } else {
                    self.walk_children(node, enclosing_sym, parent_name, next_flags);
                }
                return;
            }
            _ => {}
        }

        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn walk_children(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.walk_node(child, enclosing_sym, parent_name, inherited_flags);
        }
    }

    fn push_symbol(
        &mut self,
        name: String,
        parent: Option<String>,
        kind: SymbolKind,
        node: Node<'_>,
        signature: String,
        flags: u8,
    ) -> u32 {
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        self.parsed.symbols.push(RawSymbol {
            name,
            parent,
            kind,
            line_start: Self::line_start(node),
            line_end: Self::line_end(node),
            signature,
            flags,
        });
        idx
    }

    fn handle_export(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let raw = self.text(node);
        let is_default = raw.starts_with("export default");
        let export_flags = inherited_flags
            | SYM_FLAG_EXPORTED
            | if is_default {
                SYM_FLAG_DEFAULT_EXPORT
            } else {
                0
            };

        if let Some(source_node) = node.child_by_field_name("source") {
            let spec = unquote(self.text(source_node)).to_owned();
            let mut names = Vec::new();
            let mut is_wildcard = false;
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                match child.kind() {
                    "*" => is_wildcard = true,
                    "export_clause" => {
                        let mut c2 = child.walk();
                        for spec_node in child.children(&mut c2) {
                            if spec_node.kind() == "export_specifier" {
                                let orig = spec_node
                                    .child_by_field_name("name")
                                    .map(|n| self.text(n).to_owned())
                                    .unwrap_or_default();
                                let alias = spec_node
                                    .child_by_field_name("alias")
                                    .map(|n| self.text(n).to_owned())
                                    .unwrap_or_else(|| orig.clone());
                                if !orig.is_empty() {
                                    names.push((alias, orig));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !spec.is_empty() {
                self.parsed.reexports.push(RawReexport {
                    specifier: spec,
                    names,
                    is_wildcard,
                    line: Self::line_start(node),
                });
            }
            return;
        }

        self.walk_children(node, enclosing_sym, parent_name, export_flags);
    }

    fn handle_import(&mut self, node: Node<'_>) {
        let Some(source_node) = node.child_by_field_name("source") else {
            return;
        };
        let specifier = unquote(self.text(source_node)).to_owned();
        if specifier.is_empty() {
            return;
        }
        let raw = self.text(node);
        let is_type_only = raw.starts_with("import type ");
        let mut names = Vec::new();
        let mut namespace = None;

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "import_clause" {
                self.collect_import_clause(child, &mut names, &mut namespace);
            }
        }

        self.parsed.imports.push(RawImport {
            specifier,
            names,
            namespace,
            line: Self::line_start(node),
            is_type_only,
        });
    }

    fn collect_import_clause(
        &self,
        clause: Node<'_>,
        names: &mut Vec<(String, String)>,
        namespace: &mut Option<String>,
    ) {
        let mut cursor = clause.walk();
        for child in clause.children(&mut cursor) {
            match child.kind() {
                "identifier" => {
                    let local = self.text(child).to_owned();
                    names.push((local, "default".to_owned()));
                }
                "namespace_import" => {
                    let mut c2 = child.walk();
                    for sub in child.children(&mut c2) {
                        if sub.kind() == "identifier" {
                            *namespace = Some(self.text(sub).to_owned());
                        }
                    }
                }
                "named_imports" => {
                    let mut c2 = child.walk();
                    for spec in child.children(&mut c2) {
                        if spec.kind() == "import_specifier" {
                            let orig = spec
                                .child_by_field_name("name")
                                .map(|n| self.text(n).to_owned())
                                .unwrap_or_default();
                            let local = spec
                                .child_by_field_name("alias")
                                .map(|n| self.text(n).to_owned())
                                .unwrap_or_else(|| orig.clone());
                            if !orig.is_empty() {
                                names.push((local, orig));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_var_decl(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() != "variable_declarator" {
                continue;
            }
            let Some(name_node) = child.child_by_field_name("name") else {
                continue;
            };
            if name_node.kind() != "identifier" {
                self.walk_children(child, enclosing_sym, parent_name, inherited_flags);
                continue;
            }
            let name = self.text(name_node).to_owned();
            let value = child.child_by_field_name("value");
            // Track static type from annotation (`const svc: BillingService = ...`) or `new BillingService(...)`.
            if let Some(ty_ann) = child.child_by_field_name("type") {
                let ty = extract_ts_type_name(self.text(ty_ann));
                if !ty.is_empty() {
                    self.var_types.insert(name.clone(), ty);
                }
            } else if let Some(v) = value {
                if v.kind() == "new_expression" {
                    if let Some(ctor) = v.child_by_field_name("constructor") {
                        let ty = extract_ts_type_name(self.text(ctor));
                        if !ty.is_empty() {
                            self.var_types.insert(name.clone(), ty);
                        }
                    }
                }
            }
            let is_fn = value.is_some_and(|v| {
                matches!(
                    v.kind(),
                    "arrow_function" | "function_expression" | "function"
                )
            });
            let should_record =
                is_fn || (enclosing_sym.is_none() && (inherited_flags & SYM_FLAG_EXPORTED) != 0);
            if should_record {
                let kind = if is_fn {
                    SymbolKind::Function
                } else {
                    SymbolKind::Const
                };
                let sig = self.sig_before_body(node);
                let sym_idx = self.push_symbol(
                    name.clone(),
                    parent_name.map(str::to_owned),
                    kind,
                    child,
                    sig,
                    inherited_flags,
                );
                if let Some(v) = value {
                    if is_fn {
                        let saved = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                        let saved_params = std::mem::take(&mut self.current_fn_params);
                        self.record_ts_param_types(v);
                        self.walk_node(v, Some(sym_idx), Some(&name), inherited_flags);
                        self.current_fn_params = saved_params;
                        if let Some(prev) = saved {
                            self.var_types = prev;
                        } else {
                            self.var_types.clear();
                        }
                    } else {
                        self.walk_node(v, Some(sym_idx), Some(&name), inherited_flags);
                    }
                }
            } else if let Some(v) = value {
                self.walk_node(v, enclosing_sym, parent_name, inherited_flags);
            }
        }
    }

    fn record_ts_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for child in params.children(&mut cursor) {
            if child.kind() == "identifier" {
                self.current_fn_params.push(self.text(child).to_owned());
                continue;
            }
            if !matches!(child.kind(), "required_parameter" | "optional_parameter") {
                continue;
            }
            let Some(pat) = child.child_by_field_name("pattern") else {
                continue;
            };
            if pat.kind() == "identifier" {
                let var = self.text(pat).to_owned();
                self.current_fn_params.push(var.clone());
                if let Some(ty_ann) = child.child_by_field_name("type") {
                    let ty = extract_ts_type_name(self.text(ty_ann));
                    if !ty.is_empty() {
                        self.var_types.insert(var, ty);
                    }
                }
            }
        }
    }

    fn handle_call(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
    ) -> Option<u32> {
        let func_node = if node.kind() == "new_expression" {
            node.child_by_field_name("constructor")
        } else {
            node.child_by_field_name("function")
        };
        let func = func_node?;
        let line = Self::line_start(node);
        let mut route_enclosing: Option<u32> = None;
        match func.kind() {
            "identifier" => {
                let callee = self.text(func).to_owned();
                if callee == "require" {
                    if let Some(spec) = self.first_string_arg(node) {
                        self.parsed.imports.push(RawImport {
                            specifier: spec,
                            names: Vec::new(),
                            namespace: None,
                            line,
                            is_type_only: false,
                        });
                    }
                    return None;
                }
                if matches!(callee.as_str(), "invoke" | "invokeWithTimeout") {
                    if let Some(cmd) = self.first_string_arg(node) {
                        if is_ident_name(&cmd) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: Some("__tauri__".to_owned()),
                                callee: cmd,
                                line,
                            });
                        }
                    } else if let Some(fn_name) = parent_name {
                        if let Some(arg0_ident) = self.first_ident_arg(node) {
                            if let Some(pidx) =
                                self.current_fn_params.iter().position(|p| p == &arg0_ident)
                            {
                                self.tauri_wrappers.insert(fn_name.to_owned(), pidx);
                            }
                        }
                    }
                } else if is_tauri_wrapper_name(&callee) {
                    if let Some(cmd) = self.first_string_arg(node) {
                        if is_ident_name(&cmd) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: Some("__tauri__".to_owned()),
                                callee: cmd,
                                line,
                            });
                        }
                    }
                } else if matches!(callee.as_str(), "addEventListener" | "dispatchEvent") {
                    if let Some(ridx) =
                        self.maybe_record_event_emitter(node, callee.as_str(), enclosing_sym, line)
                    {
                        route_enclosing = Some(ridx);
                    }
                } else if matches!(callee.as_str(), "emit" | "emitTo" | "listen" | "once") {
                    self.maybe_record_tauri_event(node, callee.as_str(), enclosing_sym, line);
                } else if callee == "defineAgentCapability" {
                    route_enclosing = self.maybe_record_nifra_capability(node, line);
                } else if callee == "live" {
                    self.maybe_record_nifra_live(node, parent_name, line);
                } else if callee == "publish" {
                    self.maybe_record_nifra_publish(node, enclosing_sym, line);
                } else if callee == "fetch" {
                    if let Some(raw_url) = self.first_route_arg(node) {
                        if let Some(api_path) = normalize_http_client_path(&raw_url) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: api_path,
                                line,
                            });
                        }
                    }
                } else if matches!(
                    callee.as_str(),
                    "navigate" | "redirect" | "permanentRedirect" | "goto" | "navigateTo"
                ) {
                    if let Some(raw_path) = self.first_route_arg(node) {
                        if let Some(nav_key) = crate::extract::normalize_nav_route(&raw_path) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: nav_key,
                                line,
                            });
                        }
                    }
                }
                if self.deferred_wrapper_calls.len() < 1_024
                    && !matches!(callee.as_str(), "invoke" | "invokeWithTimeout")
                    && !is_tauri_wrapper_name(&callee)
                {
                    let string_args = self.collect_positional_string_args(node, 4);
                    if string_args.iter().any(Option::is_some) {
                        self.deferred_wrapper_calls.push(DeferredWrapperCall {
                            caller_sym_idx: enclosing_sym,
                            callee: callee.clone(),
                            string_args,
                            line,
                        });
                    }
                }
                self.parsed.calls.push(RawCall {
                    caller_sym_idx: enclosing_sym,
                    receiver: None,
                    callee,
                    line,
                });
            }
            "member_expression" => {
                let receiver = func.child_by_field_name("object").and_then(|o| {
                    if o.kind() == "this" {
                        parent_name
                            .map(str::to_owned)
                            .or_else(|| Some("this".to_owned()))
                    } else if o.kind() == "identifier" {
                        let raw = self.text(o);
                        Some(
                            self.var_types
                                .get(raw)
                                .cloned()
                                .unwrap_or_else(|| raw.to_owned()),
                        )
                    } else if o.kind() == "member_expression" {
                        // Resolve DI field calls: `this.billingService.charge()` -> `BillingService`
                        let is_this = o
                            .child_by_field_name("object")
                            .is_some_and(|inner| inner.kind() == "this");
                        if is_this {
                            o.child_by_field_name("property")
                                .and_then(|p| self.class_field_types.get(self.text(p)).cloned())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });
                if let Some(prop) = func.child_by_field_name("property") {
                    let prop_name = self.text(prop);
                    if prop_name == "invoke" {
                        if let Some(cmd) = self.first_string_arg(node) {
                            if is_ident_name(&cmd) {
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: enclosing_sym,
                                    receiver: Some("__tauri__".to_owned()),
                                    callee: cmd,
                                    line,
                                });
                            }
                        }
                    } else if matches!(prop_name, "emit" | "emitTo" | "listen" | "once") {
                        self.maybe_record_tauri_event(node, prop_name, enclosing_sym, line);
                        if matches!(prop_name, "emit" | "once") {
                            if let Some(ridx) = self.maybe_record_event_emitter(
                                node,
                                prop_name,
                                enclosing_sym,
                                line,
                            ) {
                                route_enclosing = Some(ridx);
                            }
                        }
                    } else if matches!(
                        prop_name,
                        "on" | "addListener" | "addEventListener" | "subscribe" | "dispatchEvent"
                    ) {
                        if let Some(ridx) =
                            self.maybe_record_event_emitter(node, prop_name, enclosing_sym, line)
                        {
                            route_enclosing = Some(ridx);
                        }
                    } else if is_tauri_wrapper_name(prop_name) {
                        if let Some(cmd) = self.first_string_arg(node) {
                            if is_ident_name(&cmd) {
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: enclosing_sym,
                                    receiver: Some("__tauri__".to_owned()),
                                    callee: cmd,
                                    line,
                                });
                            }
                        }
                    } else if prop_name == "publish" {
                        self.maybe_record_nifra_publish(node, enclosing_sym, line);
                    } else if prop_name == "addService" && node.kind() == "call_expression" {
                        self.maybe_record_grpc_add_service(node, line);
                    }
                    // TS gRPC client stub call: `billingClient.chargeCard(...)` -> `grpc:BillingService.ChargeCard`
                    if node.kind() == "call_expression" {
                        if let Some(ref recv_ty) = receiver {
                            if recv_ty.ends_with("Client")
                                && !matches!(prop_name, "close" | "waitForReady" | "getChannel")
                            {
                                if let Some(grpc_key) =
                                    crate::extract::grpc_route_key(recv_ty, prop_name)
                                {
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: enclosing_sym,
                                        receiver: None,
                                        callee: grpc_key,
                                        line,
                                    });
                                }
                            }
                        }
                    }
                    if node.kind() == "call_expression" && is_http_route_method(prop_name) {
                        let recv_is_http_client = receiver.as_deref().is_some_and(|r| {
                            let lower = r.to_ascii_lowercase();
                            matches!(lower.as_str(), "axios" | "ky" | "got" | "http" | "api")
                                || lower.ends_with("client")
                                || lower.ends_with("http")
                        });
                        if recv_is_http_client {
                            if let Some(raw_url) = self.first_route_arg(node) {
                                if let Some(api_path) = normalize_http_client_path(&raw_url) {
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: enclosing_sym,
                                        receiver: None,
                                        callee: api_path,
                                        line,
                                    });
                                }
                            }
                            if matches!(
                                prop_name,
                                "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
                            ) {
                                self.maybe_record_nifra_client_call(func, enclosing_sym, line);
                            }
                        } else if prop_name == "use" {
                            let skip_non_http = receiver.as_deref().is_some_and(|r| {
                                matches!(
                                    r.to_ascii_lowercase().as_str(),
                                    "react"
                                        | "vue"
                                        | "pinia"
                                        | "chai"
                                        | "dayjs"
                                        | "moment"
                                        | "i18next"
                                        | "unified"
                                        | "remark"
                                        | "rehype"
                                )
                            });
                            if !skip_non_http {
                                self.maybe_record_middleware_use(node);
                                if let Some(ridx) =
                                    self.maybe_record_http_route(node, prop_name, line)
                                {
                                    route_enclosing = Some(ridx);
                                }
                            }
                        } else if let Some(ridx) =
                            self.maybe_record_http_route(node, prop_name, line)
                        {
                            route_enclosing = Some(ridx);
                        } else if matches!(
                            prop_name,
                            "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
                        ) {
                            // Nifra typed client call: e.g. `api.users({ id: "42" }).get()`
                            self.maybe_record_nifra_client_call(func, enclosing_sym, line);
                        }
                    }
                    if node.kind() == "call_expression"
                        && matches!(prop_name, "push" | "replace" | "navigate" | "prefetch")
                    {
                        let recv_is_router = receiver.as_deref().is_some_and(|r| {
                            let lower = r.to_ascii_lowercase();
                            lower.contains("router")
                                || lower.contains("nav")
                                || lower.contains("history")
                                || lower.contains("location")
                        });
                        if recv_is_router {
                            if let Some(raw_path) = self.first_route_arg(node) {
                                if let Some(nav_key) =
                                    crate::extract::normalize_nav_route(&raw_path)
                                {
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: enclosing_sym,
                                        receiver: None,
                                        callee: nav_key,
                                        line,
                                    });
                                }
                            }
                        }
                    }
                    if node.kind() == "call_expression"
                        && matches!(
                            prop_name,
                            "useQuery"
                                | "useMutation"
                                | "useSuspenseQuery"
                                | "useInfiniteQuery"
                                | "mutate"
                                | "query"
                        )
                    {
                        self.maybe_record_trpc_client_call(func, enclosing_sym, line);
                    }
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver,
                        callee: prop_name.to_owned(),
                        line,
                    });
                }
            }
            "import" => {
                if let Some(spec) = self.first_string_arg(node) {
                    self.parsed.imports.push(RawImport {
                        specifier: spec,
                        names: Vec::new(),
                        namespace: None,
                        line,
                        is_type_only: false,
                    });
                }
            }
            _ => {}
        }

        // Also record bare identifier callback arguments (e.g. `.map(withToolMeta)`).
        if node.kind() == "call_expression" {
            if let Some(args) = node.child_by_field_name("arguments") {
                let mut cursor = args.walk();
                for arg in args.children(&mut cursor) {
                    if arg.kind() == "identifier" {
                        let name = self.text(arg);
                        if !matches!(
                            name,
                            "undefined" | "null" | "true" | "false" | "this" | "arguments"
                        ) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: name.to_owned(),
                                line: Self::line_start(arg),
                            });
                        }
                    }
                }
            }
        }
        route_enclosing
    }

    fn resolve_deferred_tauri_wrappers(&mut self) {
        if self.tauri_wrappers.is_empty() || self.deferred_wrapper_calls.is_empty() {
            return;
        }
        let calls = std::mem::take(&mut self.deferred_wrapper_calls);
        for call in calls {
            if let Some(&param_idx) = self.tauri_wrappers.get(&call.callee) {
                if let Some(Some(cmd)) = call.string_args.get(param_idx) {
                    if is_ident_name(cmd) {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: call.caller_sym_idx,
                            receiver: Some("__tauri__".to_owned()),
                            callee: cmd.clone(),
                            line: call.line,
                        });
                    }
                }
            }
        }
    }

    fn first_ident_arg(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if matches!(child.kind(), "(" | ")" | ",") {
                continue;
            }
            if child.kind() == "identifier" {
                return Some(self.text(child).to_owned());
            }
            break;
        }
        None
    }

    fn collect_positional_string_args(
        &self,
        call_node: Node<'_>,
        max_args: usize,
    ) -> Vec<Option<String>> {
        let mut out = Vec::new();
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return out;
        };
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if matches!(child.kind(), "(" | ")" | ",") {
                continue;
            }
            if out.len() >= max_args {
                break;
            }
            if child.kind() == "string" {
                let s = unquote(self.text(child));
                out.push((!s.is_empty()).then(|| s.to_owned()));
            } else {
                out.push(None);
            }
        }
        out
    }

    fn maybe_record_middleware_use(&mut self, call_node: Node<'_>) {
        if self.file_middlewares.len() >= 32 {
            return;
        }
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut prefix = String::new();
        let mut arg_idx = 0usize;
        let mut cursor = args.walk();
        for arg in args.children(&mut cursor) {
            if matches!(arg.kind(), "(" | ")" | ",") {
                continue;
            }
            if self.file_middlewares.len() >= 32 {
                break;
            }
            match arg.kind() {
                "string" if arg_idx == 0 => {
                    let s = unquote(self.text(arg));
                    if s.starts_with('/') && s.len() <= 256 {
                        prefix = s.trim_end_matches('/').to_owned();
                    }
                }
                "identifier" => {
                    let name = self.text(arg);
                    if !matches!(name, "undefined" | "null" | "true" | "false") {
                        self.file_middlewares
                            .push((prefix.clone(), name.to_owned()));
                    }
                }
                "member_expression" => {
                    if let Some(prop) = arg.child_by_field_name("property") {
                        let name = self.text(prop);
                        if !name.is_empty() {
                            self.file_middlewares
                                .push((prefix.clone(), name.to_owned()));
                        }
                    }
                }
                _ => {}
            }
            arg_idx += 1;
        }
    }

    /// Connects JS/TS EventEmitter / EventTarget / PubSub listeners (`on`, `once`, `addListener`,
    /// `addEventListener`, `subscribe`) and emitters (`emit`, `dispatchEvent`) via `event:<name>`.
    fn maybe_record_event_emitter(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        enclosing_sym: Option<u32>,
        line: u32,
    ) -> Option<u32> {
        let ev_name = if method == "dispatchEvent" {
            self.extract_custom_event_name(call_node)?
        } else {
            self.first_string_arg(call_node)?
        };
        let ev = ev_name.trim();
        if ev.is_empty() || ev.len() > 128 || is_noisy_dom_event(ev) {
            return None;
        }
        let event_sym = format!("event:{ev}");
        if matches!(method, "emit" | "dispatchEvent") {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: event_sym,
                line,
            });
            return None;
        }

        let route_idx = self.push_symbol(
            event_sym,
            None,
            SymbolKind::Route,
            call_node,
            compact_signature(&format!("EVENT_LISTENER {ev}"), 150),
            SYM_FLAG_EXPORTED,
        );
        if let Some(args) = call_node.child_by_field_name("arguments") {
            let mut cursor = args.walk();
            for arg in args.children(&mut cursor) {
                match arg.kind() {
                    "identifier" => {
                        let name = self.text(arg);
                        if !matches!(name, "undefined" | "null" | "true" | "false") {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(route_idx),
                                receiver: None,
                                callee: name.to_owned(),
                                line,
                            });
                        }
                    }
                    "member_expression" => {
                        if let Some(prop) = arg.child_by_field_name("property") {
                            let recv = arg.child_by_field_name("object").and_then(|o| {
                                (o.kind() == "identifier").then(|| self.text(o).to_owned())
                            });
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(route_idx),
                                receiver: recv,
                                callee: self.text(prop).to_owned(),
                                line,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(route_idx)
    }

    fn extract_custom_event_name(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if child.kind() == "new_expression" {
                if let Some(ev) = self.first_string_arg(child) {
                    return Some(ev);
                }
            } else if child.kind() == "string" {
                let s = unquote(self.text(child));
                if !s.is_empty() {
                    return Some(s.to_owned());
                }
            }
        }
        None
    }

    fn maybe_record_tauri_event(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(ev) = self.first_string_arg(call_node) else {
            return;
        };
        if !is_ident_name(&ev) {
            return;
        }
        let event_sym = format!("tauri:event:{ev}");
        if matches!(method, "listen" | "once") {
            let route_idx = self.push_symbol(
                event_sym,
                None,
                SymbolKind::Route,
                call_node,
                compact_signature(&format!("TAURI_EVENT {ev}"), 150),
                SYM_FLAG_EXPORTED,
            );
            if let Some(args) = call_node.child_by_field_name("arguments") {
                let mut cursor = args.walk();
                for arg in args.children(&mut cursor) {
                    if arg.kind() == "identifier" {
                        let name = self.text(arg);
                        if !matches!(name, "undefined" | "null" | "true" | "false") {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(route_idx),
                                receiver: None,
                                callee: name.to_owned(),
                                line,
                            });
                        }
                    }
                }
            }
        } else {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: event_sym,
                line,
            });
        }
    }

    fn maybe_record_http_route(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        line: u32,
    ) -> Option<u32> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let mut route_path: Option<String> = None;
        let mut handlers: Vec<(Option<String>, String)> = Vec::new();
        for arg in args.children(&mut cursor) {
            if route_path.is_none() {
                if arg.kind() == "string" {
                    let s = unquote(self.text(arg));
                    if s.starts_with('/') {
                        route_path = Some(s.to_owned());
                    } else {
                        return None;
                    }
                }
                continue;
            }
            match arg.kind() {
                "identifier" => {
                    let name = self.text(arg);
                    if !matches!(name, "undefined" | "null" | "true" | "false") {
                        handlers.push((None, name.to_owned()));
                    }
                }
                "member_expression" => {
                    if let Some(prop) = arg.child_by_field_name("property") {
                        let recv = arg.child_by_field_name("object").and_then(|o| {
                            (o.kind() == "identifier").then(|| self.text(o).to_owned())
                        });
                        handlers.push((recv, self.text(prop).to_owned()));
                    }
                }
                _ => {}
            }
        }
        let route_path = route_path?;
        let mut matched_mws: Vec<String> = Vec::new();
        if method != "use" {
            for (prefix, mw) in &self.file_middlewares {
                if (prefix.is_empty()
                    || route_path == *prefix
                    || route_path.starts_with(&format!("{prefix}/")))
                    && !matched_mws.contains(mw)
                    && !handlers.iter().any(|(_, h)| h == mw)
                {
                    matched_mws.push(mw.clone());
                }
            }
        }
        let method_upper = method.to_ascii_uppercase();
        let sig = if handlers.is_empty() && matched_mws.is_empty() {
            format!("{method_upper} {route_path}")
        } else {
            let mut all_names: Vec<&str> = matched_mws.iter().map(String::as_str).collect();
            all_names.extend(handlers.iter().map(|(_, h)| h.as_str()));
            compact_signature(
                &format!("{method_upper} {route_path} -> {}", all_names.join(" -> ")),
                150,
            )
        };
        let route_sym_idx = self.push_symbol(
            route_path,
            None,
            SymbolKind::Route,
            call_node,
            sig,
            SYM_FLAG_EXPORTED,
        );
        for mw in matched_mws {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_sym_idx),
                receiver: None,
                callee: mw,
                line,
            });
        }
        for (recv, handler) in handlers {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_sym_idx),
                receiver: recv,
                callee: handler,
                line,
            });
        }
        Some(route_sym_idx)
    }

    // -------------------------------------------------------------------------
    // NestJS decorators (@Controller + @Get/@Post/@Put/@Patch/@Delete/@All)
    // -------------------------------------------------------------------------

    fn collect_decorators<'n>(&self, node: Node<'n>, check_export_parent: bool) -> Vec<Node<'n>> {
        let mut out = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "decorator" {
                out.push(child);
            }
        }
        let mut prev = node.prev_named_sibling();
        while let Some(sib) = prev {
            if sib.kind() == "decorator" {
                out.push(sib);
                prev = sib.prev_named_sibling();
            } else {
                break;
            }
        }
        if check_export_parent {
            if let Some(parent) = node.parent() {
                if parent.kind() == "export_statement" {
                    let mut pcur = parent.walk();
                    for child in parent.children(&mut pcur) {
                        if child.kind() == "decorator" {
                            out.push(child);
                        }
                    }
                }
            }
        }
        out
    }

    fn parse_decorator(&self, dec: Node<'_>) -> Option<(String, Option<String>)> {
        let mut cursor = dec.walk();
        for child in dec.children(&mut cursor) {
            match child.kind() {
                "call_expression" => {
                    let func = child.child_by_field_name("function")?;
                    let name = self.text(func).trim().to_owned();
                    let arg = self.first_string_arg(child);
                    return Some((name, arg));
                }
                "identifier" => {
                    return Some((self.text(child).trim().to_owned(), None));
                }
                _ => {}
            }
        }
        None
    }

    fn extract_nestjs_controller_prefix(&self, class_node: Node<'_>) -> Option<String> {
        for dec in self.collect_decorators(class_node, true) {
            if let Some((name, arg)) = self.parse_decorator(dec) {
                if name == "Controller" {
                    return Some(arg.unwrap_or_default());
                }
            }
        }
        None
    }

    fn maybe_record_nestjs_method_route(&mut self, method_node: Node<'_>, method_name: &str) {
        let decorators = self.collect_decorators(method_node, false);
        if decorators.is_empty() {
            return;
        }
        let prefix = self.class_route_prefix.clone().unwrap_or_default();
        let line = Self::line_start(method_node);
        for dec in decorators {
            let Some((dec_name, arg)) = self.parse_decorator(dec) else {
                continue;
            };
            if !matches!(
                dec_name.as_str(),
                "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" | "All"
            ) {
                continue;
            }
            let sub = arg.as_deref().unwrap_or("");
            let full_path = join_route_path(&prefix, sub);
            let method_upper = dec_name.to_ascii_uppercase();
            let route_idx = self.push_symbol(
                full_path.clone(),
                None,
                SymbolKind::Route,
                method_node,
                compact_signature(
                    &format!("NEST_{method_upper} {full_path} -> {method_name}"),
                    150,
                ),
                SYM_FLAG_EXPORTED,
            );
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: method_name.to_owned(),
                line,
            });
        }
    }

    // -------------------------------------------------------------------------
    // GraphQL TS/JS Resolvers & tRPC Router Procedures (object literal pairs)
    // -------------------------------------------------------------------------

    fn handle_object_pair(
        &mut self,
        pair: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) -> bool {
        let Some(key_node) = pair.child_by_field_name("key") else {
            return false;
        };
        let Some(val_node) = pair.child_by_field_name("value") else {
            return false;
        };
        let key = unquote(self.text(key_node));

        // 1. GraphQL resolver maps: `Query: { user: getUser, ... }`
        if matches!(key, "Query" | "Mutation" | "Subscription") && val_node.kind() == "object" {
            self.extract_graphql_resolver_map(key, val_node, parent_name, inherited_flags);
            return true;
        }

        // 2. tRPC router procedures: `getUser: publicProcedure.input(...).query(findUser)`
        if is_ident_name(key) && val_node.kind() == "call_expression" {
            if let Some(trpc_kind) = self.detect_trpc_procedure(val_node) {
                let route_name = format!("trpc:{key}");
                let line = Self::line_start(pair);
                let route_idx = self.push_symbol(
                    route_name,
                    None,
                    SymbolKind::Route,
                    pair,
                    compact_signature(
                        &format!("TRPC_{} {key}", trpc_kind.to_ascii_uppercase()),
                        150,
                    ),
                    SYM_FLAG_EXPORTED,
                );
                if let Some(args) = val_node.child_by_field_name("arguments") {
                    let mut acur = args.walk();
                    for arg in args.children(&mut acur) {
                        match arg.kind() {
                            "identifier" => {
                                let name = self.text(arg);
                                if !matches!(name, "undefined" | "null" | "true" | "false") {
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: Some(route_idx),
                                        receiver: None,
                                        callee: name.to_owned(),
                                        line,
                                    });
                                }
                            }
                            "member_expression" => {
                                if let Some(prop) = arg.child_by_field_name("property") {
                                    let recv = arg.child_by_field_name("object").and_then(|o| {
                                        (o.kind() == "identifier").then(|| self.text(o).to_owned())
                                    });
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: Some(route_idx),
                                        receiver: recv,
                                        callee: self.text(prop).to_owned(),
                                        line,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                self.walk_node(val_node, Some(route_idx), parent_name, inherited_flags);
                let _ = enclosing_sym;
                return true;
            }
        }

        false
    }

    fn extract_graphql_resolver_map(
        &mut self,
        op_type: &str,
        obj_node: Node<'_>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut cursor = obj_node.walk();
        for child in obj_node.children(&mut cursor) {
            match child.kind() {
                "pair" => {
                    let Some(k) = child.child_by_field_name("key") else {
                        continue;
                    };
                    let Some(v) = child.child_by_field_name("value") else {
                        continue;
                    };
                    let field = unquote(self.text(k));
                    if !is_ident_name(field) {
                        continue;
                    }
                    let line = Self::line_start(child);
                    let route_idx = self.push_symbol(
                        format!("gql:{op_type}.{field}"),
                        None,
                        SymbolKind::Route,
                        child,
                        compact_signature(&format!("GQL_RESOLVER {op_type}.{field}"), 150),
                        SYM_FLAG_EXPORTED,
                    );
                    match v.kind() {
                        "identifier" => {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(route_idx),
                                receiver: None,
                                callee: self.text(v).to_owned(),
                                line,
                            });
                        }
                        "member_expression" => {
                            if let Some(prop) = v.child_by_field_name("property") {
                                let recv = v.child_by_field_name("object").and_then(|o| {
                                    (o.kind() == "identifier").then(|| self.text(o).to_owned())
                                });
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: Some(route_idx),
                                    receiver: recv,
                                    callee: self.text(prop).to_owned(),
                                    line,
                                });
                            }
                        }
                        _ => {
                            self.walk_node(v, Some(route_idx), parent_name, inherited_flags);
                        }
                    }
                }
                "method_definition" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let field = self.text(name_node).to_owned();
                        if is_ident_name(&field) {
                            let route_idx = self.push_symbol(
                                format!("gql:{op_type}.{field}"),
                                None,
                                SymbolKind::Route,
                                child,
                                compact_signature(&format!("GQL_RESOLVER {op_type}.{field}"), 150),
                                SYM_FLAG_EXPORTED,
                            );
                            self.walk_children(
                                child,
                                Some(route_idx),
                                parent_name,
                                inherited_flags,
                            );
                        }
                    }
                }
                "shorthand_property_identifier" => {
                    let field = self.text(child);
                    if is_ident_name(field) {
                        let line = Self::line_start(child);
                        let route_idx = self.push_symbol(
                            format!("gql:{op_type}.{field}"),
                            None,
                            SymbolKind::Route,
                            child,
                            compact_signature(&format!("GQL_RESOLVER {op_type}.{field}"), 150),
                            SYM_FLAG_EXPORTED,
                        );
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: field.to_owned(),
                            line,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn detect_trpc_procedure(&self, call_node: Node<'_>) -> Option<&'static str> {
        let func = call_node.child_by_field_name("function")?;
        if func.kind() != "member_expression" {
            return None;
        }
        let prop = self.text(func.child_by_field_name("property")?);
        let kind = match prop {
            "query" => "query",
            "mutation" => "mutation",
            "subscription" => "subscription",
            _ => return None,
        };
        let chain_text = self.text(func.child_by_field_name("object")?);
        if chain_text.contains("Procedure") || chain_text.contains(".procedure") {
            Some(kind)
        } else {
            None
        }
    }

    fn maybe_record_trpc_client_call(
        &mut self,
        member_func: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(obj) = member_func.child_by_field_name("object") else {
            return;
        };
        if obj.kind() != "member_expression" {
            return;
        }
        let Some(proc_prop) = obj.child_by_field_name("property") else {
            return;
        };
        let proc_name = self.text(proc_prop);
        if !is_ident_name(proc_name) {
            return;
        }
        let mut root = obj;
        while root.kind() == "member_expression" {
            let Some(next) = root.child_by_field_name("object") else {
                break;
            };
            root = next;
        }
        let root_name = self.text(root).to_ascii_lowercase();
        if matches!(root_name.as_str(), "trpc" | "trpcclient" | "api" | "utils")
            || root_name.ends_with("trpc")
        {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: format!("trpc:{proc_name}"),
                line,
            });
        }
    }

    // -------------------------------------------------------------------------
    // Nifra Framework Bridges
    //   1. Typed client: `api.users({ id: "42" }).get()` -> `"/users/:id"`
    //   2. Agent capabilities: `defineAgentCapability({ name, execute, ... })`
    //   3. Live refresh: `live("key")` <-> `publish("key")`
    // -------------------------------------------------------------------------

    fn maybe_record_nifra_client_call(
        &mut self,
        member_func: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(mut cur) = member_func.child_by_field_name("object") else {
            return;
        };
        let mut segments: Vec<String> = Vec::new();
        let mut root_ident: Option<String> = None;

        for _ in 0..16 {
            match cur.kind() {
                "member_expression" => {
                    if let Some(prop) = cur.child_by_field_name("property") {
                        segments.push(self.text(prop).to_owned());
                    }
                    if let Some(obj) = cur.child_by_field_name("object") {
                        cur = obj;
                    } else {
                        break;
                    }
                }
                "call_expression" => {
                    let mut param_keys: Vec<String> = Vec::new();
                    if let Some(args) = cur.child_by_field_name("arguments") {
                        let mut acur = args.walk();
                        for arg in args.children(&mut acur) {
                            if arg.kind() == "object" {
                                let mut ocur = arg.walk();
                                for entry in arg.children(&mut ocur) {
                                    match entry.kind() {
                                        "pair" => {
                                            if let Some(k) = entry.child_by_field_name("key") {
                                                let key = unquote(self.text(k));
                                                if is_ident_name(key) {
                                                    param_keys.push(format!(":{key}"));
                                                }
                                            }
                                        }
                                        "shorthand_property_identifier" => {
                                            let key = self.text(entry);
                                            if is_ident_name(key) {
                                                param_keys.push(format!(":{key}"));
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                break;
                            }
                        }
                    }
                    for pk in param_keys.into_iter().rev() {
                        segments.push(pk);
                    }
                    let Some(callee) = cur.child_by_field_name("function") else {
                        break;
                    };
                    if callee.kind() == "member_expression" {
                        if let Some(prop) = callee.child_by_field_name("property") {
                            segments.push(self.text(prop).to_owned());
                        }
                        if let Some(obj) = callee.child_by_field_name("object") {
                            cur = obj;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                "identifier" => {
                    root_ident = Some(self.text(cur).to_owned());
                    break;
                }
                _ => break,
            }
        }

        if segments.is_empty() {
            return;
        }
        let Some(root) = root_ident else {
            return;
        };
        let root_lower = root.to_ascii_lowercase();
        if !matches!(root_lower.as_str(), "api" | "client")
            && !root_lower.ends_with("api")
            && !root_lower.ends_with("client")
        {
            return;
        }
        segments.reverse();
        let route_path = format!("/{}", segments.join("/"));
        self.parsed.calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver: None,
            callee: route_path,
            line,
        });
    }

    fn maybe_record_nifra_capability(&mut self, call_node: Node<'_>, line: u32) -> Option<u32> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut acur = args.walk();
        let obj = args.children(&mut acur).find(|c| c.kind() == "object")?;

        let mut cap_name: Option<String> = None;
        let mut handlers: Vec<(Option<String>, String)> = Vec::new();

        let mut ocur = obj.walk();
        for entry in obj.children(&mut ocur) {
            if entry.kind() != "pair" {
                continue;
            }
            let Some(k) = entry.child_by_field_name("key") else {
                continue;
            };
            let Some(v) = entry.child_by_field_name("value") else {
                continue;
            };
            let key = unquote(self.text(k));
            if key == "name" && v.kind() == "string" {
                let s = unquote(self.text(v));
                if !s.is_empty() {
                    cap_name = Some(s.to_owned());
                }
            } else if matches!(key, "execute" | "predict" | "reconcile") {
                match v.kind() {
                    "identifier" => {
                        handlers.push((None, self.text(v).to_owned()));
                    }
                    "member_expression" => {
                        if let Some(prop) = v.child_by_field_name("property") {
                            let recv = v.child_by_field_name("object").and_then(|o| {
                                (o.kind() == "identifier").then(|| self.text(o).to_owned())
                            });
                            handlers.push((recv, self.text(prop).to_owned()));
                        }
                    }
                    _ => {}
                }
            }
        }

        let name = cap_name?;
        let cap_sym = format!("nifra:cap:{name}");
        let route_idx = self.push_symbol(
            cap_sym,
            None,
            SymbolKind::Route,
            call_node,
            compact_signature(&format!("NIFRA_CAPABILITY {name}"), 150),
            SYM_FLAG_EXPORTED,
        );
        for (recv, handler) in handlers {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: recv,
                callee: handler,
                line,
            });
        }
        Some(route_idx)
    }

    fn maybe_record_nifra_live(
        &mut self,
        call_node: Node<'_>,
        parent_name: Option<&str>,
        line: u32,
    ) {
        let Some(key) = self.first_string_arg(call_node) else {
            return;
        };
        if key.is_empty() {
            return;
        }
        let live_sym = format!("nifra:live:{key}");
        let route_idx = self.push_symbol(
            live_sym,
            None,
            SymbolKind::Route,
            call_node,
            compact_signature(&format!("NIFRA_LIVE {key}"), 150),
            SYM_FLAG_EXPORTED,
        );
        if let Some(loader) = parent_name {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: loader.to_owned(),
                line,
            });
        }
    }

    fn maybe_record_nifra_publish(
        &mut self,
        call_node: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(key) = self.first_string_arg(call_node) else {
            return;
        };
        if key.is_empty() {
            return;
        }
        self.parsed.calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver: None,
            callee: format!("nifra:live:{key}"),
            line,
        });
    }

    fn first_string_arg(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if child.kind() == "string" {
                let s = unquote(self.text(child));
                if !s.is_empty() {
                    return Some(s.to_owned());
                }
            }
        }
        None
    }

    /// Extracts the first string or template-string route argument (e.g. `"/settings"` or `` `/users/${id}` ``).
    fn first_route_arg(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if let Some(route) = self.extract_route_string(child) {
                return Some(route);
            }
            if child.kind() == "object" {
                // Support `router.push({ pathname: "/settings" })` and `router.push({ path: "/settings" })`
                let mut ocur = child.walk();
                for entry in child.children(&mut ocur) {
                    if entry.kind() == "pair" {
                        if let (Some(k), Some(v)) = (
                            entry.child_by_field_name("key"),
                            entry.child_by_field_name("value"),
                        ) {
                            if matches!(unquote(self.text(k)), "pathname" | "path" | "to") {
                                if let Some(route) = self.extract_route_string(v) {
                                    return Some(route);
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Extracts a route string from a string literal, template string (replacing `${...}` with `:*`),
    /// or JSX expression container wrapping one.
    fn extract_route_string(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "string" => {
                let s = unquote(self.text(node));
                (!s.is_empty()).then(|| s.to_owned())
            }
            "template_string" => {
                let raw = unquote(self.text(node));
                if raw.is_empty() {
                    return None;
                }
                // Replace `${...}` interpolations with `:*` so `/users/${id}` normalizes to `nav:/users/:*`.
                let mut out = String::with_capacity(raw.len());
                let mut rest = raw;
                while let Some(start) = rest.find("${") {
                    out.push_str(&rest[..start]);
                    out.push_str(":*");
                    if let Some(end) = rest[start + 2..].find('}') {
                        rest = &rest[start + 2 + end + 1..];
                    } else {
                        rest = "";
                        break;
                    }
                }
                out.push_str(rest);
                (!out.is_empty()).then_some(out)
            }
            "jsx_expression" => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if matches!(child.kind(), "{" | "}") {
                        continue;
                    }
                    if let Some(route) = self.extract_route_string(child) {
                        return Some(route);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Extracts frontend navigation links (`<Link href="/..."/>`, `<NavLink to="/..."/>`,
    /// `<a href="/..."/>`, `<Navigate to="/..."/>`) and declarative React Router `<Route>` definitions.
    fn handle_jsx_navigation(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let tag_name = self.text(name_node);
        let leaf_tag = tag_name.rsplit('.').next().unwrap_or(tag_name);
        let line = Self::line_start(node);

        if leaf_tag == "Route" {
            let mut path_raw: Option<String> = None;
            let mut targets: Vec<String> = Vec::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() != "jsx_attribute" {
                    continue;
                }
                let Some((attr_name, attr_val)) = self.jsx_attr_pair(child) else {
                    continue;
                };
                match attr_name {
                    "path" => {
                        path_raw = self.extract_route_string(attr_val);
                    }
                    "element" | "Component" | "component" => {
                        self.collect_route_component_targets(attr_val, &mut targets, 0);
                    }
                    _ => {}
                }
            }
            if let Some(raw_path) = path_raw {
                if let Some(nav_key) = crate::extract::normalize_nav_route(&raw_path) {
                    let sig = if targets.is_empty() {
                        compact_signature(&format!("ROUTE {raw_path}"), 150)
                    } else {
                        compact_signature(
                            &format!("ROUTE {raw_path} -> {}", targets.join(", ")),
                            150,
                        )
                    };
                    let route_idx = self.push_symbol(
                        nav_key,
                        None,
                        SymbolKind::Route,
                        node,
                        sig,
                        SYM_FLAG_EXPORTED,
                    );
                    for target in targets {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: target,
                            line,
                        });
                    }
                }
            }
            return;
        }

        if matches!(
            leaf_tag,
            "Link" | "NavLink" | "NuxtLink" | "RouterLink" | "Navigate" | "Redirect" | "a"
        ) {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() != "jsx_attribute" {
                    continue;
                }
                let Some((attr_name, attr_val)) = self.jsx_attr_pair(child) else {
                    continue;
                };
                if matches!(attr_name, "href" | "to") {
                    if let Some(raw_path) = self.extract_route_string(attr_val) {
                        if let Some(nav_key) = crate::extract::normalize_nav_route(&raw_path) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: nav_key,
                                line,
                            });
                        }
                    }
                }
            }
        }
    }

    /// Detects React Router / Vue Router / TanStack Router route config objects:
    /// `{ path: "/settings", element: <SettingsPage /> }` or `{ path: "/settings", component: SettingsView }`.
    fn maybe_record_route_config_object(&mut self, obj_node: Node<'_>) {
        let mut path_raw: Option<String> = None;
        let mut targets: Vec<String> = Vec::new();
        let mut cursor = obj_node.walk();
        for child in obj_node.children(&mut cursor) {
            if child.kind() != "pair" {
                continue;
            }
            let (Some(k), Some(v)) = (
                child.child_by_field_name("key"),
                child.child_by_field_name("value"),
            ) else {
                continue;
            };
            match unquote(self.text(k)) {
                "path" => {
                    path_raw = self.extract_route_string(v);
                }
                "element" | "Component" | "component" => {
                    self.collect_route_component_targets(v, &mut targets, 0);
                }
                _ => {}
            }
        }
        let Some(raw_path) = path_raw else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let Some(nav_key) = crate::extract::normalize_nav_route(&raw_path) else {
            return;
        };
        let line = Self::line_start(obj_node);
        let sig = compact_signature(&format!("ROUTE {raw_path} -> {}", targets.join(", ")), 150);
        let route_idx = self.push_symbol(
            nav_key,
            None,
            SymbolKind::Route,
            obj_node,
            sig,
            SYM_FLAG_EXPORTED,
        );
        for target in targets {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: target,
                line,
            });
        }
    }

    fn jsx_attr_pair<'n>(&self, attr_node: Node<'n>) -> Option<(&'a str, Node<'n>)> {
        let mut name: Option<&'a str> = None;
        let mut value: Option<Node<'n>> = None;
        let mut cursor = attr_node.walk();
        for child in attr_node.children(&mut cursor) {
            match child.kind() {
                "property_identifier" | "jsx_namespace_name" if name.is_none() => {
                    name = Some(self.text(child));
                }
                "=" => {}
                _ if name.is_some() && value.is_none() => {
                    value = Some(child);
                }
                _ => {}
            }
        }
        Some((name?, value?))
    }

    fn collect_route_component_targets(&self, node: Node<'_>, out: &mut Vec<String>, depth: u8) {
        if depth > 6 || out.len() >= 4 {
            return;
        }
        match node.kind() {
            "identifier" => {
                let name = self.text(node);
                if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    && !out.iter().any(|existing| existing == name)
                {
                    out.push(name.to_owned());
                }
            }
            "jsx_self_closing_element" | "jsx_opening_element" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let raw = self.text(name_node);
                    let leaf = raw.rsplit('.').next().unwrap_or(raw);
                    if leaf.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && !out.iter().any(|existing| existing == leaf)
                    {
                        out.push(leaf.to_owned());
                    }
                }
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if out.len() >= 4 {
                        break;
                    }
                    self.collect_route_component_targets(child, out, depth + 1);
                }
            }
        }
    }

    fn is_test_call(&self, node: Node<'_>) -> bool {
        let Some(func) = node.child_by_field_name("function") else {
            return false;
        };
        matches!(self.text(func), "describe" | "it" | "test" | "suite")
    }

    /// Records class fields and constructor DI parameters (`@Injectable`, `@Inject`,
    /// `private readonly billing: BillingService`) for `this.<field>.method()` resolution
    /// and class-level DI dependency edges.
    fn record_class_di_fields(&mut self, class_node: Node<'_>, class_sym_idx: u32) {
        let Some(body) = class_node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        for member in body.children(&mut cursor) {
            match member.kind() {
                "public_field_definition" | "property_definition" => {
                    let Some(name_node) = member.child_by_field_name("name") else {
                        continue;
                    };
                    let field_name = self.text(name_node).trim().to_owned();
                    let ty = member
                        .child_by_field_name("type")
                        .map(|t| extract_ts_type_name(self.text(t)))
                        .unwrap_or_default();
                    if !field_name.is_empty() && !ty.is_empty() {
                        self.class_field_types.insert(field_name, ty.clone());
                        let raw = self.text(member);
                        if raw.contains("@Inject") || raw.contains("readonly ") {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(class_sym_idx),
                                receiver: None,
                                callee: ty,
                                line: Self::line_start(member),
                            });
                        }
                    }
                }
                "method_definition" => {
                    let is_ctor = member
                        .child_by_field_name("name")
                        .is_some_and(|n| self.text(n) == "constructor");
                    if !is_ctor {
                        continue;
                    }
                    let Some(params) = member.child_by_field_name("parameters") else {
                        continue;
                    };
                    let mut pcur = params.walk();
                    for param in params.children(&mut pcur) {
                        if !matches!(param.kind(), "required_parameter" | "optional_parameter") {
                            continue;
                        }
                        let Some(pat) = param.child_by_field_name("pattern") else {
                            continue;
                        };
                        let Some(ty_node) = param.child_by_field_name("type") else {
                            continue;
                        };
                        if pat.kind() != "identifier" {
                            continue;
                        }
                        let field_name = self.text(pat).to_owned();
                        let ty = extract_ts_type_name(self.text(ty_node));
                        if field_name.is_empty() || ty.is_empty() {
                            continue;
                        }
                        let raw_param = self.text(param);
                        let is_di_param = raw_param.contains("private ")
                            || raw_param.contains("protected ")
                            || raw_param.contains("public ")
                            || raw_param.contains("readonly ")
                            || raw_param.contains("@Inject");
                        if is_di_param {
                            self.class_field_types.insert(field_name, ty.clone());
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(class_sym_idx),
                                receiver: None,
                                callee: ty,
                                line: Self::line_start(param),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// `@grpc/grpc-js` server registration: `server.addService(BillingServiceService, { chargeCard: handleCharge })`
    fn maybe_record_grpc_add_service(&mut self, call_node: Node<'_>, line: u32) {
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let positional: Vec<Node<'_>> = args
            .children(&mut cursor)
            .filter(|c| !matches!(c.kind(), "(" | ")" | ","))
            .collect();
        let (Some(svc_node), Some(impl_node)) = (positional.first(), positional.get(1)) else {
            return;
        };
        let svc_raw = self.text(*svc_node).trim();
        if impl_node.kind() != "object" {
            return;
        }
        let mut ocur = impl_node.walk();
        for entry in impl_node.children(&mut ocur) {
            match entry.kind() {
                "pair" => {
                    let (Some(k), Some(v)) = (
                        entry.child_by_field_name("key"),
                        entry.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    let rpc_name = unquote(self.text(k));
                    let Some(grpc_key) = crate::extract::grpc_route_key(svc_raw, rpc_name) else {
                        continue;
                    };
                    let route_idx = self.push_symbol(
                        grpc_key.clone(),
                        None,
                        SymbolKind::Route,
                        entry,
                        compact_signature(&format!("GRPC_HANDLER {grpc_key}"), 150),
                        SYM_FLAG_EXPORTED,
                    );
                    if v.kind() == "identifier" {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: self.text(v).to_owned(),
                            line,
                        });
                    }
                }
                "shorthand_property_identifier" => {
                    let rpc_name = self.text(entry);
                    if let Some(grpc_key) = crate::extract::grpc_route_key(svc_raw, rpc_name) {
                        let route_idx = self.push_symbol(
                            grpc_key.clone(),
                            None,
                            SymbolKind::Route,
                            entry,
                            compact_signature(&format!("GRPC_HANDLER {grpc_key}"), 150),
                            SYM_FLAG_EXPORTED,
                        );
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: rpc_name.to_owned(),
                            line,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn extract_class_heritage(&mut self, node: Node<'_>, sym_idx: u32) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if matches!(child.kind(), "class_heritage" | "extends_type_clause") {
                let mut c2 = child.walk();
                for clause in child.children(&mut c2) {
                    let is_implements = clause.kind() == "implements_clause";
                    let is_extends =
                        matches!(clause.kind(), "extends_clause" | "extends_type_clause");
                    if !is_implements && !is_extends {
                        continue;
                    }
                    let mut c3 = clause.walk();
                    for ident in clause.children(&mut c3) {
                        if matches!(ident.kind(), "identifier" | "type_identifier") {
                            self.parsed.type_refs.push(RawTypeRef {
                                source_sym_idx: Some(sym_idx),
                                target_name: self.text(ident).to_owned(),
                                is_implements,
                                line: Self::line_start(ident),
                            });
                        }
                    }
                }
            }
        }
    }
}

fn extract_ts_type_name(raw: &str) -> String {
    let s = raw.trim().trim_start_matches(':').trim();
    let s = if let Some((outer, rest)) = s.split_once('<') {
        let outer = outer.trim();
        if matches!(outer, "Promise" | "Readonly" | "Partial" | "Required") {
            rest.trim_end_matches('>').trim()
        } else {
            outer
        }
    } else {
        s
    };
    let first = s
        .split(['|', '&', '['])
        .next()
        .unwrap_or(s)
        .trim()
        .rsplit('.')
        .next()
        .unwrap_or(s)
        .trim();
    if first.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && is_ident_name(first) {
        first.to_owned()
    } else {
        String::new()
    }
}

fn join_route_path(prefix: &str, sub: &str) -> String {
    let p = prefix.trim().trim_matches('/');
    let s = sub.trim().trim_matches('/');
    match (p.is_empty(), s.is_empty()) {
        (true, true) => "/".to_owned(),
        (false, true) => format!("/{p}"),
        (true, false) => format!("/{s}"),
        (false, false) => format!("/{p}/{s}"),
    }
}

fn is_ident_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
}

fn is_http_route_method(name: &str) -> bool {
    matches!(
        name,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "all" | "use"
    )
}

fn normalize_http_client_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    let path_part = if let Some(after_scheme) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    {
        let slash = after_scheme.find('/')?;
        &after_scheme[slash..]
    } else if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        trimmed
    } else {
        return None;
    };
    let clean = path_part
        .split(['?', '#'])
        .next()
        .unwrap_or(path_part)
        .trim_end_matches('/');
    if clean.len() > 1 && clean.starts_with('/') {
        Some(clean.to_owned())
    } else {
        None
    }
}

fn is_tauri_wrapper_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.contains("invoke") && lower != "invoke" && lower != "invokewithtimeout")
        || lower.contains("tauri")
}

fn is_noisy_dom_event(ev: &str) -> bool {
    matches!(
        ev.to_ascii_lowercase().as_str(),
        "click"
            | "dblclick"
            | "change"
            | "input"
            | "submit"
            | "keydown"
            | "keyup"
            | "keypress"
            | "focus"
            | "blur"
            | "scroll"
            | "resize"
            | "load"
            | "unload"
            | "beforeunload"
            | "domcontentloaded"
            | "mouseenter"
            | "mouseleave"
            | "mousemove"
            | "mousedown"
            | "mouseup"
            | "pointerdown"
            | "pointerup"
            | "error"
            | "close"
            | "data"
            | "end"
            | "finish"
            | "drain"
            | "exit"
            | "sigint"
            | "sigterm"
    )
}

fn unquote(s: &str) -> &str {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
}
