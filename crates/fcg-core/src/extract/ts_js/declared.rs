//! The type of a declared variable: annotated, constructed, or returned by a function.

use tree_sitter::Node;

use super::{extract_ts_type_name, ExtractCtx};
use crate::extract::shared::AstCtx;

impl ExtractCtx<'_> {
    pub(super) fn record_declared_type(
        &mut self,
        name: &str,
        declarator: Node<'_>,
        value: Option<Node<'_>>,
    ) {
        let annotated = declarator.child_by_field_name("type");
        let named = annotated.or_else(|| {
            value
                .filter(|v| v.kind() == "new_expression")
                .and_then(|v| v.child_by_field_name("constructor"))
        });
        if let Some(node) = named {
            let ty = extract_ts_type_name(self.text(node));
            if !ty.is_empty() {
                self.var_types.insert(name.to_owned(), ty);
            }
            return;
        }
        let Some(mut value) = value else {
            return;
        };
        if value.kind() == "await_expression" {
            let Some(inner) = value.named_child(0) else {
                return;
            };
            value = inner;
        }
        let callee = (value.kind() == "call_expression")
            .then(|| value.child_by_field_name("function"))
            .flatten();
        if let Some(mark) = callee.and_then(|f| crate::returns::pending(name, self.text(f))) {
            self.var_types.insert(name.to_owned(), mark);
        }
    }
}
