use tree_sitter::Node;

use crate::ir::{
    compact_signature, RawCall, RawImport, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED,
    SYM_FLAG_IS_TEST,
};

use super::super::shared::{unquote, AstCtx};
use super::cpp_types::{extract_cpp_ident_and_type, find_function_declarator};
use super::{first_identifier_text, simple_java_or_go_type, PolyCtx};

/// The names an unaliased import can bind: the last path segment, and before a `/v5` or `.v3`
/// version suffix the package's own name.
fn go_package_names(spec: &str) -> Vec<String> {
    let mut parts = spec.rsplit('/');
    let last = parts.next().unwrap_or(spec);
    let version = |v: &str| v.parse::<u32>().is_ok();
    let before = if last.strip_prefix('v').is_some_and(version) {
        parts.next()
    } else {
        let dotted = last.split_once(".v").filter(|(_, v)| version(v));
        dotted.map(|(name, _)| name)
    };
    before
        .into_iter()
        .chain([last])
        .map(str::to_owned)
        .collect()
}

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
                    let saved_var_types = std::mem::take(&mut self.var_types);
                    if node.kind() == "method_declaration" {
                        self.record_go_receiver_var(node);
                    }
                    self.record_go_param_types(node);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    self.var_types = saved_var_types;
                    return;
                }
            }
            "short_var_declaration" => {
                self.record_go_short_var_client(node);
                self.record_go_struct_literal_type(node);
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
                    let sym_idx = self.push_symbol(name.clone(), None, kind, node, flags);
                    if let Some(t) = type_node {
                        if t.kind() == "struct_type" {
                            if let Some(svc) = detect_go_embedded_grpc_server(self.text(t)) {
                                self.go_grpc_servers.insert(name, svc);
                            }
                            self.collect_go_embedded_types(t, sym_idx);
                        }
                    }
                    return;
                }
            }
            "import_spec" => {
                if let Some(p) = node.child_by_field_name("path") {
                    let spec = unquote(self.text(p)).to_owned();
                    let aliases = match node.child_by_field_name("name") {
                        Some(name) => vec![self.text(name).to_owned()],
                        None => go_package_names(&spec),
                    };
                    for alias in aliases.into_iter().filter(|_| !spec.is_empty()) {
                        self.parsed.imports.push(RawImport {
                            specifier: spec.clone(),
                            names: Vec::new(),
                            namespace: Some(alias),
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
                    if let Some((owner, name)) = extract_c_declarator_name(decl, self.src) {
                        let sym_parent = owner.or_else(|| parent_name.map(str::to_owned));
                        let kind = if sym_parent.is_some() {
                            SymbolKind::Method
                        } else {
                            SymbolKind::Function
                        };
                        let idx = self.push_symbol(
                            name,
                            sym_parent,
                            kind,
                            node,
                            inherited_flags | SYM_FLAG_EXPORTED,
                        );
                        let saved_var_types = std::mem::take(&mut self.var_types);
                        self.record_cpp_param_types(decl);
                        self.walk_children(node, Some(idx), parent_name, inherited_flags);
                        self.var_types = saved_var_types;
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
                    let is_type = matches!(node.kind(), "struct_specifier" | "class_specifier");
                    let prev_scope = is_type.then(|| std::mem::take(&mut self.class_scope));
                    self.collect_cpp_base_classes(node, idx);
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    if let Some(scope) = prev_scope {
                        self.class_scope = scope;
                    }
                    return;
                }
            }
            "using_declaration" => {
                self.record_cpp_using(node);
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
            "field_declaration" => {
                self.record_cpp_declared_type(node, Some(parent_name.unwrap_or_default()));
            }
            "declaration" => {
                let in_free_scope = enclosing_sym
                    .and_then(|idx| self.parsed.symbols.get(idx as usize))
                    .is_none_or(|sym| sym.kind == SymbolKind::Module);
                if in_free_scope && self.record_cpp_fn_decl(node, parent_name) {
                    return;
                }
                let is_auto = node.child_by_field_name("type").is_some_and(|t| {
                    t.kind() == "placeholder_type_specifier" && self.text(t).trim() == "auto"
                });
                let raw = self.text(node).trim_start();
                if is_auto || raw.starts_with("auto ") || raw.starts_with("const auto ") {
                    self.record_bound_call(node);
                } else {
                    self.record_cpp_declared_type(node, None);
                }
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

    fn record_go_struct_literal_type(&mut self, node: Node<'_>) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let (Some(lhs), Some(rhs)) = (left.named_child(0), right.named_child(0)) else {
            return;
        };
        let raw_rhs = self.text(rhs).trim();
        let raw_rhs = raw_rhs.strip_prefix('&').unwrap_or(raw_rhs).trim();
        if let Some((ty, _)) = raw_rhs.split_once('{') {
            self.record_var_type(self.text(lhs), ty);
        } else if let Some((head, _)) = raw_rhs.split_once('(') {
            let leaf = head.trim().rsplit('.').next().unwrap_or(head).trim();
            if let Some(ty) = leaf.strip_prefix("New") {
                if ty.starts_with(|c: char| c.is_ascii_uppercase()) {
                    self.record_var_type(self.text(lhs), ty);
                }
            } else if let Some(ret) = self.fn_return_types.get(leaf).cloned() {
                self.record_var_type(self.text(lhs), &ret);
            } else {
                self.record_pending(self.text(lhs), head);
            }
        }
    }

    fn collect_go_embedded_types(&mut self, struct_node: Node<'_>, sym_idx: u32) {
        let mut cursor = struct_node.walk();
        for child in struct_node.named_children(&mut cursor) {
            if child.kind() != "field_declaration_list" {
                continue;
            }
            let mut inner = child.walk();
            for field in child.named_children(&mut inner) {
                if field.kind() == "field_declaration"
                    && field.child_by_field_name("name").is_none()
                {
                    if let Some(ty) = field.child_by_field_name("type") {
                        self.push_supertype(sym_idx, self.text(ty), false, ty);
                    }
                }
            }
        }
    }

    fn collect_cpp_base_classes(&mut self, class_node: Node<'_>, sym_idx: u32) {
        let mut cursor = class_node.walk();
        for child in class_node.named_children(&mut cursor) {
            if child.kind() != "base_class_clause" {
                continue;
            }
            let mut inner = child.walk();
            for base in child.named_children(&mut inner) {
                if matches!(
                    base.kind(),
                    "type_identifier" | "qualified_identifier" | "template_type"
                ) {
                    let raw = self.text(base);
                    let leaf = raw
                        .split('<')
                        .next()
                        .unwrap_or(raw)
                        .rsplit("::")
                        .next()
                        .unwrap_or(raw);
                    self.push_supertype(sym_idx, leaf, false, base);
                }
            }
        }
    }

    fn record_go_receiver_var(&mut self, method_node: Node<'_>) {
        let Some(recv) = method_node.child_by_field_name("receiver") else {
            return;
        };
        let mut cursor = recv.walk();
        for child in recv.named_children(&mut cursor) {
            if child.kind() == "parameter_declaration" {
                if let (Some(name), Some(ty)) = (
                    child.child_by_field_name("name"),
                    child.child_by_field_name("type"),
                ) {
                    let clean_ty = simple_java_or_go_type(self.text(ty));
                    self.record_var_type(self.text(name), &clean_ty);
                }
            }
        }
    }

    fn record_cpp_param_types(&mut self, decl_node: Node<'_>) {
        let Some(fn_decl) = find_function_declarator(decl_node) else {
            return;
        };
        let Some(params) = fn_decl.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for param in params.named_children(&mut cursor) {
            if param.kind() != "parameter_declaration" {
                continue;
            }
            let (Some(ty), Some(d)) = (
                param.child_by_field_name("type"),
                param.child_by_field_name("declarator"),
            ) else {
                continue;
            };
            if let Some((_, var)) = extract_c_declarator_name(d, self.src) {
                if let Some((v, ty_name)) = extract_cpp_ident_and_type(&var, self.text(ty)) {
                    self.var_types.insert(v, ty_name);
                }
            }
        }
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

pub(super) fn extract_c_declarator_name(
    node: Node<'_>,
    src: &[u8],
) -> Option<(Option<String>, String)> {
    if matches!(
        node.kind(),
        "identifier" | "field_identifier" | "qualified_identifier" | "destructor_name"
    ) {
        let txt = node.utf8_text(src).ok()?.trim();
        return if let Some((owner, leaf)) = txt.rsplit_once("::") {
            let owner_leaf = owner.rsplit("::").next().unwrap_or(owner).trim();
            let owner_leaf = owner_leaf.split('<').next().unwrap_or(owner_leaf).trim();
            let owner_opt = (!owner_leaf.is_empty()).then(|| owner_leaf.to_owned());
            Some((owner_opt, leaf.trim().to_owned()))
        } else {
            Some((None, txt.to_owned()))
        };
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
