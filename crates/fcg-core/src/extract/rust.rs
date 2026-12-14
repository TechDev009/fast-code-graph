use tree_sitter::{Language, Node, Parser};

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawReexport, RawSymbol, RawTypeRef,
    SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
};

pub fn extract_rust(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::Rust, bytes);
    let rust_lang: Language = tree_sitter_rust::LANGUAGE.into();

    let mut parser = Parser::new();
    if parser.set_language(&rust_lang).is_err() {
        return parsed;
    }
    let Some(tree) = parser.parse(bytes, None) else {
        return parsed;
    };

    let mut ctx = RustExtractCtx {
        src: bytes,
        parsed: &mut parsed,
    };
    ctx.walk_node(tree.root_node(), None, None, 0);
    parsed
}

struct RustExtractCtx<'a> {
    src: &'a [u8],
    parsed: &'a mut ParsedFile,
}

impl<'a> RustExtractCtx<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    fn line_start(node: Node<'_>) -> u32 {
        u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX)
    }

    fn line_end(node: Node<'_>) -> u32 {
        u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX)
    }

    fn sig_before_body(&self, node: Node<'_>) -> String {
        let raw = self.text(node);
        let head = raw.split('{').next().unwrap_or(raw);
        compact_signature(head, 150)
    }

    fn has_pub_visibility(&self, node: Node<'_>) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "visibility_modifier" {
                return true;
            }
        }
        false
    }

    fn preceding_is_test_attr(&self, node: Node<'_>) -> bool {
        let mut prev = node.prev_sibling();
        while let Some(sib) = prev {
            if sib.kind() == "attribute_item" {
                let txt = self.text(sib);
                if txt.contains("cfg(test)") || txt.contains("#[test]") || txt.contains("::test]") {
                    return true;
                }
                prev = sib.prev_sibling();
            } else {
                break;
            }
        }
        false
    }

    fn walk_node(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut flags = inherited_flags;
        if self.preceding_is_test_attr(node) {
            flags |= SYM_FLAG_IS_TEST;
        }
        if self.has_pub_visibility(node) {
            flags |= SYM_FLAG_EXPORTED;
        }

        match node.kind() {
            "function_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let kind = if parent_name.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        self.sig_before_body(node),
                        flags,
                    );
                    self.walk_children(node, Some(sym_idx), parent_name, flags);
                    return;
                }
            }
            "struct_item" | "enum_item" | "trait_item" | "type_item" | "const_item"
            | "static_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let kind = match node.kind() {
                        "struct_item" => SymbolKind::Struct,
                        "enum_item" => SymbolKind::Enum,
                        "trait_item" => SymbolKind::Trait,
                        "type_item" => SymbolKind::TypeAlias,
                        _ => SymbolKind::Const,
                    };
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        self.sig_before_body(node),
                        flags,
                    );
                    return;
                }
            }
            "mod_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Module,
                        node,
                        self.sig_before_body(node),
                        flags,
                    );
                    // External `mod foo;` declaration creates an import edge to `foo.rs` or `foo/mod.rs`.
                    if node.child_by_field_name("body").is_none() {
                        self.parsed.imports.push(RawImport {
                            specifier: format!("mod::{name}"),
                            names: vec![(name.clone(), name)],
                            namespace: None,
                            line: Self::line_start(node),
                            is_type_only: false,
                        });
                    } else {
                        self.walk_children(node, Some(sym_idx), Some(&name), flags);
                    }
                    return;
                }
            }
            "impl_item" => {
                let type_name = node
                    .child_by_field_name("type")
                    .map(|n| simple_type_name(self.text(n)));
                let trait_name = node
                    .child_by_field_name("trait")
                    .map(|n| simple_type_name(self.text(n)));
                if let (Some(ty), Some(tr)) = (&type_name, &trait_name) {
                    let line = Self::line_start(node);
                    // Emit a synthetic type ref linking the struct/type to the trait.
                    self.parsed.type_refs.push(RawTypeRef {
                        source_sym_idx: enclosing_sym,
                        target_name: format!("{ty}::{tr}"),
                        is_implements: true,
                        line,
                    });
                }
                self.walk_children(node, enclosing_sym, type_name.as_deref(), flags);
                return;
            }
            "use_declaration" => {
                self.handle_use(node, (flags & SYM_FLAG_EXPORTED) != 0);
                return;
            }
            "call_expression" => {
                self.handle_call(node, enclosing_sym);
            }
            _ => {}
        }

        self.walk_children(node, enclosing_sym, parent_name, flags);
    }

    fn walk_children(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.walk_node(child, enclosing_sym, parent_name, inherited_flags);
        }
    }

    fn push_symbol(
        &mut self,
        name: String,
        parent: Option<String>,
        kind: SymbolKind,
        node: Node<'_>,
        signature: String,
        flags: u8,
    ) -> u32 {
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        self.parsed.symbols.push(RawSymbol {
            name,
            parent,
            kind,
            line_start: Self::line_start(node),
            line_end: Self::line_end(node),
            signature,
            flags,
        });
        idx
    }

    fn handle_use(&mut self, node: Node<'_>, is_pub_use: bool) {
        let raw = self.text(node);
        let Some(after_use) = raw.split_once("use ").map(|(_, r)| r) else {
            return;
        };
        let body = after_use.trim().trim_end_matches(';').trim();
        let line = Self::line_start(node);
        let mut paths = Vec::new();
        expand_use_tree("", body, &mut paths);

        for full_path in paths {
            let (orig_path, alias) = match full_path.split_once(" as ") {
                Some((p, a)) => (p.trim(), Some(a.trim().to_owned())),
                None => (full_path.as_str(), None),
            };
            let Some((prefix, leaf)) = orig_path.rsplit_once("::") else {
                continue;
            };
            let local = alias.unwrap_or_else(|| leaf.to_owned());
            if is_pub_use {
                self.parsed.reexports.push(RawReexport {
                    specifier: prefix.to_owned(),
                    names: if leaf == "*" {
                        Vec::new()
                    } else {
                        vec![(local.clone(), leaf.to_owned())]
                    },
                    is_wildcard: leaf == "*",
                    line,
                });
            }
            self.parsed.imports.push(RawImport {
                specifier: prefix.to_owned(),
                names: if leaf == "*" {
                    Vec::new()
                } else {
                    vec![(local, leaf.to_owned())]
                },
                namespace: None,
                line,
                is_type_only: false,
            });
        }
    }

    fn handle_call(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        let Some(func) = node.child_by_field_name("function") else {
            return;
        };
        let line = Self::line_start(node);
        match func.kind() {
            "identifier" => {
                self.parsed.calls.push(RawCall {
                    caller_sym_idx: enclosing_sym,
                    receiver: None,
                    callee: self.text(func).to_owned(),
                    line,
                });
            }
            "scoped_identifier" => {
                let txt = self.text(func);
                if let Some((recv, callee)) = txt.rsplit_once("::") {
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: Some(recv.to_owned()),
                        callee: callee.to_owned(),
                        line,
                    });
                }
            }
            "field_expression" => {
                let receiver = func.child_by_field_name("value").and_then(|v| {
                    (v.kind() == "identifier" || v.kind() == "self")
                        .then(|| self.text(v).to_owned())
                });
                if let Some(field) = func.child_by_field_name("field") {
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver,
                        callee: self.text(field).to_owned(),
                        line,
                    });
                }
            }
            _ => {}
        }
    }
}

fn simple_type_name(raw: &str) -> String {
    let base = raw.split('<').next().unwrap_or(raw).trim();
    base.rsplit("::").next().unwrap_or(base).trim().to_owned()
}

fn expand_use_tree(prefix: &str, expr: &str, out: &mut Vec<String>) {
    let expr = expr.trim();
    if let Some(open) = expr.find('{') {
        if let Some(close) = expr.rfind('}') {
            let head = expr[..open].trim().trim_end_matches("::");
            let next_prefix = if prefix.is_empty() {
                head.to_owned()
            } else if head.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix}::{head}")
            };
            let inner = &expr[open + 1..close];
            let mut depth = 0usize;
            let mut start = 0usize;
            for (i, ch) in inner.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        expand_use_tree(&next_prefix, &inner[start..i], out);
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            if start < inner.len() {
                expand_use_tree(&next_prefix, &inner[start..], out);
            }
            return;
        }
    }
    if expr.is_empty() {
        return;
    }
    if expr == "self" {
        if !prefix.is_empty() {
            out.push(prefix.to_owned());
        }
    } else if prefix.is_empty() {
        out.push(expr.to_owned());
    } else {
        out.push(format!("{prefix}::{expr}"));
    }
}
