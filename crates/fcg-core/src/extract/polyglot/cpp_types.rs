//! C/C++ declarations: prototypes, `using namespace`, and the types of variables and fields.

use std::borrow::Cow;

use tree_sitter::{Node, Parser, Tree};

use super::super::shared::AstCtx;
use super::systems::extract_c_declarator_name;
use super::PolyCtx;
use crate::ir::RawReexport;

/// The C++ reading of a file labelled C, when it is the better one. `.h` is shared by both
/// languages and valid C may name things `class` or `typename`, so a clean C parse always wins.
pub(super) fn reparse_as_cpp<'a>(bytes: &'a [u8], as_c: &Tree) -> Option<(Tree, Cow<'a, [u8]>)> {
    if !as_c.root_node().has_error() {
        return None;
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .ok()?;
    let stripped = strip_cpp_export_macros(bytes);
    let as_cpp = parser.parse(stripped.as_ref(), None)?;
    let better = !as_cpp.root_node().has_error() || looks_like_cpp(bytes);
    better.then_some((as_cpp, stripped))
}

/// Whether the text holds C++-only syntax. Plain C headers, including ones wrapped in
/// `extern "C"`, do not.
fn looks_like_cpp(bytes: &[u8]) -> bool {
    let Ok(src) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut in_block_comment = false;
    for raw_line in src.lines() {
        let line = raw_line.trim();
        if in_block_comment {
            if let Some((_, rest)) = line.split_once("*/") {
                in_block_comment = false;
                if line_has_cpp_token(rest.trim()) {
                    return true;
                }
            }
            continue;
        }
        if line.starts_with("//") || line.starts_with('#') {
            continue;
        }
        let code = if let Some((before, after)) = line.split_once("/*") {
            if !after.contains("*/") {
                in_block_comment = true;
            }
            before.trim()
        } else {
            line.split("//").next().unwrap_or(line).trim()
        };
        if line_has_cpp_token(code) {
            return true;
        }
    }
    false
}

fn line_has_cpp_token(code: &str) -> bool {
    if code.is_empty() {
        return false;
    }
    if code.starts_with("public:")
        || code.starts_with("private:")
        || code.starts_with("protected:")
        || code.starts_with("namespace ")
        || code == "namespace {"
        || code.starts_with("namespace{")
        || code.starts_with("inline namespace ")
        || code.starts_with("using namespace ")
        || code.starts_with("template<")
        || code.starts_with("template <")
        // `class = x;` is C.
        || code.strip_prefix("class ").is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        })
        || code.starts_with("virtual ")
        || code.starts_with("explicit ")
        || code.starts_with("constexpr ")
        || code.starts_with("typename ")
    {
        return true;
    }
    if code
        .split('"')
        .next()
        .is_some_and(|before_str| before_str.contains("::"))
    {
        return true;
    }
    code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|tok| matches!(tok, "nullptr" | "constexpr" | "noexcept"))
}

fn is_export_macro_ident(tok: &str) -> bool {
    tok.len() >= 3
        && tok
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && tok.bytes().any(|b| b.is_ascii_uppercase())
        && (tok.contains("EXPORT")
            || tok.contains("_API")
            || tok.starts_with("API_")
            || tok.contains("DLL"))
}

/// `LIB_NODISCARD`, `LIB_INLINE` and the like: an attribute spelled as a macro.
fn is_attribute_macro_ident(tok: &str) -> bool {
    let shouted = tok
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    shouted
        && tok.contains('_')
        && ["NODISCARD", "INLINE", "NORETURN", "DEPRECATED", "CONSTEXPR"]
            .iter()
            .any(|word| tok.contains(word))
}

/// Replaces visibility/export macros (e.g. `class API_EXPORT Foo`, `API_EXPORT void fn()`) with
/// equal-length ASCII spaces so `tree-sitter-cpp` parses the declaration cleanly while keeping
/// every byte offset and line number identical.
pub(super) fn strip_cpp_export_macros(bytes: &[u8]) -> Cow<'_, [u8]> {
    let Ok(src) = std::str::from_utf8(bytes) else {
        return Cow::Borrowed(bytes);
    };
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut offset = 0usize;
    for raw_line in src.split_inclusive('\n') {
        let trimmed_start = raw_line.len() - raw_line.trim_start().len();
        let trimmed = &raw_line[trimmed_start..];
        if !trimmed.starts_with('#') && !trimmed.starts_with("//") && !trimmed.starts_with('*') {
            // `static API_EXPORT LIB_NODISCARD std::string f()`: each macro ahead of the type goes.
            let mut head = trimmed;
            let mut leading = true;
            while let Some((len, rest)) = leading_ident(head) {
                let tok = &head[..len];
                let after = rest.trim_start();
                if !after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                    break;
                }
                if is_attribute_macro_ident(tok) || leading && is_export_macro_ident(tok) {
                    let start = offset + trimmed_start + trimmed.len() - head.len();
                    ranges.push((start, start + len));
                } else {
                    leading &= matches!(
                        tok,
                        "static" | "virtual" | "inline" | "friend" | "constexpr"
                    );
                }
                head = after;
            }
            for kw in ["class ", "struct "] {
                if let Some(after_kw) = trimmed.strip_prefix(kw) {
                    let ws_after_kw = after_kw.len() - after_kw.trim_start().len();
                    let macro_slice = &after_kw[ws_after_kw..];
                    if let Some((mlen, rest)) = leading_ident(macro_slice) {
                        let mtok = &macro_slice[..mlen];
                        let after_macro = past_attributes(rest);
                        if is_export_macro_ident(mtok)
                            && leading_ident(after_macro).is_some_and(|(_, tail)| {
                                let t = tail.trim_start();
                                t.starts_with('{')
                                    || t.starts_with(':')
                                    || t.starts_with(';')
                                    || t.starts_with("final")
                            })
                        {
                            let start = offset + trimmed_start + kw.len() + ws_after_kw;
                            ranges.push((start, start + mlen));
                        }
                    }
                }
            }
        }
        offset += raw_line.len();
    }
    let namespaces = namespace_macros(src);
    if ranges.is_empty() && namespaces.is_empty() {
        return Cow::Borrowed(bytes);
    }
    let mut out = bytes.to_vec();
    for (start, end) in ranges {
        out[start..end].fill(b' ');
    }
    for (start, end, written) in namespaces {
        out[start..end].fill(b' ');
        out[start..start + written.len()].copy_from_slice(written.as_bytes());
    }
    Cow::Owned(out)
}

/// `LIB_NAMESPACE_BEGIN` .. `LIB_NAMESPACE_END` on lines of their own, rewritten in place as
/// `namespace lib{` .. `}`: the prefix is by convention the namespace the macro opens.
fn namespace_macros(src: &str) -> Vec<(usize, usize, String)> {
    let (mut opened, mut closed) = (Vec::new(), Vec::new());
    let mut offset = 0usize;
    for line in src.split_inclusive('\n') {
        let token = line.trim();
        let start = offset + line.len() - line.trim_start().len();
        offset += line.len();
        let shouted = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        if !token.bytes().all(shouted) {
            continue;
        }
        let span = (start, start + token.len());
        for (open, close) in [
            ("_NAMESPACE_BEGIN", "_NAMESPACE_END"),
            ("_BEGIN_NAMESPACE", "_END_NAMESPACE"),
        ] {
            if let Some(prefix) = token.strip_suffix(open).filter(|p| !p.is_empty()) {
                opened.push((prefix, span));
            } else if let Some(prefix) = token.strip_suffix(close).filter(|p| !p.is_empty()) {
                closed.push((prefix, span));
            }
        }
    }
    // Only a matched pair keeps the braces balanced.
    let paired = |of: &str| {
        let count = |side: &[(&str, (usize, usize))]| side.iter().filter(|m| m.0 == of).count();
        count(&opened) == count(&closed)
    };
    let opening = opened.iter().filter(|(prefix, _)| paired(prefix));
    let closing = closed.iter().filter(|(prefix, _)| paired(prefix));
    opening
        .map(|&(prefix, (s, e))| (s, e, format!("namespace {}{{", prefix.to_ascii_lowercase())))
        .chain(closing.map(|&(_, (s, e))| (s, e, "}".to_owned())))
        .collect()
}

/// `text` past any `[[..]]` attributes, as in `class API_EXPORT [[nodiscard]] Foo`.
fn past_attributes(text: &str) -> &str {
    let mut rest = text.trim_start();
    while let Some((_, after)) = rest.strip_prefix("[[").and_then(|a| a.split_once("]]")) {
        rest = after.trim_start();
    }
    rest
}

fn leading_ident(s: &str) -> Option<(usize, &str)> {
    let bytes = s.as_bytes();
    if bytes
        .first()
        .is_none_or(|b| !b.is_ascii_alphabetic() && *b != b'_')
    {
        return None;
    }
    let len = bytes
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
        .count();
    Some((len, &s[len..]))
}

pub(super) fn find_function_declarator(mut node: Node<'_>) -> Option<Node<'_>> {
    loop {
        match node.kind() {
            "function_declarator" => return Some(node),
            "pointer_declarator"
            | "reference_declarator"
            | "parenthesized_declarator"
            | "init_declarator" => {
                node = node
                    .child_by_field_name("declarator")
                    .or_else(|| node.named_child(0))?;
            }
            _ => return None,
        }
    }
}

pub(super) fn unwrap_cpp_type_name(mut raw: &str) -> &str {
    loop {
        let trimmed = raw.trim().trim_end_matches(['*', '&']).trim();
        let Some((head, rest)) = trimmed.split_once('<') else {
            return trimmed;
        };
        let outer = head.rsplit("::").next().unwrap_or(head).trim();
        if matches!(
            outer,
            "unique_ptr" | "shared_ptr" | "weak_ptr" | "optional" | "reference_wrapper"
        ) {
            let inner = rest.strip_suffix('>').unwrap_or(rest);
            let first_arg = inner.split(',').next().unwrap_or(inner).trim();
            raw = first_arg;
        } else {
            return outer;
        }
    }
}

fn is_cpp_builtin_type(name: &str) -> bool {
    matches!(
        name,
        "auto"
            | "bool"
            | "char"
            | "char8_t"
            | "char16_t"
            | "char32_t"
            | "wchar_t"
            | "short"
            | "int"
            | "long"
            | "signed"
            | "unsigned"
            | "float"
            | "double"
            | "void"
            | "size_t"
            | "ssize_t"
            | "ptrdiff_t"
            | "intptr_t"
            | "uintptr_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "time_t"
            | "off_t"
            | "pid_t"
            | "uid_t"
            | "gid_t"
            | "nullptr_t"
            | "string"
            | "string_view"
            | "wstring"
            | "vector"
            | "map"
            | "unordered_map"
            | "set"
            | "unordered_set"
            | "list"
            | "deque"
            | "array"
            | "tuple"
            | "pair"
            | "span"
            | "function"
            | "thread"
            | "mutex"
            | "atomic"
            | "ostream"
            | "istream"
            | "iostream"
            | "stringstream"
            | "fstream"
            | "file"
            | "FILE"
            | "unique_ptr"
            | "shared_ptr"
            | "weak_ptr"
    )
}

pub(super) fn extract_cpp_ident_and_type(var: &str, raw_ty: &str) -> Option<(String, String)> {
    let var = var.trim();
    if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let unwrapped = unwrap_cpp_type_name(raw_ty);
    let cleaned = unwrapped
        .split_whitespace()
        .rfind(|tok| {
            !matches!(
                *tok,
                "const" | "volatile" | "struct" | "class" | "enum" | "typename"
            )
        })?
        .trim_end_matches(['*', '&']);
    let leaf = cleaned.rsplit("::").next().unwrap_or(cleaned).trim();
    (!leaf.is_empty()
        && !is_cpp_builtin_type(leaf)
        && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !leaf.as_bytes()[0].is_ascii_digit())
    .then(|| (var.to_owned(), leaf.to_owned()))
}

impl PolyCtx<'_> {
    /// Records a C/C++ free or namespace-level function prototype declaration so callers that
    /// `#include` the header link to the matching `.cpp` definition without polluting outlines.
    pub(super) fn record_cpp_fn_decl(&mut self, node: Node<'_>, parent_name: Option<&str>) -> bool {
        let Some(decl) = node.child_by_field_name("declarator") else {
            return false;
        };
        if find_function_declarator(decl).is_none() {
            return false;
        }
        let Some((owner, name)) = extract_c_declarator_name(decl, self.src) else {
            return false;
        };
        let owner_name = owner
            .or_else(|| parent_name.map(str::to_owned))
            .unwrap_or_default();
        self.parsed.reexports.push(RawReexport {
            specifier: String::new(),
            names: vec![(name, owner_name)],
            is_wildcard: false,
            line: Self::line_start(node),
        });
        true
    }

    /// `Svc h;`, `svc_t h(1);`, `std::unique_ptr<Svc> p;`, and `Svc* h = ..` name the type.
    pub(super) fn record_cpp_declared_type(&mut self, node: Node<'_>, field_of: Option<&str>) {
        let (Some(ty), Some(mut decl)) = (
            node.child_by_field_name("type"),
            node.child_by_field_name("declarator"),
        ) else {
            return;
        };
        while matches!(
            decl.kind(),
            "init_declarator"
                | "pointer_declarator"
                | "reference_declarator"
                | "array_declarator"
                | "parenthesized_declarator"
        ) {
            let Some(inner) = decl
                .child_by_field_name("declarator")
                .or_else(|| decl.named_child(0))
            else {
                return;
            };
            decl = inner;
        }
        if matches!(decl.kind(), "identifier" | "field_identifier") {
            if let Some((var, ty_name)) = extract_cpp_ident_and_type(self.text(decl), self.text(ty))
            {
                if let Some(class) = field_of {
                    self.class_scope
                        .field_types
                        .insert(var.clone(), ty_name.clone());
                    self.parsed
                        .field_types
                        .push((class.to_owned(), var, ty_name));
                } else {
                    self.var_types.insert(var, ty_name);
                }
            }
        }
    }

    /// `using namespace ns;`, kept beside the prototypes as the name `*`, and `using ns::f;` as
    /// `::f`.
    pub(super) fn record_cpp_using(&mut self, node: Node<'_>) {
        let text = self.text(node).trim_end_matches(';').trim();
        let Some(rest) = text.strip_prefix("using ") else {
            return;
        };
        let (name, namespace) = match rest.strip_prefix("namespace ") {
            Some(namespace) => ("*".to_owned(), namespace),
            None => match rest.rsplit_once("::") {
                Some((namespace, name)) if !rest.contains('=') => (format!("::{name}"), namespace),
                _ => return,
            },
        };
        let namespace = namespace.trim().to_owned();
        self.parsed.reexports.push(RawReexport {
            specifier: String::new(),
            names: vec![(name, namespace)],
            is_wildcard: false,
            line: Self::line_start(node),
        });
    }
}
