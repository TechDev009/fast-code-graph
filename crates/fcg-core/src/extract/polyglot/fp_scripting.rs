use tree_sitter::Node;

use crate::ir::{SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

use super::super::shared::AstCtx;
use super::PolyCtx;

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_scala(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_definition" | "object_definition" | "trait_definition" | "enum_definition" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let kind = match node.kind() {
                        "object_definition" => SymbolKind::Module,
                        "trait_definition" => SymbolKind::Trait,
                        "enum_definition" => SymbolKind::Enum,
                        _ => SymbolKind::Class,
                    };
                    let head = self.sig_head(node);
                    let flags = inherited_flags | super::visibility_export_flag(&head, false);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    if let Some(ext) = node.child_by_field_name("extend") {
                        self.record_scala_extends(ext, idx);
                    }
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "type_definition" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let head = self.sig_head(node);
                    let flags = inherited_flags | super::visibility_export_flag(&head, false);
                    self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        flags,
                    );
                    return;
                }
            }
            "function_definition" | "function_declaration" => {
                if self.walk_named_fn_with_params(
                    node,
                    parent_name,
                    inherited_flags,
                    false,
                    Self::collect_scala_param_types,
                ) {
                    return;
                }
            }
            "val_definition" => {
                if let (Some(p), Some(t)) = (
                    node.child_by_field_name("pattern"),
                    node.child_by_field_name("type"),
                ) {
                    self.record_var_type(self.text(p), self.text(t));
                } else {
                    self.record_bound_call(node);
                }
            }
            // `this: Suite =>` promises the members of `Suite`.
            "self_type" => {
                if let Some(sym) = enclosing_sym {
                    self.record_scala_extends(node, sym);
                }
            }
            "import_declaration" => {
                let raw = self.text(node).trim();
                let spec = raw
                    .strip_prefix("import ")
                    .unwrap_or(raw)
                    .trim_end_matches(';')
                    .trim();
                if !spec.is_empty() {
                    self.push_import(spec.to_owned(), Vec::new(), None, node);
                }
                return;
            }
            "export_clause" => {
                self.record_scala_export(node);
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

    fn collect_scala_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for p in params.named_children(&mut cursor) {
            if let (Some(name), Some(ty)) =
                (p.child_by_field_name("name"), p.child_by_field_name("type"))
            {
                self.record_var_type(self.text(name), self.text(ty));
            }
        }
    }

    fn record_scala_export(&mut self, node: Node<'_>) {
        let raw = self.text(node).trim();
        let spec = raw
            .strip_prefix("export ")
            .unwrap_or(raw)
            .trim_end_matches(';')
            .trim();
        if spec.is_empty() {
            return;
        }
        let (base, is_wildcard, names) = parse_scala_export(spec);
        if !base.is_empty() && (is_wildcard || !names.is_empty()) {
            self.parsed.reexports.push(crate::ir::RawReexport {
                specifier: base,
                names,
                is_wildcard,
                line: Self::line_start(node),
            });
        }
    }

    fn record_scala_extends(&mut self, ext: Node<'_>, sym_idx: u32) {
        let mut cursor = ext.walk();
        for child in ext.named_children(&mut cursor) {
            if child.kind() == "compound_type" {
                self.record_scala_extends(child, sym_idx);
            } else if matches!(
                child.kind(),
                "type_identifier"
                    | "singleton_type"
                    | "generic_type"
                    | "scoped_type_identifier"
                    | "stable_type_identifier"
            ) {
                let written = self.text(child);
                let base = written.split('[').next().unwrap_or(written);
                let base = base.strip_suffix(".type").unwrap_or(base);
                self.push_supertype(sym_idx, base, true, child);
            }
        }
    }

    pub(super) fn walk_elixir(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        if node.kind() == "call" {
            if let Some(target) = node.child_by_field_name("target") {
                let head = self.text(target).trim();
                match head {
                    "defmodule" | "defprotocol" | "defimpl" => {
                        if let Some(arg) = first_elixir_arg(node) {
                            let name = self.text(arg).trim().to_owned();
                            if !name.is_empty() {
                                let kind = match head {
                                    "defprotocol" => SymbolKind::Trait,
                                    _ => SymbolKind::Module,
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
                    }
                    "def" | "defp" | "defmacro" | "defmacrop" => {
                        if let Some(arg) = first_elixir_arg(node) {
                            let fn_name = elixir_def_name(arg, self.src);
                            if !fn_name.is_empty() {
                                let is_pub = matches!(head, "def" | "defmacro");
                                let is_test = fn_name.starts_with("test_");
                                let flags = inherited_flags
                                    | if is_pub { SYM_FLAG_EXPORTED } else { 0 }
                                    | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                                self.push_fn_and_walk(fn_name, parent_name, node, flags);
                                return;
                            }
                        }
                    }
                    "defdelegate" => {
                        if let Some((spec, names)) = parse_elixir_defdelegate(self.text(node)) {
                            self.parsed.reexports.push(crate::ir::RawReexport {
                                specifier: spec,
                                names,
                                is_wildcard: false,
                                line: Self::line_start(node),
                            });
                        }
                        return;
                    }
                    "alias" | "import" | "use" | "require" => {
                        if let Some(arg) = first_elixir_arg(node) {
                            let spec = self.text(arg).trim();
                            if !spec.is_empty() {
                                // `alias A.B` is what lets `B.f()` name the module.
                                let alias = (head == "alias")
                                    .then(|| spec.rsplit('.').next().unwrap_or(spec).to_owned());
                                self.push_import(spec.to_owned(), Vec::new(), alias, node);
                            }
                        }
                        return;
                    }
                    _ => {
                        self.record_generic_call(target, enclosing_sym, Self::line_start(node));
                    }
                }
            }
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    pub(super) fn walk_haskell(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "header" => {
                if let Some(mod_node) = node.child_by_field_name("module") {
                    let name = self.text(mod_node).trim().to_owned();
                    if !name.is_empty() {
                        self.push_symbol(
                            name,
                            None,
                            SymbolKind::Module,
                            node,
                            inherited_flags | SYM_FLAG_EXPORTED,
                        );
                    }
                }
                return;
            }
            "import" => {
                let raw = self.text(node);
                let after = raw
                    .trim()
                    .strip_prefix("import")
                    .map(str::trim_start)
                    .unwrap_or("");
                let after = after
                    .strip_prefix("qualified")
                    .map(str::trim_start)
                    .unwrap_or(after);
                let spec = after
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !spec.is_empty() {
                    let ns = after
                        .split_once(" as ")
                        .and_then(|(_, rest)| rest.split_whitespace().next())
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    self.push_import(spec.to_owned(), Vec::new(), ns, node);
                }
                return;
            }
            "data_type" | "newtype" | "type_synonym" | "class" => {
                let kind = match node.kind() {
                    "data_type" => SymbolKind::Enum,
                    "newtype" => SymbolKind::Struct,
                    "type_synonym" => SymbolKind::TypeAlias,
                    _ => SymbolKind::Trait,
                };
                if let Some(name) = self
                    .field_name_trimmed(node)
                    .or_else(|| first_haskell_name(node, self.src))
                {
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
            "function" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let is_test = name.starts_with("test") || name.starts_with("prop_");
                    let flags = inherited_flags
                        | SYM_FLAG_EXPORTED
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    self.push_fn_and_walk(name, parent_name, node, flags);
                    return;
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }
}

fn first_elixir_arg(call: Node<'_>) -> Option<Node<'_>> {
    let is_args = |c: &Node<'_>| c.kind() == "arguments";
    let arguments = call.named_children(&mut call.walk()).find(is_args);
    arguments?.named_child(0)
}

fn elixir_def_name(arg: Node<'_>, src: &[u8]) -> String {
    let name_node = if arg.kind() == "call" {
        arg.child_by_field_name("target").unwrap_or(arg)
    } else if arg.kind() == "binary_operator" {
        arg.named_child(0)
            .and_then(|l| {
                (l.kind() == "call")
                    .then(|| l.child_by_field_name("target"))
                    .flatten()
                    .or(Some(l))
            })
            .unwrap_or(arg)
    } else {
        arg
    };
    name_node.utf8_text(src).unwrap_or("").trim().to_owned()
}

fn first_haskell_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    let mut cursor = node.walk();
    let name = node
        .named_children(&mut cursor)
        .filter(|c| matches!(c.kind(), "name" | "constructor" | "variable"))
        .find_map(|c| {
            c.utf8_text(src)
                .ok()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    name
}

fn parse_scala_export(spec: &str) -> (String, bool, Vec<(String, String)>) {
    if let Some((prefix, rest)) = spec.split_once('{') {
        let (mut is_wildcard, mut names) = (false, Vec::new());
        for item in rest
            .split('}')
            .next()
            .unwrap_or(rest)
            .split(',')
            .map(str::trim)
        {
            if matches!(item, "*" | "_") {
                is_wildcard = true;
            } else if !item.is_empty() {
                let (o, l) = item
                    .split_once(" as ")
                    .map_or((item, item), |(o, a)| (o.trim(), a.trim()));
                if !o.is_empty() && !l.is_empty() {
                    names.push((l.to_owned(), o.to_owned()));
                }
            }
        }
        return (
            prefix.trim().trim_end_matches('.').to_owned(),
            is_wildcard,
            names,
        );
    }
    if let Some(base) = spec.strip_suffix(".*").or_else(|| spec.strip_suffix("._")) {
        return (base.trim().to_owned(), true, Vec::new());
    }
    let (orig_path, alias) = spec
        .split_once(" as ")
        .map_or((spec.trim(), None), |(o, a)| (o.trim(), Some(a.trim())));
    let Some((base, orig)) = orig_path.rsplit_once('.') else {
        return (String::new(), false, Vec::new());
    };
    let local = alias.filter(|a| !a.is_empty()).unwrap_or(orig.trim());
    let names = if orig.trim().is_empty() || local.is_empty() {
        Vec::new()
    } else {
        vec![(local.to_owned(), orig.trim().to_owned())]
    };
    (base.trim().to_owned(), false, names)
}

fn parse_elixir_defdelegate(raw: &str) -> Option<(String, Vec<(String, String)>)> {
    let rest = raw.trim().strip_prefix("defdelegate")?.trim_start();
    let local = rest
        .split(['(', ',', ' '])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let (_, after_to) = rest.split_once("to:")?;
    let spec = after_to
        .split([',', '\n', ')'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let target = rest
        .split_once("as:")
        .and_then(|(_, a)| a.split([',', '\n', ')']).next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(local);
    Some((spec.to_owned(), vec![(local.to_owned(), target.to_owned())]))
}
