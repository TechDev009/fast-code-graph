//! `export` statements: what a file passes on, and what its default import names.

use tree_sitter::Node;

use super::ExtractCtx;
use crate::extract::shared::AstCtx;
use crate::extract::ts_js::unquote;
use crate::ir::{RawReexport, SymbolKind, SYM_FLAG_DEFAULT_EXPORT, SYM_FLAG_EXPORTED};

impl ExtractCtx<'_> {
    fn collect_export_clause_names(&self, clause: Node<'_>, names: &mut Vec<(String, String)>) {
        let mut cursor = clause.walk();
        for spec_node in clause.children(&mut cursor) {
            if spec_node.kind() != "export_specifier" {
                continue;
            }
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

    pub(super) fn record_reexport(&mut self, node: Node<'_>, source_node: Node<'_>) {
        let spec = unquote(self.text(source_node)).to_owned();
        let mut names = Vec::new();
        let mut is_wildcard = false;
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "*" => is_wildcard = true,
                // `export * as ns from "./m"`: the original name `*` means the whole module.
                "namespace_export" => {
                    let mut c2 = child.walk();
                    let first = child.named_children(&mut c2).next();
                    if let Some(ns) = first {
                        names.push((self.text(ns).to_owned(), "*".to_owned()));
                    }
                }
                "export_clause" => self.collect_export_clause_names(child, &mut names),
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
    }

    /// Records `export { local }` and `export { local as alias }` without `from` as same-file
    /// re-exports (`specifier: ""`). The graph builder resolves each `local` through `pf.imports`
    /// when imported (named, default, or namespace) or within the same file when renamed locally.
    pub(super) fn record_local_export_aliases(&mut self, node: Node<'_>) {
        let mut names = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "export_clause" {
                self.collect_export_clause_names(child, &mut names);
            }
        }
        if !names.is_empty() {
            self.parsed.reexports.push(RawReexport {
                specifier: String::new(),
                names,
                is_wildcard: false,
                line: Self::line_start(node),
            });
        }
    }

    pub(super) fn handle_export(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        if let Some(source_node) = node.child_by_field_name("source") {
            self.record_reexport(node, source_node);
            return;
        }
        self.record_local_export_aliases(node);
        let exported = inherited_flags | SYM_FLAG_EXPORTED;
        if !self.text(node).starts_with("export default") {
            self.walk_children(node, enclosing_sym, parent_name, exported);
            return;
        }
        if let Some(declaration) = node.child_by_field_name("declaration") {
            let first = self.parsed.symbols.len();
            self.walk_children(node, enclosing_sym, parent_name, exported);
            // The declaration is the default, not the names declared inside it.
            if let Some(name) = declaration.child_by_field_name("name") {
                let name = self.text(name);
                if let Some(symbol) = self.parsed.symbols[first..]
                    .iter_mut()
                    .find(|symbol| symbol.name == name)
                {
                    symbol.flags |= SYM_FLAG_DEFAULT_EXPORT;
                }
            }
            return;
        }
        let Some(value) = node.child_by_field_name("value") else {
            self.walk_children(node, enclosing_sym, parent_name, exported);
            return;
        };
        if let Some(function) = default_function(value) {
            if function != value {
                for field in ["left", "condition"] {
                    if let Some(guard) = value.child_by_field_name(field) {
                        self.walk_node(guard, enclosing_sym, parent_name, inherited_flags);
                    }
                }
            }
            self.record_default_function(function, parent_name, inherited_flags);
            return;
        }
        let original = match value.kind() {
            "identifier" => Some(self.text(value).to_owned()),
            // An object's members are reached through the importer's name for it.
            "object" => Some("*".to_owned()),
            _ => None,
        };
        if let Some(original) = original {
            self.parsed.reexports.push(RawReexport {
                specifier: String::new(),
                names: vec![("default".to_owned(), original)],
                is_wildcard: false,
                line: Self::line_start(node),
            });
        }
        self.walk_children(node, enclosing_sym, parent_name, exported);
    }

    /// The default export is this function, so it owns the calls in its body.
    fn record_default_function(
        &mut self,
        function: Node<'_>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let name = function
            .child_by_field_name("name")
            .map_or("default", |name| self.text(name))
            .to_owned();
        let symbol = self.push_symbol(
            name.clone(),
            parent_name.map(str::to_owned),
            SymbolKind::Function,
            function,
            self.sig_before_body(function),
            inherited_flags | SYM_FLAG_EXPORTED | SYM_FLAG_DEFAULT_EXPORT,
        );
        self.walk_scoped_fn_children(function, symbol, Some(&name), inherited_flags);
    }
}

/// The function a default export hands out: itself, or the one behind `flag && ..` or `flag ? ..`.
fn default_function(value: Node<'_>) -> Option<Node<'_>> {
    let inner = match value.kind() {
        "arrow_function" | "function_expression" | "function" => return Some(value),
        "binary_expression" => value.child_by_field_name("right"),
        "ternary_expression" => value.child_by_field_name("consequence"),
        "parenthesized_expression" => value.named_child(0),
        _ => None,
    };
    inner.and_then(default_function)
}
