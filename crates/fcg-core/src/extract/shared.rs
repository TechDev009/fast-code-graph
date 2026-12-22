use std::collections::HashMap;

use tree_sitter::Node;

use crate::ir::{compact_signature, ParsedFile, RawCall, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED};

/// Shared AST context trait implemented by language extractors (`RustExtractCtx`, `PolyCtx`,
/// `ExtractCtx`) so common node-inspection and symbol-push helpers live in one place.
pub(crate) trait AstCtx<'a> {
    fn src(&self) -> &'a [u8];
    fn parsed_mut(&mut self) -> &mut ParsedFile;

    fn text(&self, node: Node<'_>) -> &'a str {
        super::node_text(self.src(), node)
    }

    fn line_start(node: Node<'_>) -> u32 {
        super::node_line_start(node)
    }

    fn line_end(node: Node<'_>) -> u32 {
        super::node_line_end(node)
    }

    fn sig_before_body(&self, node: Node<'_>) -> String {
        super::sig_before_brace(self.src(), node)
    }

    fn push_symbol_with_sig(
        &mut self,
        name: String,
        parent: Option<String>,
        kind: SymbolKind,
        node: Node<'_>,
        signature: String,
        flags: u8,
    ) -> u32 {
        super::push_raw_symbol(
            self.parsed_mut(),
            name,
            parent,
            kind,
            node,
            signature,
            flags,
        )
    }

    fn walk_node(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    );

    fn walk_children(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        for_each_child(node, |child| {
            self.walk_node(child, enclosing_sym, parent_name, inherited_flags);
        });
    }
}

macro_rules! impl_ast_ctx {
    ($ty:ident, $walk_method:ident) => {
        impl<'a> $crate::extract::shared::AstCtx<'a> for $ty<'a> {
            fn src(&self) -> &'a [u8] {
                self.src
            }

            fn parsed_mut(&mut self) -> &mut $crate::ir::ParsedFile {
                self.parsed
            }

            fn walk_node(
                &mut self,
                node: ::tree_sitter::Node<'_>,
                enclosing_sym: Option<u32>,
                parent_name: Option<&str>,
                inherited_flags: u8,
            ) {
                self.$walk_method(node, enclosing_sym, parent_name, inherited_flags);
            }
        }
    };
}
pub(crate) use impl_ast_ctx;

/// Shared per-class state (controller route prefix + DI field types) used by class-based
/// extractors (TypeScript/NestJS and Java/Spring).
#[derive(Default)]
pub(crate) struct ClassScope {
    pub(crate) route_prefix: Option<String>,
    pub(crate) field_types: HashMap<String, String>,
}

/// Iterate over direct children of `node` without repeating cursor boilerplate.
pub(crate) fn for_each_child(node: Node<'_>, mut f: impl FnMut(Node<'_>)) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        f(child);
    }
}

/// Extract typed parameter bindings (`name -> type`) from a function node's `parameters` list.
pub(crate) fn record_param_types(
    src: &[u8],
    fn_node: Node<'_>,
    param_kind: &str,
    name_field: &str,
    normalize_var: impl Fn(&str) -> String,
    normalize_type: impl Fn(&str) -> String,
    var_types: &mut HashMap<String, String>,
) {
    let Some(params) = fn_node.child_by_field_name("parameters") else {
        return;
    };
    for_each_child(params, |child| {
        if child.kind() != param_kind {
            return;
        }
        let (Some(name_node), Some(ty_node)) = (
            child.child_by_field_name(name_field),
            child.child_by_field_name("type"),
        ) else {
            return;
        };
        let var = normalize_var(super::node_text(src, name_node));
        let ty = normalize_type(super::node_text(src, ty_node));
        if !var.is_empty() && !ty.is_empty() {
            var_types.insert(var, ty);
        }
    });
}

/// Strip surrounding single, double, or backtick quotes from a string literal.
pub(crate) fn unquote(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 {
        let bytes = t.as_bytes();
        let (first, last) = (bytes[0], bytes[t.len() - 1]);
        if (first == b'"' && last == b'"')
            || (first == b'\'' && last == b'\'')
            || (first == b'`' && last == b'`')
        {
            return &t[1..t.len() - 1];
        }
    }
    t
}

/// Push an exported `SymbolKind::Route` symbol with a compacted signature and return its index.
pub(crate) fn push_route_symbol(
    parsed: &mut ParsedFile,
    route_path: String,
    raw_signature: &str,
    line_start: u32,
    line_end: u32,
) -> u32 {
    let idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
    let signature = compact_signature(raw_signature, 150);
    parsed.symbols.push(RawSymbol {
        name: route_path,
        parent: None,
        kind: SymbolKind::Route,
        line_start,
        line_end,
        signature,
        flags: SYM_FLAG_EXPORTED,
    });
    idx
}

/// Push an exported `SymbolKind::Route` symbol and wire a single handler call from it.
pub(crate) fn push_route_handler(
    parsed: &mut ParsedFile,
    route_path: String,
    raw_signature: &str,
    line_start: u32,
    line_end: u32,
    receiver: Option<String>,
    callee: String,
) {
    let idx = push_route_symbol(parsed, route_path, raw_signature, line_start, line_end);
    parsed.calls.push(RawCall {
        caller_sym_idx: Some(idx),
        receiver,
        callee,
        line: line_start,
    });
}

/// `a.b.put()` is still a member call: with no receiver it would resolve like a bare `put()`.
/// Without a known type the last property names the object, else `<expr>`.
pub(crate) fn member_receiver(known: Option<String>, func: Node<'_>, src: &[u8]) -> Option<String> {
    known.or_else(|| {
        let name = func
            .child_by_field_name("object")
            .and_then(|object| object.child_by_field_name("property"))
            .map_or("<expr>", |property| super::node_text(src, property));
        Some(name.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Lang;

    #[test]
    fn unquote_strips_matching_quotes_only() {
        assert_eq!(unquote("\"hello\""), "hello");
        assert_eq!(unquote("'world'"), "world");
        assert_eq!(unquote("`/api/v1`"), "/api/v1");
        assert_eq!(unquote("  'spaced'  "), "spaced");
        assert_eq!(unquote("\"mismatched'"), "\"mismatched'");
        assert_eq!(unquote("plain"), "plain");
    }

    #[test]
    fn push_route_handler_records_route_symbol_and_call() {
        let mut parsed = ParsedFile::empty(Lang::Python, b"");
        push_route_handler(
            &mut parsed,
            "/users".to_string(),
            "GET /users -> list_users",
            10,
            15,
            Some("UserController".to_string()),
            "list_users".to_string(),
        );
        assert_eq!(parsed.symbols.len(), 1);
        assert_eq!(parsed.symbols[0].kind, SymbolKind::Route);
        assert_eq!(parsed.symbols[0].name, "/users");
        assert_eq!(parsed.calls.len(), 1);
        assert_eq!(parsed.calls[0].caller_sym_idx, Some(0));
        assert_eq!(parsed.calls[0].callee, "list_users");
    }
}
