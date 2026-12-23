//! A tree-sitter-kotlin misparse: annotations with arguments can turn the declaration after them
//! into an expression (`@OptIn(..) @Dsl open class A protected constructor()`), losing the class.

use std::borrow::Cow;

use tree_sitter::{Node, Parser, Tree};

/// The source parsed again with those annotations blanked, when a declaration was misread.
pub(super) fn without_misread_annotations<'a>(
    bytes: &'a [u8],
    tree: &Tree,
    parser: &mut Parser,
) -> Option<(Tree, Cow<'a, [u8]>)> {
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
