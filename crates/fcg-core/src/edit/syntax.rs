use tree_sitter::{Language, Node, Parser};

type SyntaxRegression = (usize, usize, Option<(u32, u32)>);

use crate::ir::Lang;

pub(crate) fn check_syntax_regression(
    lang: Lang,
    old_bytes: &[u8],
    new_bytes: &[u8],
) -> Option<SyntaxRegression> {
    let ts_lang = ts_language_for_syntax_gate(lang)?;
    let (old_count, _) = count_syntax_errors(&ts_lang, old_bytes)?;
    let (new_count, first_pos) = count_syntax_errors(&ts_lang, new_bytes)?;
    Some((old_count, new_count, first_pos))
}

fn ts_language_for_syntax_gate(lang: Lang) -> Option<Language> {
    match lang {
        Lang::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
        Lang::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        Lang::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        Lang::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
        other => crate::extract::polyglot::ts_language(other),
    }
}

fn count_syntax_errors(ts_lang: &Language, bytes: &[u8]) -> Option<(usize, Option<(u32, u32)>)> {
    let mut parser = Parser::new();
    parser.set_language(ts_lang).ok()?;
    let tree = parser.parse(bytes, None)?;
    let root = tree.root_node();
    if !root.has_error() {
        return Some((0, None));
    }
    let mut count = 0usize;
    let mut first: Option<(u32, u32)> = None;
    let mut stack: Vec<Node<'_>> = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            count += 1;
            if first.is_none() {
                let p = node.start_position();
                first = Some((
                    u32::try_from(p.row + 1).unwrap_or(u32::MAX),
                    u32::try_from(p.column + 1).unwrap_or(u32::MAX),
                ));
            }
            continue;
        }
        if node.has_error() {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.has_error() || child.is_error() || child.is_missing() {
                    stack.push(child);
                }
            }
        }
    }
    Some((count, first))
}
