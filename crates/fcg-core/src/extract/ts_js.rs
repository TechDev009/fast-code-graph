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
    };
    ctx.walk_node(tree.root_node(), None, None, 0);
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

struct ExtractCtx<'a> {
    src: &'a [u8],
    parsed: &'a mut ParsedFile,
    class_route_prefix: Option<String>,
    var_types: HashMap<String, String>,
    class_field_types: HashMap<String, String>,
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
                    self.record_ts_param_types(node);
                    self.walk_children(node, Some(sym_idx), Some(&name), inherited_flags);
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
                    self.record_ts_param_types(node);
                    self.walk_children(node, Some(sym_idx), parent_name, inherited_flags);
                    if let Some(prev) = saved_types {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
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
                        self.record_ts_param_types(v);
                        self.walk_node(v, Some(sym_idx), Some(&name), inherited_flags);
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
            if !matches!(child.kind(), "required_parameter" | "optional_parameter") {
                continue;
            }
            let Some(pat) = child.child_by_field_name("pattern") else {
                continue;
            };
            let Some(ty_ann) = child.child_by_field_name("type") else {
                continue;
            };
            if pat.kind() == "identifier" {
                let var = self.text(pat).to_owned();
                let ty = extract_ts_type_name(self.text(ty_ann));
                if !ty.is_empty() {
                    self.var_types.insert(var, ty);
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
                    }
                } else if matches!(callee.as_str(), "emit" | "emitTo" | "listen" | "once") {
                    self.maybe_record_tauri_event(node, callee.as_str(), enclosing_sym, line);
                } else if callee == "defineAgentCapability" {
                    route_enclosing = self.maybe_record_nifra_capability(node, line);
                } else if callee == "live" {
                    self.maybe_record_nifra_live(node, parent_name, line);
                } else if callee == "publish" {
                    self.maybe_record_nifra_publish(node, enclosing_sym, line);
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
                        if let Some(ridx) = self.maybe_record_http_route(node, prop_name, line) {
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
        let method_upper = method.to_ascii_uppercase();
        let sig = if handlers.is_empty() {
            format!("{method_upper} {route_path}")
        } else {
            let names: Vec<&str> = handlers.iter().map(|(_, h)| h.as_str()).collect();
            compact_signature(
                &format!("{method_upper} {route_path} -> {}", names.join(", ")),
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

fn unquote(s: &str) -> &str {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
}
