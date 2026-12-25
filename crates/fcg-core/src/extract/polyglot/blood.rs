use tree_sitter::Node;

use crate::ir::{SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

use super::super::shared::{unquote, AstCtx};
use super::PolyCtx;

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_blood(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "namespace_item" => {
                if let Some(ns) = blood_namespace_name(node, self.src) {
                    self.push_symbol(ns, None, SymbolKind::Module, node, SYM_FLAG_EXPORTED);
                }
                return;
            }
            "fn_item" => {
                if let Some((owner, name)) = blood_item_name(node, self.src) {
                    let flags = inherited_flags | blood_visibility_flag(node, self.src);
                    let effective_parent = owner.as_deref().or(parent_name);
                    let kind = if effective_parent.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let idx = self.push_symbol(
                        name,
                        effective_parent.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    let saved_var_types = self.var_types.clone();
                    self.collect_blood_params(node);
                    self.walk_children(node, Some(idx), effective_parent, flags);
                    self.var_types = saved_var_types;
                    return;
                }
            }
            "struct_item" | "enum_item" | "service_item" | "trait_item" => {
                if let Some((_, name)) = blood_item_name(node, self.src) {
                    let kind = match node.kind() {
                        "enum_item" => SymbolKind::Enum,
                        "service_item" => SymbolKind::Interface,
                        "trait_item" => SymbolKind::Trait,
                        _ => SymbolKind::Struct,
                    };
                    let flags = inherited_flags | blood_visibility_flag(node, self.src);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    let prev_scope = (node.kind() == "struct_item")
                        .then(|| std::mem::take(&mut self.class_scope));
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    if let Some(scope) = prev_scope {
                        self.class_scope = scope;
                    }
                    return;
                }
            }
            "layer_item" => {
                if let Some((_, name)) = blood_item_name(node, self.src) {
                    let flags = inherited_flags | blood_visibility_flag(node, self.src);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Struct,
                        node,
                        flags,
                    );
                    self.collect_blood_layer_services(node, idx);
                    let saved_var_types = self.var_types.clone();
                    self.collect_blood_params(node);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    self.var_types = saved_var_types;
                    return;
                }
            }
            "impl_item" => {
                let target_type = node
                    .child_by_field_name("type")
                    .map(|t| blood_type_leaf(self.text(t)))
                    .filter(|s| !s.is_empty());
                if let Some(ref ty) = target_type {
                    if let Some(tr) = node.child_by_field_name("trait") {
                        let trait_name = blood_type_leaf(self.text(tr));
                        if !trait_name.is_empty() {
                            if let Some(sym_idx) = self.find_blood_type_sym(ty) {
                                self.push_supertype(sym_idx, &trait_name, true, tr);
                            }
                        }
                    }
                }
                let next_parent = target_type.as_deref().or(parent_name);
                self.walk_children(node, enclosing_sym, next_parent, inherited_flags);
                return;
            }
            "type_item" | "const_item" | "bundle_item" => {
                if let Some((owner, name)) = blood_item_name(node, self.src) {
                    let kind = match node.kind() {
                        "type_item" => SymbolKind::TypeAlias,
                        _ => SymbolKind::Const,
                    };
                    let flags = inherited_flags | blood_visibility_flag(node, self.src);
                    let effective_parent = owner.as_deref().or(parent_name);
                    let idx = self.push_symbol(
                        name,
                        effective_parent.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    self.walk_children(node, Some(idx), parent_name, flags);
                    return;
                }
            }
            "test_item" => {
                let test_name = node
                    .child_by_field_name("name")
                    .map(|n| unquote(self.text(n)).trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "test".to_owned());
                let flags = inherited_flags | SYM_FLAG_IS_TEST;
                let idx = self.push_symbol(test_name, None, SymbolKind::Function, node, flags);
                let saved_var_types = self.var_types.clone();
                self.collect_blood_params(node);
                self.walk_children(node, Some(idx), None, flags);
                self.var_types = saved_var_types;
                return;
            }
            "field" => {
                if let (Some(n), Some(t)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("type"),
                ) {
                    self.record_var_or_field(true, self.text(n), &blood_type_leaf(self.text(t)));
                }
            }
            "let_statement" | "let_member" => {
                self.record_blood_let_type(node);
            }
            "call_expr" | "generic_call_expr" => {
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn collect_blood_params(&mut self, node: Node<'_>) {
        let Some(params) = node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for child in params.named_children(&mut cursor) {
            if child.kind() != "parameter" {
                continue;
            }
            if let (Some(n), Some(t)) = (
                child.child_by_field_name("name"),
                child.child_by_field_name("type"),
            ) {
                self.record_var_type(self.text(n), &blood_type_leaf(self.text(t)));
            }
        }
    }

    fn collect_blood_layer_services(&mut self, node: Node<'_>, sym_idx: u32) {
        let mut cursor = node.walk();
        for child in node.children_by_field_name("service", &mut cursor) {
            let svc = blood_type_leaf(self.text(child));
            if !svc.is_empty() {
                self.push_supertype(sym_idx, &svc, true, child);
            }
        }
    }

    fn find_blood_type_sym(&self, ty_name: &str) -> Option<u32> {
        self.parsed
            .symbols
            .iter()
            .position(|s| {
                s.name == ty_name
                    && matches!(
                        s.kind,
                        SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Interface
                    )
            })
            .and_then(|i| u32::try_from(i).ok())
    }

    fn record_blood_let_type(&mut self, node: Node<'_>) {
        let Some(pat) = node
            .child_by_field_name("pattern")
            .or_else(|| node.child_by_field_name("name"))
        else {
            return;
        };
        let var = self.text(pat).trim();
        if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return;
        }
        if let Some(ty) = node.child_by_field_name("type") {
            let leaf = blood_type_leaf(self.text(ty));
            if !leaf.is_empty() {
                self.record_var_type(var, &leaf);
                return;
            }
        }
        let Some(val) = node.child_by_field_name("value") else {
            return;
        };
        let inner = if val.kind() == "question_expr" {
            val.named_child(0).unwrap_or(val)
        } else {
            val
        };
        match inner.kind() {
            "construct_expr" => {
                if let Some(head) = inner.named_child(0) {
                    let leaf = blood_type_leaf(self.text(head));
                    if !leaf.is_empty() {
                        self.record_var_type(var, &leaf);
                    }
                }
            }
            "call_expr" | "generic_call_expr" => {
                if let Some(func) = inner.child_by_field_name("function") {
                    let raw = self.text(func).trim();
                    let callee = raw.rsplit('.').next().unwrap_or(raw).trim();
                    if let Some(ret) = self.fn_return_types.get(callee).cloned() {
                        self.record_var_type(var, &ret);
                    } else {
                        self.record_pending(var, raw);
                    }
                }
            }
            _ => {}
        }
    }
}

fn blood_item_name(node: Node<'_>, src: &[u8]) -> Option<(Option<String>, String)> {
    let mut cursor = node.walk();
    let parts: Vec<&str> = node
        .children_by_field_name("name", &mut cursor)
        .filter(Node::is_named)
        .filter_map(|n| n.utf8_text(src).ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    let leaf = (*parts.last()?).to_owned();
    let owner = (parts.len() >= 2).then(|| parts[parts.len() - 2].to_owned());
    Some((owner, leaf))
}

fn blood_visibility_flag(node: Node<'_>, src: &[u8]) -> u8 {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "visibility" {
            return if child.utf8_text(src).ok().map(str::trim) == Some("priv") {
                0
            } else {
                SYM_FLAG_EXPORTED
            };
        }
    }
    // Unmarked top-level items in Blood are package-visible across files in the same namespace.
    SYM_FLAG_EXPORTED
}

fn blood_namespace_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    let raw = node.utf8_text(src).ok()?.trim();
    let rest = raw
        .strip_prefix("namespace")?
        .trim()
        .trim_end_matches(';')
        .trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

fn blood_type_leaf(raw: &str) -> String {
    let mut t = raw.trim();
    for prefix in ["view ", "dyn ", "mut ", "move "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            t = rest.trim();
        }
    }
    let base = t.split('<').next().unwrap_or(t).trim();
    let leaf = base.rsplit('.').next().unwrap_or(base).trim();
    if leaf.starts_with(|c: char| c.is_ascii_uppercase())
        && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        leaf.to_owned()
    } else {
        String::new()
    }
}
