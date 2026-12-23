//! C/C++ declarations: prototypes, `using namespace`, and the types of variables and fields.

use tree_sitter::Node;

use super::super::shared::AstCtx;
use super::systems::extract_c_declarator_name;
use super::PolyCtx;
use crate::ir::RawReexport;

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

    /// `using namespace ns;`, kept beside the prototypes as the name `*`.
    pub(super) fn record_cpp_using(&mut self, node: Node<'_>) {
        let Some(namespace) = self.text(node).strip_prefix("using namespace ") else {
            return;
        };
        let namespace = namespace.trim_end_matches(';').trim().to_owned();
        self.parsed.reexports.push(RawReexport {
            specifier: String::new(),
            names: vec![("*".to_owned(), namespace)],
            is_wildcard: false,
            line: Self::line_start(node),
        });
    }
}
