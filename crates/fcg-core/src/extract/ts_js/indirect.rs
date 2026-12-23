//! `f.call(..)`, `f.apply(..)` and `f.bind(..)` use `f`, not a method named `call`.

use std::collections::HashSet;

use tree_sitter::Node;

use super::ExtractCtx;
use crate::extract::shared::AstCtx;
use crate::ir::{RawCall, SymbolKind};

impl ExtractCtx<'_> {
    pub(super) fn record_indirect_call(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
    ) {
        let Some(func) = node.child_by_field_name("function") else {
            return;
        };
        if func.kind() != "member_expression" {
            return;
        }
        let (Some(object), Some(method)) = (
            func.child_by_field_name("object"),
            func.child_by_field_name("property"),
        ) else {
            return;
        };
        if !matches!(self.text(method), "call" | "apply" | "bind") {
            return;
        }
        let (receiver, callee) = match object.kind() {
            "identifier" => {
                let name = self.text(object);
                if self.current_fn_params.iter().any(|param| param == name) {
                    return;
                }
                (None, name.to_owned())
            }
            "member_expression" => {
                let (Some(owner), Some(name)) = (
                    object.child_by_field_name("object"),
                    object.child_by_field_name("property"),
                ) else {
                    return;
                };
                let owner = match owner.kind() {
                    "this" => parent_name.unwrap_or("this"),
                    "identifier" => self.text(owner),
                    _ => return,
                };
                (Some(owner.to_owned()), self.text(name).to_owned())
            }
            _ => return,
        };
        self.indirect_calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver,
            callee,
            line: Self::line_start(node),
        });
    }

    /// Kept only when this file imports the name or declares it as a function: a local holding
    /// some other value must not reach a function of the same name elsewhere.
    pub(super) fn settle_indirect_calls(&mut self) {
        let calls = std::mem::take(&mut self.indirect_calls);
        let imported: HashSet<&str> = self
            .parsed
            .imports
            .iter()
            .flat_map(|import| {
                import
                    .names
                    .iter()
                    .map(|(local, _)| local.as_str())
                    .chain(import.namespace.as_deref())
            })
            .collect();
        let symbols = &self.parsed.symbols;
        let kept: Vec<RawCall> = calls
            .into_iter()
            .filter(|call| {
                let head = call.receiver.as_deref().unwrap_or(&call.callee);
                imported.contains(head)
                    || symbols.iter().any(|symbol| {
                        symbol.name == call.callee
                            && symbol.parent.as_deref() == call.receiver.as_deref()
                            && matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
                    })
            })
            .collect();
        self.parsed.calls.extend(kept);
    }
}
