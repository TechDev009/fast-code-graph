//! The type of a declared variable: annotated, constructed, or returned by a function.

use tree_sitter::Node;

use super::ExtractCtx;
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
        let mut awaited = false;
        loop {
            match value.kind() {
                "await_expression" => {
                    awaited = true;
                    let Some(inner) = value.named_child(0) else {
                        return;
                    };
                    value = inner;
                }
                "parenthesized_expression" | "satisfies_expression" => {
                    let Some(inner) = value.named_child(0) else {
                        return;
                    };
                    value = inner;
                }
                "as_expression" => {
                    if let Some(ty_node) = value
                        .child_by_field_name("type")
                        .or_else(|| value.named_child(1))
                    {
                        let ty = if awaited {
                            extract_ts_awaited_type_name(self.text(ty_node))
                        } else {
                            extract_ts_type_name(self.text(ty_node))
                        };
                        if !ty.is_empty() {
                            self.var_types.insert(name.to_owned(), ty);
                            return;
                        }
                    }
                    let Some(inner) = value.named_child(0) else {
                        return;
                    };
                    value = inner;
                }
                _ => break,
            }
        }
        if value.kind() == "new_expression" {
            if let Some(ctor) = value.child_by_field_name("constructor") {
                let ty = extract_ts_type_name(self.text(ctor));
                if !ty.is_empty() {
                    self.var_types.insert(name.to_owned(), ty);
                }
            }
            return;
        }
        let callee = (value.kind() == "call_expression")
            .then(|| value.child_by_field_name("function"))
            .flatten();
        if let Some(mark) = callee.and_then(|f| {
            let m = crate::returns::pending(name, self.text(f))?;
            Some(if awaited {
                m.replacen('=', "=await ", 1)
            } else {
                m
            })
        }) {
            self.var_types.insert(name.to_owned(), mark);
        }
    }
}

pub(crate) fn extract_ts_type_name(raw: &str) -> String {
    extract_ts_type_name_inner(raw, false)
}

pub(crate) fn extract_ts_awaited_type_name(raw: &str) -> String {
    extract_ts_type_name_inner(raw, true)
}

fn extract_ts_type_name_inner(raw: &str, unwrap_promise: bool) -> String {
    let s = raw.trim().trim_start_matches(':').trim();
    let s = if let Some((outer, rest)) = s.split_once('<') {
        let outer = outer.trim();
        if outer == "Promise" {
            if !unwrap_promise {
                return "Promise".to_owned();
            }
            rest.trim_end_matches('>').trim()
        } else if matches!(outer, "Readonly" | "Partial" | "Required") {
            rest.trim_end_matches('>').trim()
        } else {
            outer
        }
    } else {
        s
    };
    let first = s.split(['|', '&']).next().unwrap_or(s).trim();
    if first.contains('[') {
        return "Array".to_owned();
    }
    let first = first.rsplit('.').next().unwrap_or(first).trim();
    if first.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && super::is_ident_name(first) {
        first.to_owned()
    } else {
        String::new()
    }
}
