use tree_sitter::Node;

use crate::ir::{
    compact_signature, RawCall, RawImport, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED,
    SYM_FLAG_IS_TEST,
};

use super::super::shared::{unquote, AstCtx};
use super::{first_identifier_text, simple_java_or_go_type, PolyCtx};

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_go(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_declaration" | "method_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                    let is_test = name.starts_with("Test") || name.starts_with("Benchmark");
                    let flags = inherited_flags
                        | if exported { SYM_FLAG_EXPORTED } else { 0 }
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    let recv_type = if node.kind() == "method_declaration" {
                        extract_go_receiver_type(node, self.src)
                    } else {
                        None
                    };
                    let kind = if node.kind() == "method_declaration" {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let sym_parent = recv_type.clone().or_else(|| parent_name.map(str::to_owned));
                    let idx = self.push_symbol(name.clone(), sym_parent, kind, node, flags);
                    // Go gRPC server method: `func (s *billingServer) ChargeCard(...)`
                    if exported {
                        if let Some(ref rt) = recv_type {
                            if let Some(svc) = self.go_grpc_servers.get(rt).cloned() {
                                if let Some(grpc_key) = crate::extract::grpc_route_key(&svc, &name)
                                {
                                    let line = Self::line_start(node);
                                    let route_idx = u32::try_from(self.parsed.symbols.len())
                                        .unwrap_or(u32::MAX);
                                    self.parsed.symbols.push(RawSymbol {
                                        name: grpc_key.clone(),
                                        parent: None,
                                        kind: SymbolKind::Route,
                                        line_start: line,
                                        line_end: Self::line_end(node),
                                        signature: compact_signature(
                                            &format!("GRPC_HANDLER {grpc_key} -> {name}"),
                                            150,
                                        ),
                                        flags: SYM_FLAG_EXPORTED,
                                    });
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: Some(route_idx),
                                        receiver: Some(rt.clone()),
                                        callee: name.clone(),
                                        line,
                                    });
                                }
                            }
                        }
                    }
                    let saved = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    self.record_go_param_types(node);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    if let Some(prev) = saved {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
            }
            "short_var_declaration" => {
                self.record_go_short_var_client(node);
            }
            "type_spec" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                    let flags = inherited_flags | if exported { SYM_FLAG_EXPORTED } else { 0 };
                    let type_node = node.child_by_field_name("type");
                    let kind = type_node.map_or(SymbolKind::TypeAlias, |t| match t.kind() {
                        "struct_type" => SymbolKind::Struct,
                        "interface_type" => SymbolKind::Interface,
                        _ => SymbolKind::TypeAlias,
                    });
                    if let Some(t) = type_node {
                        if t.kind() == "struct_type" {
                            if let Some(svc) = detect_go_embedded_grpc_server(self.text(t)) {
                                self.go_grpc_servers.insert(name.clone(), svc);
                            }
                        }
                    }
                    let _ = self.push_symbol(name, None, kind, node, flags);
                    return;
                }
            }
            "import_spec" => {
                if let Some(p) = node.child_by_field_name("path") {
                    let spec = unquote(self.text(p)).to_owned();
                    let alias = node
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_owned())
                        .or_else(|| spec.rsplit('/').next().map(str::to_owned));
                    if !spec.is_empty() {
                        self.parsed.imports.push(RawImport {
                            specifier: spec,
                            names: Vec::new(),
                            namespace: alias,
                            line: Self::line_start(node),
                            is_type_only: false,
                        });
                    }
                }
                return;
            }
            "call_expression" => {
                self.maybe_record_go_route(node);
                if let Some(func) = node.child_by_field_name("function") {
                    let line = Self::line_start(node);
                    let func_txt = self.text(func);
                    let method_leaf = func_txt.rsplit('.').next().unwrap_or(func_txt).trim();
                    crate::extract::framework::record_polyglot_event_call(
                        self.src,
                        node,
                        method_leaf,
                        enclosing_sym,
                        self.parsed,
                    );
                    self.maybe_record_go_grpc_client_call(func, enclosing_sym, line);
                    self.record_generic_call(func, enclosing_sym, line);
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // Java & C#
    // ------------------------------------------------------------------

    pub(super) fn walk_c_cpp(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_definition" => {
                if let Some(decl) = node.child_by_field_name("declarator") {
                    if let Some(name) = extract_c_declarator_name(decl, self.src) {
                        let idx = self.push_symbol(
                            name.clone(),
                            parent_name.map(str::to_owned),
                            if parent_name.is_some() {
                                SymbolKind::Method
                            } else {
                                SymbolKind::Function
                            },
                            node,
                            inherited_flags | SYM_FLAG_EXPORTED,
                        );
                        self.walk_children(node, Some(idx), parent_name, inherited_flags);
                        return;
                    }
                }
            }
            "struct_specifier" | "class_specifier" | "enum_specifier" | "namespace_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = match node.kind() {
                        "class_specifier" => SymbolKind::Class,
                        "enum_specifier" => SymbolKind::Enum,
                        "namespace_definition" => SymbolKind::Module,
                        _ => SymbolKind::Struct,
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "preproc_include" => {
                if let Some(path_node) = node.child_by_field_name("path") {
                    let spec = unquote(self.text(path_node))
                        .trim_matches(|c| c == '<' || c == '>')
                        .to_owned();
                    if !spec.is_empty() {
                        self.push_import(spec, Vec::new(), None, node);
                    }
                }
                return;
            }
            "call_expression" => {
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // Ruby
    // ------------------------------------------------------------------

    pub(super) fn walk_zig(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_declaration" => {
                if let Some(name) = self
                    .field_name_trimmed(node)
                    .or_else(|| first_identifier_text(node, self.src))
                {
                    let exported = self.text(node).trim_start().starts_with("pub ");
                    let flags = inherited_flags | if exported { SYM_FLAG_EXPORTED } else { 0 };
                    self.push_fn_and_walk(name, parent_name, node, flags);
                    return;
                }
            }
            "test_declaration" => {
                let mut test_name = "test".to_owned();
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "string" {
                        let s = unquote(self.text(ch));
                        if !s.is_empty() {
                            test_name = s.to_owned();
                            break;
                        }
                    }
                }
                let flags = inherited_flags | SYM_FLAG_IS_TEST;
                let idx = self.push_symbol(test_name, None, SymbolKind::Function, node, flags);
                self.walk_children(node, Some(idx), parent_name, flags);
                return;
            }
            "variable_declaration" => {
                if let Some(name) = first_identifier_text(node, self.src) {
                    let mut import_spec: Option<String> = None;
                    let mut decl_kind: Option<SymbolKind> = None;
                    let mut c = node.walk();
                    for ch in node.children(&mut c) {
                        match ch.kind() {
                            "builtin_function" => {
                                let raw_bi = self.text(ch);
                                if let Some(after) = raw_bi.strip_prefix("@import(") {
                                    if let Some(end) = after.find(')') {
                                        let spec = unquote(&after[..end]);
                                        if !spec.is_empty() {
                                            import_spec = Some(spec.to_owned());
                                        }
                                    }
                                }
                            }
                            "struct_declaration" | "union_declaration" => {
                                decl_kind = Some(SymbolKind::Struct);
                            }
                            "enum_declaration" => {
                                decl_kind = Some(SymbolKind::Enum);
                            }
                            _ => {}
                        }
                    }
                    if let Some(spec) = import_spec {
                        self.push_import(spec, Vec::new(), Some(name), node);
                        return;
                    }
                    if let Some(k) = decl_kind {
                        let exported = self.text(node).trim_start().starts_with("pub ");
                        let flags = inherited_flags | if exported { SYM_FLAG_EXPORTED } else { 0 };
                        let idx = self.push_symbol(
                            name.clone(),
                            parent_name.map(str::to_owned),
                            k,
                            node,
                            flags,
                        );
                        self.walk_children(node, Some(idx), Some(&name), flags);
                        return;
                    }
                }
            }
            "call_expression" => self.record_first_child_call(node, enclosing_sym),
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }
}

pub(super) fn extract_c_declarator_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    if matches!(
        node.kind(),
        "identifier" | "field_identifier" | "qualified_identifier" | "destructor_name"
    ) {
        let txt = node.utf8_text(src).ok()?;
        return Some(txt.rsplit("::").next().unwrap_or(txt).to_owned());
    }
    if let Some(inner) = node.child_by_field_name("declarator") {
        return extract_c_declarator_name(inner, src);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(found) = extract_c_declarator_name(child, src) {
            return Some(found);
        }
    }
    None
}

pub(super) fn extract_go_receiver_type(method_node: Node<'_>, src: &[u8]) -> Option<String> {
    let recv = method_node.child_by_field_name("receiver")?;
    let mut cursor = recv.walk();
    for child in recv.children(&mut cursor) {
        if child.kind() == "parameter_declaration" {
            if let Some(ty) = child.child_by_field_name("type") {
                let name = simple_java_or_go_type(ty.utf8_text(src).unwrap_or(""));
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

pub(super) fn detect_go_embedded_grpc_server(struct_text: &str) -> Option<String> {
    for line in struct_text.lines() {
        let t = line.trim();
        let leaf = t.rsplit('.').next().unwrap_or(t).trim();
        if (leaf.starts_with("Unimplemented") || leaf.starts_with("Unsafe"))
            && leaf.ends_with("Server")
        {
            return Some(leaf.to_owned());
        }
    }
    None
}
