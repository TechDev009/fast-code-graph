//! C# parameter, field and property types, so a call on a bare member name is typed.

use tree_sitter::Node;

use super::super::shared::{record_param_types, AstCtx};
use super::{simple_java_or_go_type, without_type_arguments, PolyCtx};
use crate::ir::{RawCall, CSHARP_GLOBAL_STATIC_USING, CSHARP_NEW, CSHARP_STATIC_USING};

struct Owner {
    class: String,
    type_params: Vec<String>,
}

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
        let Some(class) = class_node.child_by_field_name("name") else {
            return;
        };
        let mut owner = Owner {
            class: self.text(class).to_owned(),
            type_params: Vec::new(),
        };
        let mut cursor = class_node.walk();
        for child in class_node.named_children(&mut cursor) {
            let mut inner = child.walk();
            match child.kind() {
                "type_parameter_list" => {
                    for param in child.named_children(&mut inner) {
                        let name = param.child_by_field_name("name").unwrap_or(param);
                        owner.type_params.push(self.text(name).to_owned());
                    }
                }
                "parameter_list" => {
                    for param in child.named_children(&mut inner) {
                        let ty = param.child_by_field_name("type");
                        self.record_csharp_member(&owner, ty, param);
                    }
                }
                _ => {}
            }
        }
        let Some(body) = class_node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        for member in body.named_children(&mut cursor) {
            match member.kind() {
                "property_declaration" => {
                    let ty = member.child_by_field_name("type");
                    self.record_csharp_member(&owner, ty, member);
                }
                "field_declaration" => {
                    let mut wrappers = member.walk();
                    for declaration in member.named_children(&mut wrappers) {
                        let ty = declaration.child_by_field_name("type");
                        let mut names = declaration.walk();
                        for declarator in declaration.named_children(&mut names) {
                            self.record_csharp_member(&owner, ty, declarator);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// `new T()` is a use of `T`. A qualifier is kept: only `T` nested in that type can be meant.
    pub(super) fn record_csharp_creation(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        let Some(ty) = node.child_by_field_name("type") else {
            return;
        };
        let raw = without_type_arguments(self.text(ty));
        let (receiver, name) = match raw.rsplit_once('.') {
            Some((outer, name)) => {
                let outer = outer.rsplit('.').next().unwrap_or(outer);
                (format!("{CSHARP_NEW}:{}", outer.trim()), name.trim())
            }
            None => (CSHARP_NEW.to_owned(), raw.trim()),
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return;
        }
        self.parsed.calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver: Some(receiver),
            callee: name.to_owned(),
            line: Self::line_start(node),
        });
    }

    /// `using static A.B.T;` puts `T`'s static methods in reach by their bare names.
    pub(super) fn record_csharp_static_using(&mut self, node: Node<'_>) -> bool {
        let text = self.text(node).trim().trim_end_matches(';');
        let (mark, rest) = match text.strip_prefix("global ") {
            Some(rest) => (CSHARP_GLOBAL_STATIC_USING, rest.trim_start()),
            None => (CSHARP_STATIC_USING, text),
        };
        let Some(target) = rest.strip_prefix("using static ") else {
            return false;
        };
        let target = without_type_arguments(target.trim());
        let leaf = target.rsplit('.').next().unwrap_or(&target).to_owned();
        let names = vec![(leaf.clone(), leaf)];
        self.push_import(target, names, Some(mark.to_owned()), node);
        true
    }

    pub(super) fn record_csharp_local_function(&mut self, node: Node<'_>) {
        if let Some(name) = self.field_name_trimmed(node) {
            self.local_functions.insert(name);
        }
    }

    /// A bare call to a local function never leaves its file.
    pub(super) fn drop_csharp_local_calls(&mut self) {
        let local = &self.local_functions;
        self.parsed
            .calls
            .retain(|call| call.receiver.is_some() || !local.contains(&call.callee));
    }

    fn record_csharp_member(&mut self, owner: &Owner, ty: Option<Node<'_>>, named: Node<'_>) {
        let (Some(ty), Some(name)) = (ty, named.child_by_field_name("name")) else {
            return;
        };
        let ty = declared_type(self.text(ty));
        let name = self.text(name).trim().to_owned();
        if name.is_empty() {
            return;
        }
        // A type parameter names no type, but the member is still known to be a value.
        let ty = if owner.type_params.contains(&ty) {
            String::new()
        } else {
            ty
        };
        if !ty.is_empty() {
            self.class_scope
                .field_types
                .insert(name.clone(), ty.clone());
        }
        self.parsed
            .field_types
            .push((owner.class.clone(), name, ty));
    }
}
