use std::collections::HashSet;

use tree_sitter::Node;

use crate::ir::{ParsedFile, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_ON_OBJECT};

use super::super::shared::AstCtx;
use super::{is_ident_name, ExtractCtx};

impl ExtractCtx<'_> {
    /// `kit.run = function () {}` and `Box.prototype.open = () => {}` declare functions too.
    pub(super) fn handle_property_function(
        &mut self,
        node: Node<'_>,
        parent_name: Option<&str>,
        flags: u8,
    ) -> bool {
        let (Some(left), Some(value)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return false;
        };
        if left.kind() != "member_expression"
            || !matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "function"
            )
        {
            return false;
        }
        let (Some(object), Some(property)) = (
            left.child_by_field_name("object"),
            left.child_by_field_name("property"),
        ) else {
            return false;
        };
        let written = self.text(object);
        let written = written.strip_prefix("module.").unwrap_or(written);
        let owner = written.strip_suffix(".prototype").unwrap_or(written);
        let name = self.text(property).to_owned();
        // `this.x =` is a field of one instance, and `module.exports =` names no function.
        if !is_ident_name(owner) || owner == "this" || (owner == "module" && name == "exports") {
            return false;
        }
        let owner = (!matches!(owner, "exports" | "module")).then(|| owner.to_owned());
        let kind = if owner.is_some() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let owner_name = owner.clone();
        let sig = self.sig_before_body(value);
        let sym = self.push_symbol(name, owner, kind, node, sig, flags | SYM_FLAG_EXPORTED);
        let saved = std::mem::take(&mut self.current_fn_params);
        self.record_ts_param_types(value);
        self.walk_node(
            value,
            Some(sym),
            owner_name.as_deref().or(parent_name),
            flags,
        );
        self.current_fn_params = saved;
        true
    }
}

/// `{ listen, printRoutes }` makes these functions methods of that object.
pub(super) fn mark_object_members(root: Node<'_>, src: &[u8], parsed: &mut ParsedFile) {
    let mut listed = HashSet::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if node.kind() == "object" && child.kind() == "shorthand_property_identifier" {
                listed.extend(child.utf8_text(src).ok());
            }
            pending.push(child);
        }
    }
    for symbol in &mut parsed.symbols {
        if symbol.kind == SymbolKind::Function && listed.contains(symbol.name.as_str()) {
            symbol.flags |= SYM_FLAG_ON_OBJECT;
        }
    }
}
