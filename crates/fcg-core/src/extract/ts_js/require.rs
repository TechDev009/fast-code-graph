//! What a CommonJS `require(..)` binds, recorded like the matching `import`.

use tree_sitter::Node;

use super::ExtractCtx;
use crate::extract::shared::AstCtx;
use crate::ir::RawImport;

type Bindings = (Vec<(String, String)>, Option<String>);

impl ExtractCtx<'_> {
    pub(super) fn record_require(&mut self, call: Node<'_>, line: u32) {
        let Some(specifier) = self.first_string_arg(call) else {
            return;
        };
        let (names, namespace) = self.require_bindings(call).unwrap_or_default();
        self.parsed.imports.push(RawImport {
            specifier,
            names,
            namespace,
            line,
            is_type_only: false,
        });
    }

    /// `x = require(..)` is a namespace; `{ a, b: c } = require(..)` and `a = require(..).a` are names.
    fn require_bindings(&self, call: Node<'_>) -> Option<Bindings> {
        // `require(..).f()`: the call's text is the receiver, bound like a namespace.
        if self.is_called_on(call) {
            return Some((Vec::new(), Some(self.text(call).to_owned())));
        }
        let mut value = call;
        let mut member = None;
        if let Some(parent) = call.parent().filter(|p| p.kind() == "member_expression") {
            member = parent
                .child_by_field_name("property")
                .map(|property| self.text(property).to_owned());
            value = parent;
        }
        let declarator = value
            .parent()
            .filter(|p| p.kind() == "variable_declarator")?;
        let binding = declarator.child_by_field_name("name")?;
        match (binding.kind(), member) {
            ("identifier", None) => Some((Vec::new(), Some(self.text(binding).to_owned()))),
            ("identifier", Some(member)) => {
                Some((vec![(self.text(binding).to_owned(), member)], None))
            }
            ("object_pattern", None) => Some((self.destructured_names(binding), None)),
            _ => None,
        }
    }

    pub(super) fn is_require(&self, node: Node<'_>) -> bool {
        node.kind() == "call_expression"
            && node
                .child_by_field_name("function")
                .is_some_and(|f| self.text(f) == "require")
    }

    fn is_called_on(&self, call: Node<'_>) -> bool {
        call.parent()
            .filter(|p| p.kind() == "member_expression")
            .is_some_and(|member| {
                member
                    .parent()
                    .is_some_and(|outer| outer.child_by_field_name("function") == Some(member))
            })
    }

    fn destructured_names(&self, pattern: Node<'_>) -> Vec<(String, String)> {
        let mut names = Vec::new();
        let mut cursor = pattern.walk();
        for entry in pattern.named_children(&mut cursor) {
            let (local, imported) = match entry.kind() {
                "shorthand_property_identifier_pattern" => (Some(entry), Some(entry)),
                "pair_pattern" => (
                    entry.child_by_field_name("value"),
                    entry.child_by_field_name("key"),
                ),
                // `{ a = fallback }`
                "object_assignment_pattern" => {
                    let left = entry.child_by_field_name("left");
                    (left, left)
                }
                _ => continue,
            };
            if let (Some(local), Some(imported)) = (local, imported) {
                if local.kind() != "object_pattern" {
                    names.push((self.text(local).to_owned(), self.text(imported).to_owned()));
                }
            }
        }
        names
    }
}
