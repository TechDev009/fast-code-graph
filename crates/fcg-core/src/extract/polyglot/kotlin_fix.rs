//! Where tree-sitter-kotlin misreads or predates the source, it is given a same-length copy it
//! can read.

use std::borrow::Cow;

use tree_sitter::{Node, Parser, Tree};

/// `[a, b]` destructuring, newer than the grammar, written as the `(a, b)` it knows. Unread, it
/// loses the declarations that follow.
pub(super) fn round_destructuring(bytes: &[u8]) -> Cow<'_, [u8]> {
    let mut rounded: Option<Vec<u8>> = None;
    for (open, _) in bytes.iter().enumerate().filter(|(_, &b)| b == b'[') {
        let names = bytes[open + 1..].iter().position(|&b| {
            !(b.is_ascii_alphanumeric() || b.is_ascii_whitespace() || b == b'_' || b == b',')
        });
        let Some(close) = names.map(|len| open + 1 + len) else {
            continue;
        };
        if bytes[close] == b']' && destructures(&bytes[..open], &bytes[close + 1..]) {
            let out = rounded.get_or_insert_with(|| bytes.to_vec());
            out[open] = b'(';
            out[close] = b')';
        }
    }
    rounded.map_or(Cow::Borrowed(bytes), Cow::Owned)
}

/// Whether brackets between `before` and `after` bind names rather than index or list values.
fn destructures(before: &[u8], after: &[u8]) -> bool {
    let before = before.trim_ascii_end();
    let after = after.trim_ascii_start();
    let binds = after.starts_with(b"->")
        || (after.starts_with(b"=") && !after.starts_with(b"=="))
        || after.starts_with(b"in ");
    let declared = before.ends_with(b"val") || before.ends_with(b"var");
    match before.last() {
        // The first lambda parameter may be followed by another.
        Some(b'{') => binds || after.starts_with(b","),
        Some(b',' | b'(') => binds,
        _ => declared && binds,
    }
}

/// The source parsed again with those annotations blanked, when a declaration was misread.
pub(super) fn without_misread_annotations(
    bytes: &[u8],
    tree: &Tree,
    parser: &mut Parser,
) -> Option<(Tree, Cow<'static, [u8]>)> {
    let mut ranges = Vec::new();
    let mut pending = vec![tree.root_node()];
    while let Some(node) = pending.pop() {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "annotated_expression" => collect_annotations(child, &mut ranges),
                "class_declaration" | "object_declaration" | "class_body" => pending.push(child),
                _ => {}
            }
        }
    }
    if ranges.is_empty() {
        return None;
    }
    let mut blanked = bytes.to_vec();
    for (start, end) in ranges {
        for byte in &mut blanked[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    let tree = parser.parse(&blanked, None)?;
    Some((tree, Cow::Owned(blanked)))
}

/// Annotations on an expression that swallowed a `class` keyword.
fn collect_annotations(mut node: Node<'_>, ranges: &mut Vec<(usize, usize)>) {
    let mut found = Vec::new();
    while node.kind() == "annotated_expression" {
        let mut cursor = node.walk();
        let mut inner = None;
        for child in node.named_children(&mut cursor) {
            if child.kind() == "annotation" {
                found.push((child.start_byte(), child.end_byte()));
            } else {
                inner = Some(child);
            }
        }
        let Some(inner) = inner else { return };
        node = inner;
    }
    if node.kind() == "infix_expression" {
        ranges.append(&mut found);
    }
}
