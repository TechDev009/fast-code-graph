//! `export ... from "./m"`: names a barrel passes on.

use tree_sitter::Node;

use super::ExtractCtx;
use crate::extract::shared::AstCtx;
use crate::extract::ts_js::unquote;
use crate::ir::RawReexport;

impl ExtractCtx<'_> {
    fn collect_export_clause_names(
        &self,
        clause: Node<'_>,
        only_renamed: bool,
        names: &mut Vec<(String, String)>,
    ) {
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
            if !orig.is_empty() && (!only_renamed || alias != orig) {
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
                "export_clause" => self.collect_export_clause_names(child, false, &mut names),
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

    /// Records renamed local exports (`export { local as alias }`) as same-file re-exports
    /// (`specifier: ""`) so importers of `alias` resolve directly to `local` without adding
    /// duplicate symbols to the file outline.
    pub(super) fn record_local_export_aliases(&mut self, node: Node<'_>) {
        let mut names = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "export_clause" {
                self.collect_export_clause_names(child, true, &mut names);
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
}
