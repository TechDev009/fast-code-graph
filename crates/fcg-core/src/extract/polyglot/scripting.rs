use tree_sitter::Node;

use crate::ir::{
    RawCall, RawImport, RawReexport, RawTypeRef, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
};

use super::super::shared::{unquote, AstCtx};
use super::PolyCtx;

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_python(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "decorated_definition" => {
                self.maybe_record_python_routes(node);
            }
            "function_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let is_test = name.starts_with("test_");
                    let flags = inherited_flags
                        | if !name.starts_with('_') {
                            SYM_FLAG_EXPORTED
                        } else {
                            0
                        }
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    let is_method = parent_name.is_some() && python_in_class_body(node);
                    let kind = if is_method {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let owner = is_method.then_some(parent_name).flatten();
                    let idx =
                        self.push_symbol(name.clone(), owner.map(str::to_owned), kind, node, flags);
                    // A nested function sees the enclosing locals, unless a parameter hides one.
                    let saved_var_types = self.var_types.clone();
                    self.collect_python_param_types(node);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    self.var_types = saved_var_types;
                    return;
                }
            }
            "class_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let flags = inherited_flags
                        | if !name.starts_with('_') {
                            SYM_FLAG_EXPORTED
                        } else {
                            0
                        }
                        | if name.starts_with("Test") {
                            SYM_FLAG_IS_TEST
                        } else {
                            0
                        };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Class,
                        node,
                        flags,
                    );
                    if let Some(supers) = node.child_by_field_name("superclasses") {
                        let mut c = supers.walk();
                        for sub in supers.children(&mut c) {
                            if let Some(base) = python_superclass_name(sub, self.src) {
                                self.parsed.type_refs.push(RawTypeRef {
                                    source_sym_idx: Some(idx),
                                    target_name: base,
                                    is_implements: false,
                                    line: Self::line_start(sub),
                                });
                            }
                        }
                    }
                    let prev = std::mem::take(&mut self.class_scope);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    self.class_scope = prev;
                    return;
                }
            }
            "assignment" => {
                self.collect_python_assignment_type(node);
            }
            "import_statement" => {
                let raw = strip_python_comments(self.text(node));
                if let Some(rest) = raw.trim().strip_prefix("import ") {
                    for part in rest.split(',') {
                        // Without `as`, code names the module by its whole path: `a.b.f()`.
                        let (mod_path, alias) = match part.split_once(" as ") {
                            Some((m, a)) => (m.trim(), a.trim()),
                            None => (part.trim(), part.trim()),
                        };
                        if !mod_path.is_empty() {
                            self.parsed.imports.push(RawImport {
                                specifier: mod_path.to_owned(),
                                names: Vec::new(),
                                namespace: (!alias.is_empty()).then(|| alias.to_owned()),
                                line: Self::line_start(node),
                                is_type_only: false,
                            });
                        }
                    }
                }
                return;
            }
            "import_from_statement" => {
                let raw = strip_python_comments(self.text(node));
                if let Some((from_part, imp_part)) = raw.split_once(" import ") {
                    let mod_path = from_part.trim().trim_start_matches("from ").trim();
                    let cleaned = imp_part.trim().trim_matches(|c| c == '(' || c == ')');
                    let mut names = Vec::new();
                    let mut is_wildcard = false;
                    for part in cleaned.split(',') {
                        let part = part.trim();
                        if part.is_empty() {
                            continue;
                        }
                        if part == "*" {
                            is_wildcard = true;
                            continue;
                        }
                        let (orig, local) = match part.split_once(" as ") {
                            Some((o, a)) => (o.trim(), a.trim()),
                            None => (part, part),
                        };
                        if !local.is_empty() && !orig.is_empty() {
                            names.push((local.to_owned(), orig.to_owned()));
                        }
                    }
                    if !mod_path.is_empty() {
                        let line = Self::line_start(node);
                        if enclosing_sym.is_none() && (is_wildcard || !names.is_empty()) {
                            self.parsed.reexports.push(RawReexport {
                                specifier: mod_path.to_owned(),
                                names: names.clone(),
                                is_wildcard,
                                line,
                            });
                        }
                        self.parsed.imports.push(RawImport {
                            specifier: mod_path.to_owned(),
                            names,
                            namespace: None,
                            line,
                            is_type_only: false,
                        });
                    }
                }
                return;
            }
            "call" => {
                self.maybe_record_django_route(node);
                if let Some(func) = node.child_by_field_name("function") {
                    let func_txt = self.text(func);
                    let method_leaf = func_txt.rsplit('.').next().unwrap_or(func_txt).trim();
                    crate::extract::framework::record_polyglot_event_call(
                        self.src,
                        node,
                        method_leaf,
                        enclosing_sym,
                        self.parsed,
                    );
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn collect_python_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for param in params.named_children(&mut cursor) {
            let text = self.text(param).split([':', '=']).next().unwrap_or("");
            self.var_types.remove(text.trim_matches(['*', ' ']));
            if !matches!(param.kind(), "typed_parameter" | "typed_default_parameter") {
                continue;
            }
            let Some(ty_node) = param.child_by_field_name("type") else {
                continue;
            };
            let Some(name_node) = param
                .child_by_field_name("name")
                .or_else(|| param.named_child(0))
            else {
                continue;
            };
            let var = self.text(name_node).trim();
            if var.is_empty() || matches!(var, "self" | "cls") {
                continue;
            }
            if let Some(ty) = python_simple_type_name(self.text(ty_node)) {
                self.var_types.insert(var.to_owned(), ty);
            }
        }
    }

    fn collect_python_assignment_type(&mut self, node: Node<'_>) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let var = self.text(left).trim();
        let is_self_attr = left.kind() == "attribute" && var.starts_with("self.");
        if var.is_empty() || (left.kind() != "identifier" && !is_self_attr) {
            return;
        }
        let raw_ty = node
            .child_by_field_name("type")
            .map(|t| self.text(t))
            .or_else(|| {
                let r = node.child_by_field_name("right")?;
                (r.kind() == "call")
                    .then(|| r.child_by_field_name("function"))
                    .flatten()
                    .map(|f| self.text(f))
            });
        if let Some(ty) = raw_ty {
            self.record_var_or_field(is_self_attr, var, ty);
            if !is_self_attr && node.child_by_field_name("type").is_none() {
                self.record_pending(var, ty);
            }
        }
    }

    // ------------------------------------------------------------------
    // Go
    // ------------------------------------------------------------------

    pub(super) fn walk_ruby(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "method" | "singleton_method" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    self.push_fn_and_walk(
                        name,
                        parent_name,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    return;
                }
            }
            "class" | "module" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = if node.kind() == "module" {
                        SymbolKind::Module
                    } else {
                        SymbolKind::Class
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    if node.kind() == "class" {
                        if let Some(sup) = node.child_by_field_name("superclass") {
                            let raw = self.text(sup).trim().trim_start_matches('<').trim();
                            let leaf = raw.rsplit("::").next().unwrap_or(raw).trim();
                            if !leaf.is_empty()
                                && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                            {
                                self.parsed.type_refs.push(RawTypeRef {
                                    source_sym_idx: Some(idx),
                                    target_name: leaf.to_owned(),
                                    is_implements: false,
                                    line: Self::line_start(sup),
                                });
                            }
                        }
                    }
                    let prev = std::mem::take(&mut self.class_scope);
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    self.class_scope = prev;
                    return;
                }
            }
            "assignment" => {
                if let (Some(lhs), Some(rhs)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    if matches!(lhs.kind(), "identifier" | "instance_variable")
                        && rhs.kind() == "call"
                        && rhs.child_by_field_name("method").map(|m| self.text(m)) == Some("new")
                    {
                        if let Some(recv) = rhs.child_by_field_name("receiver") {
                            self.record_var_or_field(
                                lhs.kind() == "instance_variable",
                                self.text(lhs),
                                self.text(recv),
                            );
                        }
                    }
                }
            }
            "call" => {
                if let Some(method) = node.child_by_field_name("method") {
                    let mname = self.text(method);
                    if mname == "require" || mname == "require_relative" {
                        if let Some(args) = node.child_by_field_name("arguments") {
                            let spec =
                                unquote(self.text(args).trim_matches(|c| c == '(' || c == ')'))
                                    .to_owned();
                            if !spec.is_empty() {
                                let prefixed =
                                    if mname == "require_relative" && !spec.starts_with('.') {
                                        format!("./{spec}")
                                    } else {
                                        spec
                                    };
                                self.parsed.imports.push(RawImport {
                                    specifier: prefixed,
                                    names: Vec::new(),
                                    namespace: None,
                                    line: Self::line_start(node),
                                    is_type_only: false,
                                });
                            }
                        }
                        return;
                    }
                    self.maybe_record_rails_route(node, mname);
                    let recv = node.child_by_field_name("receiver").map(|r| {
                        let raw = self.text(r).trim();
                        self.normalize_generic_receiver(raw)
                    });
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: recv,
                        callee: mname.to_owned(),
                        line: Self::line_start(node),
                    });
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // PHP
    // ------------------------------------------------------------------
    pub(super) fn walk_php(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_definition" | "method_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = if parent_name.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let idx = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    let saved = std::mem::take(&mut self.var_types);
                    self.collect_php_param_types(node);
                    self.walk_children(node, Some(idx), parent_name, inherited_flags);
                    self.var_types = saved;
                    return;
                }
            }
            "class_declaration" | "interface_declaration" | "trait_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = match node.kind() {
                        "interface_declaration" => SymbolKind::Interface,
                        "trait_declaration" => SymbolKind::Trait,
                        _ => SymbolKind::Class,
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    let prev = std::mem::take(&mut self.class_scope);
                    self.collect_php_inheritance(node, idx);
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    self.class_scope = prev;
                    return;
                }
            }
            "assignment_expression" => {
                self.collect_php_assignment_type(node);
            }
            "namespace_use_declaration" => {
                let raw = self.text(node);
                let cleaned = raw
                    .trim()
                    .trim_start_matches("use ")
                    .trim_end_matches(';')
                    .trim();
                if !cleaned.is_empty() {
                    let (orig, local) = match cleaned.split_once(" as ") {
                        Some((o, a)) => (o.trim(), a.trim()),
                        None => (cleaned, cleaned.rsplit('\\').next().unwrap_or(cleaned)),
                    };
                    self.parsed.imports.push(RawImport {
                        specifier: orig.replace('\\', "/"),
                        names: vec![(local.to_owned(), local.to_owned())],
                        namespace: None,
                        line: Self::line_start(node),
                        is_type_only: false,
                    });
                }
                return;
            }
            "function_call_expression" | "member_call_expression" | "scoped_call_expression" => {
                if node.kind() == "scoped_call_expression" {
                    self.maybe_record_laravel_route(node);
                }
                let receiver = match node.kind() {
                    "member_call_expression" => node.child_by_field_name("object").map(|o| {
                        let raw = self.text(o).trim().trim_start_matches('$');
                        if raw == "this" {
                            "this".to_owned()
                        } else {
                            self.normalize_generic_receiver(raw)
                        }
                    }),
                    "scoped_call_expression" => node.child_by_field_name("scope").map(|s| {
                        let raw = self.text(s).trim().trim_start_matches('\\');
                        let leaf = raw.rsplit('\\').next().unwrap_or(raw).trim();
                        if matches!(leaf, "self" | "static") {
                            parent_name.unwrap_or("self").to_owned()
                        } else if leaf == "parent" {
                            "super".to_owned()
                        } else {
                            leaf.to_owned()
                        }
                    }),
                    _ => None,
                };
                if let Some(n) = node
                    .child_by_field_name("name")
                    .or_else(|| node.child_by_field_name("function"))
                {
                    let callee = self.text(n).trim_start_matches('\\').to_owned();
                    if !callee.is_empty() {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: enclosing_sym,
                            receiver,
                            callee,
                            line: Self::line_start(node),
                        });
                    }
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn collect_php_inheritance(&mut self, class_node: Node<'_>, sym_idx: u32) {
        let mut cursor = class_node.walk();
        for child in class_node.named_children(&mut cursor) {
            let is_impl = match child.kind() {
                "base_clause" => false,
                "class_interface_clause" => true,
                _ => continue,
            };
            let mut inner = child.walk();
            for ty in child.named_children(&mut inner) {
                let raw = self.text(ty).trim().trim_start_matches('\\');
                let leaf = raw.rsplit('\\').next().unwrap_or(raw).trim();
                if !leaf.is_empty() && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    self.parsed.type_refs.push(RawTypeRef {
                        source_sym_idx: Some(sym_idx),
                        target_name: leaf.to_owned(),
                        is_implements: is_impl,
                        line: Self::line_start(ty),
                    });
                }
            }
        }
    }

    fn collect_php_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for param in params.named_children(&mut cursor) {
            if let (Some(ty_node), Some(name_node)) = (
                param.child_by_field_name("type"),
                param.child_by_field_name("name"),
            ) {
                self.record_var_type(self.text(name_node), self.text(ty_node));
                // A promoted constructor parameter is a property too.
                if param.kind() == "property_promotion_parameter" {
                    self.record_var_or_field(true, self.text(name_node), self.text(ty_node));
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Bash
    // ------------------------------------------------------------------
}

fn python_in_class_body(fn_node: Node<'_>) -> bool {
    let mut cur = fn_node.parent();
    while let Some(p) = cur {
        match p.kind() {
            "block" | "decorated_definition" => cur = p.parent(),
            "class_definition" => return true,
            _ => return false,
        }
    }
    false
}

fn python_superclass_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    let raw = node.utf8_text(src).ok()?.trim();
    match node.kind() {
        "identifier" => (!raw.is_empty()).then(|| raw.to_owned()),
        "attribute" => raw
            .rsplit('.')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        "subscript" => {
            let base = raw.split('[').next()?.trim();
            base.rsplit('.')
                .next()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
                .map(str::to_owned)
        }
        _ => None,
    }
}

fn strip_python_comments(raw: &str) -> String {
    raw.lines()
        .map(|l| l.split('#').next().unwrap_or(l).trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn python_simple_type_name(raw: &str) -> Option<String> {
    let trimmed = crate::returns::unwrap_optional(raw);
    let base = trimmed.split(['[', '|']).next().unwrap_or(trimmed).trim();
    let leaf = base.rsplit('.').next().unwrap_or(base).trim();
    const BUILTINS: &[&str] = &[
        "int", "str", "float", "bool", "bytes", "None", "Any", "object", "list", "dict", "set",
        "tuple",
    ];
    let valid = !leaf.is_empty()
        && leaf.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !BUILTINS.contains(&leaf);
    valid.then(|| leaf.to_owned())
}
