//! Which lambdas surround a bare Kotlin call, and what receiver each function's last lambda declares.

use tree_sitter::Node;

use super::super::shared::AstCtx;
use super::PolyCtx;

const MAX_LAMBDAS: usize = 8;

impl PolyCtx<'_> {
    /// Records the functions taking the lambdas around a bare call, innermost first.
    pub(super) fn record_kotlin_lambda_call(&mut self, call: Node<'_>) {
        let Some(callee) = call.named_child(0).filter(|n| n.kind() == "identifier") else {
            return;
        };
        let mut lambdas = Vec::new();
        let mut node = call;
        while let Some(parent) = node.parent() {
            if matches!(parent.kind(), "function_declaration" | "class_declaration") {
                break;
            }
            if parent.kind() == "lambda_literal" && lambdas.len() < MAX_LAMBDAS {
                lambdas.push(self.lambda_taker(parent).unwrap_or_default());
            }
            node = parent;
        }
        if !lambdas.is_empty() {
            let callee = self.text(callee).to_owned();
            self.parsed
                .kotlin
                .lambda_calls
                .push((Self::line_start(call), callee, lambdas));
        }
    }

    /// The bare function a trailing lambda is passed to; `None` when that is not certain.
    fn lambda_taker(&self, lambda: Node<'_>) -> Option<String> {
        let parent = lambda.parent()?;
        let name = match parent.kind() {
            "annotated_lambda" => {
                let call = parent.parent()?.named_child(0)?;
                // `f(x) { }` is a call of the call `f(x)`.
                if call.kind() == "call_expression" {
                    call.named_child(0)?
                } else {
                    call
                }
            }
            // The grammar reads `f<T> { }` as the comparison `f < T > { }`.
            "binary_expression" => {
                let left = parent.child_by_field_name("left")?;
                let compared = left.child_by_field_name("left")?;
                let between = |a: Node<'_>, b: Option<Node<'_>>| {
                    let end = b.map_or(a.end_byte(), |b| b.start_byte());
                    std::str::from_utf8(&self.src[a.end_byte()..end]).map(str::trim)
                };
                let opens = between(compared, left.child_by_field_name("right"));
                let closes = between(left, Some(lambda));
                if opens != Ok("<") || closes != Ok(">") {
                    return None;
                }
                compared
            }
            _ => return None,
        };
        (name.kind() == "identifier").then(|| self.text(name).to_owned())
    }

    /// The last parameter of a function: a spelled function type keeps its receiver (empty when it
    /// has none), and a named type is kept in case it is an alias of one.
    pub(super) fn record_kotlin_last_param(&mut self, function: Node<'_>, symbol: usize) {
        let mut cursor = function.walk();
        let parameters = function
            .named_children(&mut cursor)
            .find(|n| n.kind() == "function_value_parameters");
        let Some(parameters) = parameters else {
            return;
        };
        let mut cursor = parameters.walk();
        let last = parameters
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "parameter")
            .last();
        let Some(ty) = last.and_then(|p| p.named_child(1)) else {
            return;
        };
        let Ok(symbol) = u32::try_from(symbol) else {
            return;
        };
        if let Some((name, spelled)) = self.lambda_type(ty) {
            self.parsed.kotlin.last_params.push((symbol, name, spelled));
        }
    }

    pub(super) fn record_kotlin_alias(&mut self, alias: Node<'_>) {
        let Some(name) = alias.child_by_field_name("type") else {
            return;
        };
        let mut cursor = alias.walk();
        let aliased = alias
            .named_children(&mut cursor)
            .find(|n| n.id() != name.id() && n.kind() != "type_parameters");
        if let Some((receiver, true)) = aliased.and_then(|ty| self.lambda_type(ty)) {
            let name = self.text(name).to_owned();
            self.parsed.kotlin.aliases.push((name, receiver));
        }
    }

    /// `(receiver or empty, true)` for a function type, `(name, false)` for any other named type.
    fn lambda_type(&self, mut ty: Node<'_>) -> Option<(String, bool)> {
        while matches!(ty.kind(), "nullable_type" | "parenthesized_type") {
            ty = ty.named_child(0)?;
        }
        match ty.kind() {
            "function_type" => {
                let receiver = ty
                    .named_child(0)
                    .filter(|n| n.kind() != "function_type_parameters")
                    .and_then(|n| self.type_name(n));
                Some((receiver.unwrap_or_default(), true))
            }
            "user_type" => Some((self.type_name(ty)?, false)),
            _ => None,
        }
    }

    /// `a.b.App<T>?` is `App`.
    fn type_name(&self, mut ty: Node<'_>) -> Option<String> {
        while matches!(ty.kind(), "nullable_type" | "parenthesized_type") {
            ty = ty.named_child(0)?;
        }
        let mut cursor = ty.walk();
        let name = ty
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "identifier")
            .last()?;
        Some(self.text(name).to_owned())
    }
}
