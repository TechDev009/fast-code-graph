use tree_sitter::Node;

use crate::ir::{compact_signature, RawCall, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::AstCtx;
use super::{extract_ts_type_name, join_route_path, ExtractCtx};

impl<'a> ExtractCtx<'a> {
    pub(super) fn collect_decorators<'n>(
        &self,
        node: Node<'n>,
        check_export_parent: bool,
    ) -> Vec<Node<'n>> {
        let mut out = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "decorator" {
                out.push(child);
            }
        }
        let mut prev = node.prev_named_sibling();
        while let Some(sib) = prev {
            if sib.kind() == "decorator" {
                out.push(sib);
                prev = sib.prev_named_sibling();
            } else {
                break;
            }
        }
        if check_export_parent {
            if let Some(parent) = node.parent() {
                if parent.kind() == "export_statement" {
                    let mut pcur = parent.walk();
                    for child in parent.children(&mut pcur) {
                        if child.kind() == "decorator" {
                            out.push(child);
                        }
                    }
                }
            }
        }
        out
    }

    fn parse_decorator(&self, dec: Node<'_>) -> Option<(String, Option<String>)> {
        let mut cursor = dec.walk();
        for child in dec.children(&mut cursor) {
            match child.kind() {
                "call_expression" => {
                    let func = child.child_by_field_name("function")?;
                    let name = self.text(func).trim().to_owned();
                    let arg = self.first_string_arg(child);
                    return Some((name, arg));
                }
                "identifier" => {
                    return Some((self.text(child).trim().to_owned(), None));
                }
                _ => {}
            }
        }
        None
    }

    pub(super) fn extract_nestjs_controller_prefix(&self, class_node: Node<'_>) -> Option<String> {
        for dec in self.collect_decorators(class_node, true) {
            if let Some((name, arg)) = self.parse_decorator(dec) {
                if name == "Controller" {
                    return Some(arg.unwrap_or_default());
                }
            }
        }
        None
    }

    pub(super) fn maybe_record_nestjs_method_route(
        &mut self,
        method_node: Node<'_>,
        method_name: &str,
    ) {
        let decorators = self.collect_decorators(method_node, false);
        if decorators.is_empty() {
            return;
        }
        let prefix = self.class_scope.route_prefix.clone().unwrap_or_default();
        let line = Self::line_start(method_node);
        for dec in decorators {
            let Some((dec_name, arg)) = self.parse_decorator(dec) else {
                continue;
            };
            if !matches!(
                dec_name.as_str(),
                "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" | "All"
            ) {
                continue;
            }
            let sub = arg.as_deref().unwrap_or("");
            let full_path = join_route_path(&prefix, sub);
            let method_upper = dec_name.to_ascii_uppercase();
            let route_idx = self.push_symbol(
                full_path.clone(),
                None,
                SymbolKind::Route,
                method_node,
                compact_signature(
                    &format!("NEST_{method_upper} {full_path} -> {method_name}"),
                    150,
                ),
                SYM_FLAG_EXPORTED,
            );
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: method_name.to_owned(),
                line,
            });
        }
    }

    // -------------------------------------------------------------------------
    // GraphQL TS/JS Resolvers & tRPC Router Procedures (object literal pairs)
    // -------------------------------------------------------------------------

    pub(super) fn record_class_di_fields(&mut self, class_node: Node<'_>, class_sym_idx: u32) {
        let Some(body) = class_node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        for member in body.children(&mut cursor) {
            match member.kind() {
                "public_field_definition" | "property_definition" => {
                    let Some(name_node) = member.child_by_field_name("name") else {
                        continue;
                    };
                    let field_name = self.text(name_node).trim().to_owned();
                    let ty = member
                        .child_by_field_name("type")
                        .map(|t| extract_ts_type_name(self.text(t)))
                        .unwrap_or_default();
                    if !field_name.is_empty() && !ty.is_empty() {
                        self.class_scope.field_types.insert(field_name, ty.clone());
                        let raw = self.text(member);
                        if raw.contains("@Inject") || raw.contains("readonly ") {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(class_sym_idx),
                                receiver: None,
                                callee: ty,
                                line: Self::line_start(member),
                            });
                        }
                    }
                }
                "method_definition" => {
                    let is_ctor = member
                        .child_by_field_name("name")
                        .is_some_and(|n| self.text(n) == "constructor");
                    if !is_ctor {
                        continue;
                    }
                    let Some(params) = member.child_by_field_name("parameters") else {
                        continue;
                    };
                    let mut pcur = params.walk();
                    for param in params.children(&mut pcur) {
                        if !matches!(param.kind(), "required_parameter" | "optional_parameter") {
                            continue;
                        }
                        let Some(pat) = param.child_by_field_name("pattern") else {
                            continue;
                        };
                        let Some(ty_node) = param.child_by_field_name("type") else {
                            continue;
                        };
                        if pat.kind() != "identifier" {
                            continue;
                        }
                        let field_name = self.text(pat).to_owned();
                        let ty = extract_ts_type_name(self.text(ty_node));
                        if field_name.is_empty() || ty.is_empty() {
                            continue;
                        }
                        let raw_param = self.text(param);
                        let is_di_param = raw_param.contains("private ")
                            || raw_param.contains("protected ")
                            || raw_param.contains("public ")
                            || raw_param.contains("readonly ")
                            || raw_param.contains("@Inject");
                        if is_di_param {
                            self.class_scope.field_types.insert(field_name, ty.clone());
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(class_sym_idx),
                                receiver: None,
                                callee: ty,
                                line: Self::line_start(param),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
