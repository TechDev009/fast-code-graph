//! Macro bodies are unparsed token trees to the grammar, so code inside them is invisible.

use std::borrow::Cow;

use tree_sitter::{Node, Parser, Tree};

const MAX_NESTING: usize = 6;

/// Parses `bytes`, blanking the wrapper of each `name! { items }` (such as tokio's `cfg_rt!`) so
/// the items read as ordinary code. Byte offsets and line numbers do not move.
pub(super) fn parse_unwrapped<'a>(
    parser: &mut Parser,
    bytes: &'a [u8],
) -> Option<(Cow<'a, [u8]>, Tree)> {
    let mut source = Cow::Borrowed(bytes);
    let mut tree = parser.parse(bytes, None)?;
    for _ in 0..MAX_NESTING {
        let wrappers = item_macros(parser, tree.root_node(), &source);
        if wrappers.is_empty() {
            break;
        }
        let owned = source.to_mut();
        for (start, open, close) in wrappers {
            for byte in &mut owned[start..=open] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
            owned[close] = b' ';
        }
        tree = parser.parse(&source, None)?;
    }
    Some((source, tree))
}

/// `(macro start, `{`, `}`)` of each item-position macro whose body is valid Rust items.
fn item_macros(parser: &mut Parser, root: Node<'_>, src: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "macro_invocation" => found.extend(wrapper_of(parser, child, src)),
                "expression_statement" => {
                    if let Some(inner) = child.named_child(0) {
                        if inner.kind() == "macro_invocation" {
                            found.extend(wrapper_of(parser, inner, src));
                        }
                    }
                }
                "mod_item" | "impl_item" | "trait_item" | "declaration_list" => stack.push(child),
                _ => {}
            }
        }
    }
    found
}

fn wrapper_of(parser: &mut Parser, node: Node<'_>, src: &[u8]) -> Option<(usize, usize, usize)> {
    let mut cursor = node.walk();
    let body = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "token_tree")?;
    let (open, close) = (body.start_byte(), body.end_byte().checked_sub(1)?);
    if src.get(open) != Some(&b'{') || src.get(close) != Some(&b'}') || close <= open + 1 {
        return None;
    }
    let inner = parser.parse(&src[open + 1..close], None)?;
    let root = inner.root_node();
    let mut cursor = root.walk();
    let has_item = root.named_children(&mut cursor).any(|child| {
        child.kind().ends_with("_item")
            || matches!(child.kind(), "use_declaration" | "macro_invocation")
    });
    (!root.has_error() && has_item).then_some((node.start_byte(), open, close))
}

/// A call written in a macro's arguments, as in `assert!(buf.has_remaining())`.
pub(super) struct TokenCall<'tree> {
    /// The name called.
    pub(super) name: Node<'tree>,
    pub(super) receiver: TokenReceiver<'tree>,
}

pub(super) enum TokenReceiver<'tree> {
    Bare,
    /// `x.name()`; `None` when `x` is not a single name.
    Member(Option<Node<'tree>>),
    /// `a::b::name()`: the path's first and last segments.
    Path(Node<'tree>, Node<'tree>),
}

/// Every `name(..)` shape in a macro invocation, nested token trees included.
pub(super) fn token_calls(invocation: Node<'_>) -> Vec<TokenCall<'_>> {
    let mut calls = Vec::new();
    let mut cursor = invocation.walk();
    let mut stack: Vec<Node<'_>> = invocation
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "token_tree")
        .collect();
    while let Some(tree) = stack.pop() {
        let mut cursor = tree.walk();
        let tokens: Vec<Node<'_>> = tree.children(&mut cursor).collect();
        for (i, token) in tokens.iter().enumerate() {
            if matches!(token.kind(), "token_tree" | "token_repetition") {
                stack.push(*token);
                if token.child(0).is_some_and(|open| open.kind() == "(") {
                    calls.extend(call_before(&tokens, i));
                }
            }
        }
    }
    calls
}

/// The call whose arguments are `tokens[args]`, if a name precedes them.
fn call_before<'tree>(tokens: &[Node<'tree>], args: usize) -> Option<TokenCall<'tree>> {
    let mut at = args.checked_sub(1)?;
    // `name::<T>(..)`
    if closes_generics(tokens[at]) {
        at = skip_generics(tokens, at)?.checked_sub(1)?;
        if tokens[at].kind() != "::" {
            return None;
        }
        at = at.checked_sub(1)?;
    }
    let name = tokens[at];
    if name.kind() != "identifier" {
        return None;
    }
    let before = |n: usize| at.checked_sub(n).map(|i| tokens[i]);
    let receiver = match before(1).map(|t| t.kind()) {
        Some("fn") => return None,
        Some(".") => {
            TokenReceiver::Member(before(2).filter(|t| matches!(t.kind(), "identifier" | "self")))
        }
        Some("::") => {
            let mut segment = at.checked_sub(2)?;
            // `Type<T>::name(..)`
            if closes_generics(tokens[segment]) {
                segment = skip_generics(tokens, segment)?.checked_sub(1)?;
                if tokens[segment].kind() == "::" {
                    segment = segment.checked_sub(1)?;
                }
            }
            let mut first = segment;
            while first >= 2 && tokens[first - 1].kind() == "::" && is_segment(tokens[first - 2]) {
                first -= 2;
            }
            TokenReceiver::Path(tokens[first], tokens[segment])
        }
        _ => TokenReceiver::Bare,
    };
    Some(TokenCall { name, receiver })
}

fn is_segment(token: Node<'_>) -> bool {
    matches!(token.kind(), "identifier" | "crate" | "super" | "self")
}

fn closes_generics(token: Node<'_>) -> bool {
    matches!(token.kind(), ">" | ">>")
}

/// Index of the `<` that opens the generic list ending at `tokens[close]`.
fn skip_generics(tokens: &[Node<'_>], close: usize) -> Option<usize> {
    let mut depth = 0i32;
    for i in (0..=close).rev() {
        depth += match tokens[i].kind() {
            ">" => 1,
            ">>" => 2,
            "<" => -1,
            "<<" => -2,
            _ => 0,
        };
        if depth <= 0 {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
#[path = "rust_macros_tests.rs"]
mod tests;
