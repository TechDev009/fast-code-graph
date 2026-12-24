use std::collections::HashMap;

use tree_sitter::{Language, Node, Parser};

use super::rust_macros::parse_unwrapped;
use super::shared::{record_param_types, AstCtx};
use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawReexport, RawTypeRef, SymbolKind,
    SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST, SYM_FLAG_TAURI_CMD,
};

pub fn extract_rust(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::Rust, bytes);
    let rust_lang: Language = tree_sitter_rust::LANGUAGE.into();

    let mut parser = Parser::new();
    if parser.set_language(&rust_lang).is_err() {
        return parsed;
    }
    let Some((source, tree)) = parse_unwrapped(&mut parser, bytes) else {
        return parsed;
    };
    if let Some(flat) = crate::extract::flat_fallback(tree.root_node(), Lang::Rust, bytes) {
        return flat;
    }

    let mut ctx = RustExtractCtx {
        src: &source,
        parsed: &mut parsed,
        var_types: HashMap::new(),
        field_types: HashMap::new(),
        impl_trait: None,
    };
    ctx.walk_node(tree.root_node(), None, None, 0);
    parsed
}

pub(super) struct RustExtractCtx<'a> {
    pub(super) src: &'a [u8],
    pub(super) parsed: &'a mut ParsedFile,
    pub(super) var_types: HashMap<String, String>,
    /// `(struct, field)` to the field's type, for structs declared in this file.
    pub(super) field_types: HashMap<(String, String), String>,
    impl_trait: Option<String>,
}

super::shared::impl_ast_ctx!(RustExtractCtx, visit_node);

impl<'a> RustExtractCtx<'a> {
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
                if let Some((method, path)) = crate::extract::framework::parse_rust_route_attr(txt)
                {
                    routes.push((method, path));
                }
                prev = sib.prev_sibling();
            } else {
                break;
            }
        }
        (is_test, is_tauri_cmd, routes)
    }

    fn visit_node(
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
            // A signature is a symbol only as a trait's method, not as an `extern` declaration.
            kind @ ("function_item" | "function_signature_item")
                if kind == "function_item" || parent_name.is_some() =>
            {
                if self.visit_fn_item(node, parent_name, flags, attr_routes) {
                    return;
                }
            }
            "let_declaration" => {
                self.record_let_type(node);
            }
            "struct_item" | "enum_item" | "trait_item" | "type_item" | "const_item"
            | "static_item" => {
                if self.visit_type_item(node, enclosing_sym, parent_name, flags) {
                    return;
                }
            }
            "mod_item" => {
                if self.visit_mod_item(node, parent_name, flags) {
                    return;
                }
            }
            "impl_item" => {
                self.visit_impl_item(node, enclosing_sym, flags);
                return;
            }
            "use_declaration" => {
                self.handle_use(node, (flags & SYM_FLAG_EXPORTED) != 0);
                return;
            }
            "call_expression" => {
                self.handle_call(node, enclosing_sym, parent_name);
            }
            // A rule's body is where the calls a `macro_rules!` expands to are written.
            "macro_invocation" | "macro_rule" => {
                self.handle_macro_calls(node, enclosing_sym, parent_name)
            }
            _ => {}
        }

        self.walk_children(node, enclosing_sym, parent_name, flags);
    }

    #[inline(never)]
    fn visit_fn_item(
        &mut self,
        node: Node<'_>,
        parent_name: Option<&str>,
        flags: u8,
        attr_routes: Vec<(String, String)>,
    ) -> bool {
        let Some(name_node) = node.child_by_field_name("name") else {
            return false;
        };
        let name = self.text(name_node).to_owned();
        let kind = if parent_name.is_some() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let sym_idx = self.push_symbol_with_sig(
            name.clone(),
            parent_name.map(str::to_owned),
            kind,
            node,
            self.sig_before_body(node),
            flags,
        );
        for (method, route_path) in attr_routes {
            let sig = compact_signature(&format!("{method} {route_path} -> {name}"), 150);
            let route_idx = self.push_symbol_with_sig(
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
                if let Some(grpc_key) = crate::extract::grpc_route_key(trait_name, &name) {
                    let sig = compact_signature(&format!("GRPC_HANDLER {grpc_key} -> {name}"), 150);
                    let route_idx = self.push_symbol_with_sig(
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
        true
    }

    #[inline(never)]
    fn visit_type_item(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        flags: u8,
    ) -> bool {
        let Some(name_node) = node.child_by_field_name("name") else {
            return false;
        };
        let name = self.text(name_node).to_owned();
        let kind = match node.kind() {
            "struct_item" => SymbolKind::Struct,
            "enum_item" => SymbolKind::Enum,
            "trait_item" => SymbolKind::Trait,
            "type_item" => SymbolKind::TypeAlias,
            _ => SymbolKind::Const,
        };
        let _ = self.push_symbol_with_sig(
            name.clone(),
            parent_name.map(str::to_owned),
            kind,
            node,
            self.sig_before_body(node),
            flags,
        );
        if kind == SymbolKind::Struct {
            self.record_field_types(node, &name);
        }
        if kind == SymbolKind::Trait {
            if let Some(body) = node.child_by_field_name("body") {
                self.walk_children(body, enclosing_sym, Some(&name), flags);
            }
        } else if let Some(value) = node.child_by_field_name("value") {
            self.walk_node(value, enclosing_sym, parent_name, flags);
        }
        true
    }

    #[inline(never)]
    fn visit_mod_item(&mut self, node: Node<'_>, parent_name: Option<&str>, flags: u8) -> bool {
        let Some(name_node) = node.child_by_field_name("name") else {
            return false;
        };
        let name = self.text(name_node).to_owned();
        let sym_idx = self.push_symbol_with_sig(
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
        true
    }

    #[inline(never)]
    fn visit_impl_item(&mut self, node: Node<'_>, enclosing_sym: Option<u32>, flags: u8) {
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
        record_param_types(
            self.src,
            fn_node,
            "parameter",
            "pattern",
            |raw| raw.trim().trim_start_matches("mut ").trim().to_owned(),
            unwrap_rust_type_name,
            &mut self.var_types,
        );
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
            val = self.pointee(val);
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
                                return;
                            }
                        }
                    }
                    if matches!(func.kind(), "identifier" | "scoped_identifier") {
                        if let Some(mark) = crate::returns::pending(&var, self.text(func)) {
                            self.var_types.insert(var, mark);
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

    /// The value inside `Arc::new(..)` and its like, which method calls deref to.
    fn pointee<'tree>(&self, mut value: Node<'tree>) -> Node<'tree> {
        while value.kind() == "call_expression" {
            let wraps = value.child_by_field_name("function").is_some_and(|f| {
                // With or without the leading path: `std::sync::Arc::new`.
                let mut path = self.text(f).rsplit("::");
                matches!(
                    (path.next(), path.next()),
                    (Some("new"), Some("Arc" | "Rc" | "Box" | "Pin"))
                        | (Some("pin"), Some("Box" | "Pin"))
                )
            });
            let first = value
                .child_by_field_name("arguments")
                .and_then(|args| args.named_child(0));
            match first {
                Some(inner) if wraps => value = inner,
                _ => break,
            }
        }
        value
    }
}

pub(super) fn simple_type_name(raw: &str) -> String {
    let base = raw.split('<').next().unwrap_or(raw).trim();
    base.rsplit("::").next().unwrap_or(base).trim().to_owned()
}

pub(crate) fn unwrap_rust_type_name(raw: &str) -> String {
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
        if let Some(close) = expr.rfind('}').filter(|&close| close > open) {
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

#[test]
fn use_tree_closing_brace_before_opening_does_not_panic() {
    expand_use_tree("", "a} b::{c", &mut Vec::new());
}
