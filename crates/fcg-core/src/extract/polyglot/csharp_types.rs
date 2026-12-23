//! C# parameter, field and property types, so a call on a bare member name is typed.

use tree_sitter::Node;

use super::super::shared::{record_param_types, AstCtx};
use super::{simple_java_or_go_type, PolyCtx};

/// `Bar?` is still a `Bar`.
fn declared_type(raw: &str) -> String {
    simple_java_or_go_type(raw.trim().trim_end_matches('?'))
}

impl PolyCtx<'_> {
    pub(super) fn record_csharp_param_types(&mut self, method_node: Node<'_>) {
        record_param_types(
            self.src,
            method_node,
            "parameter",
            "name",
            |raw| raw.trim().to_owned(),
            declared_type,
            &mut self.var_types,
        );
    }

    /// Fields, properties and primary-constructor parameters, all readable by their bare name.
    pub(super) fn record_csharp_members(&mut self, class_node: Node<'_>) {
        let mut cursor = class_node.walk();
        for child in class_node.named_children(&mut cursor) {
            if child.kind() != "parameter_list" {
                continue;
            }
            let mut params = child.walk();
            for param in child.named_children(&mut params) {
                self.record_csharp_member(param.child_by_field_name("type"), param);
            }
        }
        let Some(body) = class_node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        for member in body.named_children(&mut cursor) {
            match member.kind() {
                "property_declaration" => {
                    self.record_csharp_member(member.child_by_field_name("type"), member);
                }
                "field_declaration" => {
                    let mut wrappers = member.walk();
                    for declaration in member.named_children(&mut wrappers) {
                        let ty = declaration.child_by_field_name("type");
                        let mut names = declaration.walk();
                        for declarator in declaration.named_children(&mut names) {
                            self.record_csharp_member(ty, declarator);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn record_csharp_member(&mut self, ty: Option<Node<'_>>, named: Node<'_>) {
        let (Some(ty), Some(name)) = (ty, named.child_by_field_name("name")) else {
            return;
        };
        let ty = declared_type(self.text(ty));
        let name = self.text(name).trim().to_owned();
        if !ty.is_empty() && !name.is_empty() {
            self.class_scope.field_types.insert(name, ty);
        }
    }
}
