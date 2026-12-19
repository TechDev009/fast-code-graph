use tree_sitter::Node;

use crate::ir::{RawCall, RawImport, RawTypeRef, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

use super::super::shared::unquote;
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
                    let kind = if parent_name.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    self.walk_children(node, Some(idx), Some(&name), flags);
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
                            if sub.kind() == "identifier" {
                                self.parsed.type_refs.push(RawTypeRef {
                                    source_sym_idx: Some(idx),
                                    target_name: self.text(sub).to_owned(),
                                    is_implements: false,
                                    line: Self::line_start(sub),
                                });
                            }
                        }
                    }
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "import_statement" => {
                let raw = self.text(node);
                if let Some(rest) = raw.strip_prefix("import ") {
                    for part in rest.split(',') {
                        let (mod_path, alias) = match part.split_once(" as ") {
                            Some((m, a)) => (m.trim(), a.trim()),
                            None => (part.trim(), part.trim().rsplit('.').next().unwrap_or("")),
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
                let raw = self.text(node);
                if let Some((from_part, imp_part)) = raw.split_once(" import ") {
                    let mod_path = from_part.trim().trim_start_matches("from ").trim();
                    let cleaned = imp_part.trim().trim_matches(|c| c == '(' || c == ')');
                    let mut names = Vec::new();
                    for part in cleaned.split(',') {
                        let part = part.trim();
                        if part.is_empty() || part == "*" {
                            continue;
                        }
                        let (orig, local) = match part.split_once(" as ") {
                            Some((o, a)) => (o.trim(), a.trim()),
                            None => (part, part),
                        };
                        names.push((local.to_owned(), orig.to_owned()));
                    }
                    if !mod_path.is_empty() {
                        self.parsed.imports.push(RawImport {
                            specifier: mod_path.to_owned(),
                            names,
                            namespace: None,
                            line: Self::line_start(node),
                            is_type_only: false,
                        });
                    }
                }
                return;
            }
            "call" => {
                self.maybe_record_django_route(node);
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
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
                    self.walk_children(node, Some(idx), parent_name, inherited_flags);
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
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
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
                    let recv = node
                        .child_by_field_name("receiver")
                        .map(|r| self.text(r).to_owned());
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
                    let kind = if node.kind() == "method_declaration" {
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
                    self.walk_children(node, Some(idx), parent_name, inherited_flags);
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
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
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
                if let Some(n) = node
                    .child_by_field_name("name")
                    .or_else(|| node.child_by_field_name("function"))
                {
                    let callee = self.text(n).trim_start_matches('\\').to_owned();
                    if !callee.is_empty() {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: enclosing_sym,
                            receiver: None,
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

    // ------------------------------------------------------------------
    // Bash
    // ------------------------------------------------------------------
}
