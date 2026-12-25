use tree_sitter::Node;

use crate::ir::{Lang, RawCall, RawImport, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

use super::super::shared::AstCtx;
use super::{first_identifier_text, visibility_export_flag, PolyCtx};

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_java_csharp(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_declaration"
            | "struct_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {
                if let Some(name) = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_owned())
                    .or_else(|| first_identifier_text(node, self.src))
                {
                    let kind = match node.kind() {
                        "struct_declaration" => SymbolKind::Struct,
                        "interface_declaration" => SymbolKind::Interface,
                        "enum_declaration" => SymbolKind::Enum,
                        _ => SymbolKind::Class,
                    };
                    let flags = inherited_flags | SYM_FLAG_EXPORTED;
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    let prev_scope = std::mem::take(&mut self.class_scope);
                    self.class_scope.route_prefix = self.extract_spring_class_prefix(node);
                    self.record_java_di_fields(node, idx);
                    self.record_csharp_members(node);
                    self.collect_java_csharp_inheritance(node, idx);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    self.class_scope = prev_scope;
                    return;
                }
            }
            "method_declaration" | "constructor_declaration" => {
                if let Some(name) = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_owned())
                    .or_else(|| first_identifier_text(node, self.src))
                {
                    let raw = self.text(node);
                    let is_test = raw.contains("@Test")
                        || raw.contains("[Fact]")
                        || raw.contains("[Test]")
                        || name.starts_with("test");
                    let flags = inherited_flags
                        | SYM_FLAG_EXPORTED
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Method,
                        node,
                        flags,
                    );
                    self.maybe_record_spring_routes(node, &name);
                    let saved = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    self.record_java_param_types(node);
                    self.record_csharp_param_types(node);
                    self.walk_children(node, Some(idx), parent_name, flags);
                    if let Some(prev) = saved {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
            }
            "using_directive" if self.record_csharp_static_using(node) => return,
            "local_function_statement" => self.record_csharp_local_function(node),
            "object_creation_expression" if self.lang == Lang::CSharp => {
                self.record_csharp_creation(node, enclosing_sym);
            }
            "import_declaration" | "using_directive" => {
                let raw = self.text(node);
                let cleaned = raw
                    .trim()
                    .trim_start_matches("import ")
                    .trim_start_matches("static ")
                    .trim_start_matches("using ")
                    .trim_start_matches("global ")
                    .trim_start_matches("using ")
                    .trim_end_matches(';')
                    .trim();
                if !cleaned.is_empty() {
                    let (alias, target) = if node.kind() == "using_directive" {
                        match cleaned.split_once('=') {
                            Some((lhs, rhs)) => (Some(lhs.trim()), rhs.trim()),
                            None => (None, cleaned),
                        }
                    } else {
                        (None, cleaned)
                    };
                    let leaf = target.rsplit('.').next().unwrap_or(target);
                    let names = if leaf == "*" {
                        Vec::new()
                    } else {
                        let local = alias.unwrap_or(leaf);
                        if let Some(a) = alias {
                            self.record_var_type(a, leaf);
                        }
                        vec![(local.to_owned(), leaf.to_owned())]
                    };
                    self.parsed.imports.push(RawImport {
                        specifier: target.to_owned(),
                        names,
                        namespace: None,
                        line: Self::line_start(node),
                        is_type_only: false,
                    });
                }
                return;
            }
            "method_invocation" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let recv = node.child_by_field_name("object").map(|o| {
                        if let Some(mark) = self.java_chain_mark(o) {
                            return mark;
                        }
                        let raw = self.text(o).trim();
                        let field = raw.strip_prefix("this.").unwrap_or(raw);
                        self.var_types
                            .get(field)
                            .or_else(|| self.class_scope.field_types.get(field))
                            .cloned()
                            .unwrap_or_else(|| self.normalize_generic_receiver(raw))
                    });
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: recv,
                        callee: self.text(n).to_owned(),
                        line: Self::line_start(node),
                    });
                }
            }
            "local_variable_declaration" | "local_declaration_statement" => {
                self.record_java_csharp_local_type(node);
            }
            "invocation_expression" => {
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    /// `Type.make().with().add()`: only the graph build sees what each step returns, so the
    /// receiver carries the steps.
    fn java_chain_mark(&self, mut object: Node<'_>) -> Option<String> {
        if self.lang != Lang::Java {
            return None;
        }
        let mut steps = Vec::new();
        while object.kind() == "method_invocation" {
            steps.push(self.text(object.child_by_field_name("name")?));
            object = object.child_by_field_name("object")?;
        }
        let base = self.text(object);
        let class = base.starts_with(|c: char| c.is_ascii_uppercase())
            && base.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !class || steps.is_empty() {
            return None;
        }
        steps.reverse();
        Some(format!("<expr>={base}.{}", steps.join(">")))
    }

    fn record_java_csharp_local_type(&mut self, node: Node<'_>) {
        // C# wraps `variable_declaration` inside `local_declaration_statement`.
        let decl = if node.kind() == "local_declaration_statement" {
            let mut cursor = node.walk();
            let found = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "variable_declaration");
            let Some(d) = found else { return };
            d
        } else {
            node
        };
        let Some(ty_node) = decl.child_by_field_name("type") else {
            return;
        };
        let ty_text = self.text(ty_node).trim();
        if ty_text == "var" {
            self.record_bound_call(decl);
            return;
        }
        let ty_owned = ty_text.to_owned();
        let mut cursor = decl.walk();
        for child in decl.named_children(&mut cursor) {
            if child.kind() != "variable_declarator" {
                continue;
            }
            if let Some(name_node) = child.child_by_field_name("name") {
                self.record_var_type(self.text(name_node), &ty_owned);
            }
        }
    }

    fn collect_java_csharp_inheritance(&mut self, class_node: Node<'_>, sym_idx: u32) {
        let mut cursor = class_node.walk();
        for child in class_node.named_children(&mut cursor) {
            let is_impl = match child.kind() {
                "superclass" | "extends_interfaces" => false,
                "super_interfaces" | "base_list" => true,
                _ => continue,
            };
            let mut inner = child.walk();
            for ty in child.named_children(&mut inner) {
                let raw = self.text(ty);
                let base = raw
                    .trim()
                    .strip_prefix("extends ")
                    .or_else(|| raw.trim().strip_prefix("implements "))
                    .unwrap_or(raw);
                self.push_supertype(sym_idx, base, is_impl, ty);
            }
        }
    }

    // ------------------------------------------------------------------
    // C & C++
    // ------------------------------------------------------------------

    pub(super) fn walk_kotlin(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_declaration" | "object_declaration" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let head = self.sig_head(node);
                    let decl_prefix = head.split(&name).next().unwrap_or(&head);
                    let kind = if node.kind() == "object_declaration" {
                        SymbolKind::Class
                    } else if decl_prefix.split_whitespace().any(|t| t == "interface") {
                        SymbolKind::Interface
                    } else if decl_prefix.split_whitespace().any(|t| t == "enum") {
                        SymbolKind::Enum
                    } else {
                        SymbolKind::Class
                    };
                    let flags = inherited_flags | visibility_export_flag(&head, false);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        if child.kind() == "delegation_specifiers" {
                            let mut c2 = child.walk();
                            for spec in child.children(&mut c2) {
                                if spec.kind() == "delegation_specifier" {
                                    let raw = self.text(spec).to_owned();
                                    self.push_supertype(
                                        idx,
                                        &raw,
                                        kind != SymbolKind::Interface,
                                        spec,
                                    );
                                }
                            }
                        }
                    }
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "companion_object" => {
                self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
                return;
            }
            "function_declaration" => {
                self.record_kotlin_last_param(node, self.parsed.symbols.len());
                if self.walk_named_fn_with_params(
                    node,
                    parent_name,
                    inherited_flags,
                    false,
                    Self::collect_kotlin_param_types,
                ) {
                    return;
                }
            }
            "property_declaration" => {
                self.collect_kotlin_property_type(node);
                self.record_bound_call(node);
            }
            "type_alias" => {
                self.record_kotlin_alias(node);
                if let Some(name) = first_identifier_text(node, self.src) {
                    let flags =
                        inherited_flags | visibility_export_flag(&self.sig_head(node), false);
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        flags,
                    );
                    return;
                }
            }
            "package_header" => {
                let header = self.text(node).trim().trim_end_matches(';');
                header
                    .strip_prefix("package")
                    .unwrap_or(header)
                    .trim()
                    .clone_into(&mut self.parsed.kotlin.package);
            }
            "import" => {
                let raw = self.text(node).trim();
                let cleaned = raw
                    .strip_prefix("import ")
                    .unwrap_or(raw)
                    .trim_end_matches(';')
                    .trim();
                let (spec, alias) = match cleaned.split_once(" as ") {
                    Some((lhs, rhs)) => (lhs.trim(), Some(rhs.trim())),
                    None => (cleaned, None),
                };
                if !spec.is_empty() {
                    let leaf = spec.rsplit('.').next().unwrap_or(spec);
                    let names = if leaf == "*" {
                        Vec::new()
                    } else {
                        vec![(alias.unwrap_or(leaf).to_owned(), leaf.to_owned())]
                    };
                    self.push_import(spec.to_owned(), names, None, node);
                }
                return;
            }
            "call_expression" => {
                self.record_kotlin_lambda_call(node);
                self.record_first_child_call(node, enclosing_sym);
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn collect_kotlin_param_types(&mut self, fn_node: Node<'_>) {
        let mut cursor = fn_node.walk();
        for child in fn_node.named_children(&mut cursor) {
            if child.kind() != "function_value_parameters" {
                continue;
            }
            let mut inner = child.walk();
            for param in child.named_children(&mut inner) {
                if param.kind() != "parameter" {
                    continue;
                }
                if let (Some(name_node), Some(ty_node)) = (
                    param.named_child(0),
                    param
                        .child_by_field_name("type")
                        .or_else(|| param.named_child(1)),
                ) {
                    self.record_var_type(self.text(name_node), self.text(ty_node));
                }
            }
        }
    }

    fn collect_kotlin_property_type(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "variable_declaration" {
                if let (Some(name_node), Some(ty_node)) =
                    (child.named_child(0), child.named_child(1))
                {
                    self.record_var_type(self.text(name_node), self.text(ty_node));
                }
            }
        }
    }

    pub(super) fn walk_swift(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_declaration" | "protocol_declaration" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let decl_kind = if node.kind() == "protocol_declaration" {
                        "protocol"
                    } else {
                        node.child_by_field_name("declaration_kind")
                            .map_or("class", |k| self.text(k).trim())
                    };
                    let kind = match decl_kind {
                        "struct" => SymbolKind::Struct,
                        "enum" => SymbolKind::Enum,
                        "protocol" => SymbolKind::Trait,
                        _ => SymbolKind::Class,
                    };
                    let flags =
                        inherited_flags | visibility_export_flag(&self.sig_head(node), true);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    if decl_kind == "extension" {
                        self.push_supertype(idx, &name, false, node);
                    }
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        if child.kind() == "inheritance_specifier" {
                            let target_node =
                                child.child_by_field_name("inherits_from").unwrap_or(child);
                            let raw = self.text(target_node).to_owned();
                            self.push_supertype(idx, &raw, true, child);
                        }
                    }
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "function_declaration" | "protocol_function_declaration" => {
                let head = self.sig_head(node);
                let typed = head.contains("static ") || head.contains("class func ");
                let flags = inherited_flags | if typed { crate::ir::SYM_FLAG_STATIC } else { 0 };
                if self.walk_named_fn_with_params(
                    node,
                    parent_name,
                    flags,
                    true,
                    Self::collect_swift_param_types,
                ) {
                    return;
                }
            }
            "init_declaration" => {
                let flags = inherited_flags | visibility_export_flag(&self.sig_head(node), true);
                let idx = self.push_symbol(
                    "init".to_owned(),
                    parent_name.map(str::to_owned),
                    SymbolKind::Method,
                    node,
                    flags,
                );
                let saved = std::mem::take(&mut self.var_types);
                self.collect_swift_param_types(node);
                self.walk_children(node, Some(idx), parent_name, flags);
                self.var_types = saved;
                return;
            }
            "typealias_declaration" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let flags =
                        inherited_flags | visibility_export_flag(&self.sig_head(node), true);
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        flags,
                    );
                    return;
                }
            }
            "import_declaration" => {
                let raw = self.text(node).trim();
                let mut rest = raw
                    .trim_start_matches("@testable ")
                    .trim()
                    .strip_prefix("import ")
                    .unwrap_or("")
                    .trim();
                for kind_kw in [
                    "typealias ",
                    "struct ",
                    "class ",
                    "enum ",
                    "protocol ",
                    "let ",
                    "var ",
                    "func ",
                ] {
                    if let Some(after) = rest.strip_prefix(kind_kw) {
                        rest = after.trim();
                        break;
                    }
                }
                let spec = rest.split_whitespace().next().unwrap_or("").trim();
                if !spec.is_empty() {
                    let leaf = spec.rsplit('.').next().unwrap_or(spec);
                    self.push_import(
                        spec.to_owned(),
                        vec![(leaf.to_owned(), leaf.to_owned())],
                        Some(leaf.to_owned()),
                        node,
                    );
                }
                return;
            }
            "call_expression" => self.record_first_child_call(node, enclosing_sym),
            "property_declaration" => {
                self.collect_swift_property_type(node);
                self.record_bound_call(node);
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn collect_swift_property_type(&mut self, node: Node<'_>) {
        // In tree-sitter-swift, `property_declaration` has `pattern` and `type_annotation`
        // as siblings (or nested inside `pattern`).
        let mut var_name: Option<String> = None;
        let mut ty_text: Option<String> = None;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "pattern" => {
                    let id = child
                        .child_by_field_name("bound_identifier")
                        .or_else(|| child.named_child(0));
                    if let Some(id_node) = id {
                        let v = self.text(id_node).trim();
                        if !v.is_empty() && v != "_" {
                            var_name = Some(v.to_owned());
                        }
                    }
                    let mut inner = child.walk();
                    for sub in child.named_children(&mut inner) {
                        if sub.kind() == "type_annotation" {
                            ty_text =
                                Some(self.text(sub).trim_start_matches(':').trim().to_owned());
                        }
                    }
                }
                "type_annotation" => {
                    ty_text = Some(self.text(child).trim_start_matches(':').trim().to_owned());
                }
                _ => {}
            }
        }
        if let (Some(v), Some(ty)) = (var_name, ty_text) {
            self.record_var_type(&v, &ty);
        }
    }

    fn collect_swift_param_types(&mut self, fn_node: Node<'_>) {
        let mut cursor = fn_node.walk();
        for child in fn_node.named_children(&mut cursor) {
            if child.kind() != "parameter" {
                continue;
            }
            let Some(name_node) = child.child_by_field_name("name") else {
                continue;
            };
            let Some(ty_node) = child.child_by_field_name("type") else {
                continue;
            };
            let var = self.text(name_node).trim();
            if var != "_" {
                self.record_var_type(var, self.text(ty_node));
            }
        }
    }
}
