use std::collections::HashMap;

use tree_sitter::{Language, Node, Parser};

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawReexport, RawSymbol, RawTypeRef,
    SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST, SYM_FLAG_TAURI_CMD,
};

pub fn extract_rust(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::Rust, bytes);
    let rust_lang: Language = tree_sitter_rust::LANGUAGE.into();

    let mut parser = Parser::new();
    if parser.set_language(&rust_lang).is_err() {
        return parsed;
    }
    let Some(tree) = parser.parse(bytes, None) else {
        return parsed;
    };

    let mut ctx = RustExtractCtx {
        src: bytes,
        parsed: &mut parsed,
        var_types: HashMap::new(),
        impl_trait: None,
    };
    ctx.walk_node(tree.root_node(), None, None, 0);
    parsed
}

struct RustExtractCtx<'a> {
    src: &'a [u8],
    parsed: &'a mut ParsedFile,
    var_types: HashMap<String, String>,
    impl_trait: Option<String>,
}

impl<'a> RustExtractCtx<'a> {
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

    fn has_pub_visibility(&self, node: Node<'_>) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "visibility_modifier" {
                return true;
            }
        }
        false
    }

    fn scan_preceding_attrs(&self, node: Node<'_>) -> (bool, bool, Vec<(String, String)>) {
        let mut is_test = false;
        let mut is_tauri_cmd = false;
        let mut routes: Vec<(String, String)> = Vec::new();
        let mut prev = node.prev_sibling();
        while let Some(sib) = prev {
            if sib.kind() == "attribute_item" {
                let txt = self.text(sib);
                if txt.contains("cfg(test)") || txt.contains("#[test]") || txt.contains("::test]") {
                    is_test = true;
                }
                if txt.contains("tauri::command") || txt.trim() == "#[command]" {
                    is_tauri_cmd = true;
                }
                if let Some((method, path)) = parse_rust_route_attr(txt) {
                    routes.push((method, path));
                }
                prev = sib.prev_sibling();
            } else {
                break;
            }
        }
        (is_test, is_tauri_cmd, routes)
    }

    fn walk_node(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut flags = inherited_flags;
        let (is_test_attr, is_tauri_cmd, attr_routes) = self.scan_preceding_attrs(node);
        if is_test_attr {
            flags |= SYM_FLAG_IS_TEST;
        }
        if is_tauri_cmd {
            flags |= SYM_FLAG_TAURI_CMD | SYM_FLAG_EXPORTED;
        }
        if self.has_pub_visibility(node) {
            flags |= SYM_FLAG_EXPORTED;
        }

        match node.kind() {
            "function_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let kind = if parent_name.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        self.sig_before_body(node),
                        flags,
                    );
                    for (method, route_path) in attr_routes {
                        let sig =
                            compact_signature(&format!("{method} {route_path} -> {name}"), 150);
                        let route_idx = self.push_symbol(
                            route_path,
                            None,
                            SymbolKind::Route,
                            node,
                            sig,
                            SYM_FLAG_EXPORTED,
                        );
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: name.clone(),
                            line: Self::line_start(node),
                        });
                    }
                    // Tonic gRPC server handler: `impl BillingService for MyBilling { async fn charge_card(...) }`
                    if let Some(ref trait_name) = self.impl_trait.clone() {
                        if trait_name.ends_with("Service") || trait_name.ends_with("Server") {
                            if let Some(grpc_key) =
                                crate::extract::grpc_route_key(trait_name, &name)
                            {
                                let sig = compact_signature(
                                    &format!("GRPC_HANDLER {grpc_key} -> {name}"),
                                    150,
                                );
                                let route_idx = self.push_symbol(
                                    grpc_key,
                                    None,
                                    SymbolKind::Route,
                                    node,
                                    sig,
                                    SYM_FLAG_EXPORTED,
                                );
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: Some(route_idx),
                                    receiver: parent_name.map(str::to_owned),
                                    callee: name.clone(),
                                    line: Self::line_start(node),
                                });
                            }
                        }
                    }
                    let saved_types = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    self.record_fn_param_types(node);
                    self.walk_children(node, Some(sym_idx), parent_name, flags);
                    if let Some(prev) = saved_types {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
            }
            "let_declaration" => {
                self.record_let_type(node);
            }
            "struct_item" | "enum_item" | "trait_item" | "type_item" | "const_item"
            | "static_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let kind = match node.kind() {
                        "struct_item" => SymbolKind::Struct,
                        "enum_item" => SymbolKind::Enum,
                        "trait_item" => SymbolKind::Trait,
                        "type_item" => SymbolKind::TypeAlias,
                        _ => SymbolKind::Const,
                    };
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        self.sig_before_body(node),
                        flags,
                    );
                    return;
                }
            }
            "mod_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Module,
                        node,
                        self.sig_before_body(node),
                        flags,
                    );
                    // External `mod foo;` declaration creates an import edge to `foo.rs` or `foo/mod.rs`.
                    if node.child_by_field_name("body").is_none() {
                        self.parsed.imports.push(RawImport {
                            specifier: format!("mod::{name}"),
                            names: vec![(name.clone(), name)],
                            namespace: None,
                            line: Self::line_start(node),
                            is_type_only: false,
                        });
                    } else {
                        self.walk_children(node, Some(sym_idx), Some(&name), flags);
                    }
                    return;
                }
            }
            "impl_item" => {
                let type_name = node
                    .child_by_field_name("type")
                    .map(|n| simple_type_name(self.text(n)));
                let trait_name = node
                    .child_by_field_name("trait")
                    .map(|n| simple_type_name(self.text(n)));
                if let (Some(ty), Some(tr)) = (&type_name, &trait_name) {
                    let line = Self::line_start(node);
                    // Emit a synthetic type ref linking the struct/type to the trait.
                    self.parsed.type_refs.push(RawTypeRef {
                        source_sym_idx: enclosing_sym,
                        target_name: format!("{ty}::{tr}"),
                        is_implements: true,
                        line,
                    });
                }
                let prev_trait = self.impl_trait.take();
                self.impl_trait = trait_name;
                self.walk_children(node, enclosing_sym, type_name.as_deref(), flags);
                self.impl_trait = prev_trait;
                return;
            }
            "use_declaration" => {
                self.handle_use(node, (flags & SYM_FLAG_EXPORTED) != 0);
                return;
            }
            "call_expression" => {
                self.handle_call(node, enclosing_sym, parent_name);
            }
            _ => {}
        }

        self.walk_children(node, enclosing_sym, parent_name, flags);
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

    fn handle_use(&mut self, node: Node<'_>, is_pub_use: bool) {
        let raw = self.text(node);
        let Some(after_use) = raw.split_once("use ").map(|(_, r)| r) else {
            return;
        };
        let body = after_use.trim().trim_end_matches(';').trim();
        let line = Self::line_start(node);
        let mut paths = Vec::new();
        expand_use_tree("", body, &mut paths);

        for full_path in paths {
            let (orig_path, alias) = match full_path.split_once(" as ") {
                Some((p, a)) => (p.trim(), Some(a.trim().to_owned())),
                None => (full_path.as_str(), None),
            };
            let Some((prefix, leaf)) = orig_path.rsplit_once("::") else {
                continue;
            };
            let local = alias.unwrap_or_else(|| leaf.to_owned());
            if is_pub_use {
                self.parsed.reexports.push(RawReexport {
                    specifier: prefix.to_owned(),
                    names: if leaf == "*" {
                        Vec::new()
                    } else {
                        vec![(local.clone(), leaf.to_owned())]
                    },
                    is_wildcard: leaf == "*",
                    line,
                });
            }
            self.parsed.imports.push(RawImport {
                specifier: prefix.to_owned(),
                names: if leaf == "*" {
                    Vec::new()
                } else {
                    vec![(local, leaf.to_owned())]
                },
                namespace: None,
                line,
                is_type_only: false,
            });
        }
    }

    fn record_fn_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for child in params.children(&mut cursor) {
            if child.kind() != "parameter" {
                continue;
            }
            let Some(pat) = child.child_by_field_name("pattern") else {
                continue;
            };
            let Some(ty_node) = child.child_by_field_name("type") else {
                continue;
            };
            let var = self
                .text(pat)
                .trim()
                .trim_start_matches("mut ")
                .trim()
                .to_owned();
            let ty = unwrap_rust_type_name(self.text(ty_node));
            if !var.is_empty() && !ty.is_empty() {
                self.var_types.insert(var, ty);
            }
        }
    }

    fn record_let_type(&mut self, let_node: Node<'_>) {
        let Some(pat) = let_node.child_by_field_name("pattern") else {
            return;
        };
        let var = self
            .text(pat)
            .trim()
            .trim_start_matches("mut ")
            .trim()
            .to_owned();
        if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return;
        }
        if let Some(ty_node) = let_node.child_by_field_name("type") {
            let ty = unwrap_rust_type_name(self.text(ty_node));
            if !ty.is_empty() {
                self.var_types.insert(var, ty);
                return;
            }
        }
        if let Some(mut val) = let_node.child_by_field_name("value") {
            // Unwrap `.await`, `?`, and `.unwrap()` / `.expect(...)` chains
            // (e.g. `BillingServiceClient::connect(url).await?` or `.await.unwrap()`).
            for _ in 0..6 {
                if matches!(val.kind(), "try_expression" | "await_expression") {
                    if let Some(inner) = val.named_child(0) {
                        val = inner;
                        continue;
                    }
                } else if val.kind() == "call_expression" {
                    if let Some(func) = val.child_by_field_name("function") {
                        if func.kind() == "field_expression" {
                            let is_unwrap = func
                                .child_by_field_name("field")
                                .is_some_and(|f| matches!(self.text(f), "unwrap" | "expect"));
                            if is_unwrap {
                                if let Some(inner) = func.child_by_field_name("value") {
                                    val = inner;
                                    continue;
                                }
                            }
                        }
                    }
                }
                break;
            }
            if val.kind() == "call_expression" {
                if let Some(func) = val.child_by_field_name("function") {
                    if func.kind() == "scoped_identifier" {
                        if let Some((prefix, _)) = self.text(func).rsplit_once("::") {
                            let ty = simple_type_name(prefix);
                            if ty.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                                self.var_types.insert(var, ty);
                            }
                        }
                    }
                }
            } else if val.kind() == "struct_expression" {
                if let Some(name) = val.child_by_field_name("name") {
                    let ty = simple_type_name(self.text(name));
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
    ) {
        let Some(func) = node.child_by_field_name("function") else {
            return;
        };
        let line = Self::line_start(node);
        match func.kind() {
            "identifier" => {
                self.parsed.calls.push(RawCall {
                    caller_sym_idx: enclosing_sym,
                    receiver: None,
                    callee: self.text(func).to_owned(),
                    line,
                });
            }
            "scoped_identifier" => {
                let txt = self.text(func);
                if let Some((recv, callee)) = txt.rsplit_once("::") {
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: Some(simple_type_name(recv)),
                        callee: callee.to_owned(),
                        line,
                    });
                }
            }
            "field_expression" => {
                let receiver = func.child_by_field_name("value").and_then(|v| {
                    if v.kind() == "self" {
                        parent_name
                            .map(str::to_owned)
                            .or_else(|| Some("self".to_owned()))
                    } else if v.kind() == "identifier" {
                        let raw = self.text(v);
                        Some(
                            self.var_types
                                .get(raw)
                                .cloned()
                                .unwrap_or_else(|| raw.to_owned()),
                        )
                    } else {
                        None
                    }
                });
                if let Some(field) = func.child_by_field_name("field") {
                    let field_name = self.text(field);
                    if field_name == "route" {
                        self.maybe_record_axum_route(node, line);
                    } else if matches!(field_name, "emit" | "emit_to" | "listen" | "once") {
                        self.maybe_record_tauri_event(node, field_name, enclosing_sym, line);
                    }
                    // Tonic gRPC client call: `billing_client.charge_card(req)` -> `grpc:BillingService.ChargeCard`
                    if let Some(ref recv_ty) = receiver {
                        if recv_ty.ends_with("Client")
                            && !matches!(field_name, "connect" | "with_interceptor" | "clone")
                        {
                            if let Some(grpc_key) =
                                crate::extract::grpc_route_key(recv_ty, field_name)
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
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver,
                        callee: field_name.to_owned(),
                        line,
                    });
                }
            }
            _ => {}
        }
    }
    fn maybe_record_tauri_event(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let mut ev_name: Option<String> = None;
        for arg in args.children(&mut cursor) {
            if arg.kind() == "string_literal" {
                let s = self.text(arg).trim().trim_matches('"');
                if !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
                {
                    ev_name = Some(s.to_owned());
                }
                break;
            }
        }
        let Some(ev) = ev_name else {
            return;
        };
        let event_sym = format!("tauri:event:{ev}");
        if matches!(method, "listen" | "once") {
            let _ = self.push_symbol(
                event_sym,
                None,
                SymbolKind::Route,
                call_node,
                compact_signature(&format!("TAURI_EVENT {ev}"), 150),
                SYM_FLAG_EXPORTED,
            );
        } else {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: event_sym,
                line,
            });
        }
    }

    fn maybe_record_axum_route(&mut self, call_node: Node<'_>, line: u32) {
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let mut route_path: Option<String> = None;
        let mut handlers: Vec<(String, String)> = Vec::new();
        for arg in args.children(&mut cursor) {
            if route_path.is_none() {
                if arg.kind() == "string_literal" {
                    let s = self.text(arg).trim().trim_matches('"');
                    if s.starts_with('/') {
                        route_path = Some(s.to_owned());
                    } else {
                        return;
                    }
                }
                continue;
            }
            self.collect_axum_handlers(arg, &mut handlers);
        }
        let Some(route_path) = route_path else {
            return;
        };
        let sig = if handlers.is_empty() {
            format!("ROUTE {route_path}")
        } else {
            let parts: Vec<String> = handlers
                .iter()
                .map(|(m, h)| format!("{m} -> {h}"))
                .collect();
            compact_signature(&format!("{route_path} ({})", parts.join(", ")), 150)
        };
        let route_idx = self.push_symbol(
            route_path,
            None,
            SymbolKind::Route,
            call_node,
            sig,
            SYM_FLAG_EXPORTED,
        );
        for (_, handler) in handlers {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: handler,
                line,
            });
        }
    }

    fn collect_axum_handlers(&self, node: Node<'_>, out: &mut Vec<(String, String)>) {
        if node.kind() == "call_expression" {
            if let Some(func) = node.child_by_field_name("function") {
                let method_name = match func.kind() {
                    "identifier" => self.text(func),
                    "scoped_identifier" => self
                        .text(func)
                        .rsplit_once("::")
                        .map_or("", |(_, leaf)| leaf),
                    "field_expression" => func
                        .child_by_field_name("field")
                        .map_or("", |f| self.text(f)),
                    _ => "",
                };
                if matches!(
                    method_name,
                    "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "any"
                ) {
                    if let Some(args) = node.child_by_field_name("arguments") {
                        let mut c = args.walk();
                        for arg in args.children(&mut c) {
                            match arg.kind() {
                                "identifier" => {
                                    out.push((
                                        method_name.to_ascii_uppercase(),
                                        self.text(arg).to_owned(),
                                    ));
                                    break;
                                }
                                "scoped_identifier" => {
                                    let txt = self.text(arg);
                                    let leaf = txt.rsplit("::").next().unwrap_or(txt);
                                    out.push((method_name.to_ascii_uppercase(), leaf.to_owned()));
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.collect_axum_handlers(child, out);
        }
    }
}

fn parse_rust_route_attr(attr_text: &str) -> Option<(String, String)> {
    let inner = attr_text
        .trim()
        .strip_prefix("#[")?
        .strip_suffix(']')?
        .trim();
    let (head, rest) = inner.split_once('(')?;
    let method_leaf = head.trim().rsplit("::").next().unwrap_or(head.trim());
    if !matches!(
        method_leaf,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "route"
    ) {
        return None;
    }
    let quote_start = rest.find('"')?;
    let after_open = &rest[quote_start + 1..];
    let quote_end = after_open.find('"')?;
    let path = &after_open[..quote_end];
    if !path.starts_with('/') {
        return None;
    }
    Some((method_leaf.to_ascii_uppercase(), path.to_owned()))
}

fn simple_type_name(raw: &str) -> String {
    let base = raw.split('<').next().unwrap_or(raw).trim();
    base.rsplit("::").next().unwrap_or(base).trim().to_owned()
}

fn unwrap_rust_type_name(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        if let Some(rest) = s.strip_prefix('&') {
            s = rest.trim();
            if s.starts_with('\'') {
                if let Some((_, after_lt)) = s.split_once(char::is_whitespace) {
                    s = after_lt.trim();
                }
            }
            if let Some(rest_mut) = s.strip_prefix("mut ") {
                s = rest_mut.trim();
            }
            continue;
        }
        if let Some(rest) = s.strip_prefix("dyn ").or_else(|| s.strip_prefix("impl ")) {
            s = rest.trim();
            continue;
        }
        // Unwrap smart pointers / wrappers like `Arc<T>`, `Box<T>`, `Rc<T>`, `Mutex<T>`, `Option<T>`.
        if let Some((outer, inner_with_close)) = s.split_once('<') {
            let outer_leaf = outer.rsplit("::").next().unwrap_or(outer).trim();
            if matches!(
                outer_leaf,
                "Arc" | "Rc" | "Box" | "Mutex" | "RwLock" | "RefCell" | "Option" | "Pin"
            ) {
                if let Some(inner) = inner_with_close.strip_suffix('>') {
                    s = inner.trim();
                    continue;
                }
            }
        }
        break;
    }
    simple_type_name(s)
}

fn expand_use_tree(prefix: &str, expr: &str, out: &mut Vec<String>) {
    let expr = expr.trim();
    if let Some(open) = expr.find('{') {
        if let Some(close) = expr.rfind('}') {
            let head = expr[..open].trim().trim_end_matches("::");
            let next_prefix = if prefix.is_empty() {
                head.to_owned()
            } else if head.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix}::{head}")
            };
            let inner = &expr[open + 1..close];
            let mut depth = 0usize;
            let mut start = 0usize;
            for (i, ch) in inner.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        expand_use_tree(&next_prefix, &inner[start..i], out);
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            if start < inner.len() {
                expand_use_tree(&next_prefix, &inner[start..], out);
            }
            return;
        }
    }
    if expr.is_empty() {
        return;
    }
    if expr == "self" {
        if !prefix.is_empty() {
            out.push(prefix.to_owned());
        }
    } else if prefix.is_empty() {
        out.push(expr.to_owned());
    } else {
        out.push(format!("{prefix}::{expr}"));
    }
}
