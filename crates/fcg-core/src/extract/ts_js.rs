use tree_sitter::{Language, Node, Parser};

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawReexport, RawSymbol, RawTypeRef,
    SymbolKind, SYM_FLAG_DEFAULT_EXPORT, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
};

pub fn extract_ts_js(lang: Lang, bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(lang, bytes);
    let ts_lang: Language = match lang {
        Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        _ => tree_sitter_javascript::LANGUAGE.into(),
    };

    let mut parser = Parser::new();
    if parser.set_language(&ts_lang).is_err() {
        return parsed;
    }
    let Some(tree) = parser.parse(bytes, None) else {
        return parsed;
    };

    let mut ctx = ExtractCtx {
        src: bytes,
        parsed: &mut parsed,
    };
    ctx.walk_node(tree.root_node(), None, None, 0);
    parsed
}

struct ExtractCtx<'a> {
    src: &'a [u8],
    parsed: &'a mut ParsedFile,
}

impl<'a> ExtractCtx<'a> {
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

    fn walk_node(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "export_statement" => {
                self.handle_export(node, enclosing_sym, parent_name, inherited_flags);
                return;
            }
            "import_statement" => {
                self.handle_import(node);
                return;
            }
            "function_declaration" | "generator_function_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Function,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.walk_children(node, Some(sym_idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "class_declaration" | "abstract_class_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Class,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.extract_class_heritage(node, sym_idx);
                    self.walk_children(node, Some(sym_idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "method_definition" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::Method,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.walk_children(node, Some(sym_idx), parent_name, inherited_flags);
                    return;
                }
            }
            "interface_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::Interface,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.extract_class_heritage(node, sym_idx);
                    return;
                }
            }
            "type_alias_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sig = compact_signature(self.text(node), 150);
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        sig,
                        inherited_flags,
                    );
                    return;
                }
            }
            "enum_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::Enum,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    return;
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                self.handle_var_decl(node, enclosing_sym, parent_name, inherited_flags);
                return;
            }
            "call_expression" | "new_expression" => {
                self.handle_call(node, enclosing_sym);
                // Detect test runner blocks like describe/it/test and propagate SYM_FLAG_IS_TEST.
                let next_flags = if self.is_test_call(node) {
                    inherited_flags | SYM_FLAG_IS_TEST
                } else {
                    inherited_flags
                };
                self.walk_children(node, enclosing_sym, parent_name, next_flags);
                return;
            }
            _ => {}
        }

        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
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

    fn handle_export(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let raw = self.text(node);
        let is_default = raw.starts_with("export default");
        let export_flags = inherited_flags
            | SYM_FLAG_EXPORTED
            | if is_default {
                SYM_FLAG_DEFAULT_EXPORT
            } else {
                0
            };

        if let Some(source_node) = node.child_by_field_name("source") {
            let spec = unquote(self.text(source_node)).to_owned();
            let mut names = Vec::new();
            let mut is_wildcard = false;
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                match child.kind() {
                    "*" => is_wildcard = true,
                    "export_clause" => {
                        let mut c2 = child.walk();
                        for spec_node in child.children(&mut c2) {
                            if spec_node.kind() == "export_specifier" {
                                let orig = spec_node
                                    .child_by_field_name("name")
                                    .map(|n| self.text(n).to_owned())
                                    .unwrap_or_default();
                                let alias = spec_node
                                    .child_by_field_name("alias")
                                    .map(|n| self.text(n).to_owned())
                                    .unwrap_or_else(|| orig.clone());
                                if !orig.is_empty() {
                                    names.push((alias, orig));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !spec.is_empty() {
                self.parsed.reexports.push(RawReexport {
                    specifier: spec,
                    names,
                    is_wildcard,
                    line: Self::line_start(node),
                });
            }
            return;
        }

        self.walk_children(node, enclosing_sym, parent_name, export_flags);
    }

    fn handle_import(&mut self, node: Node<'_>) {
        let Some(source_node) = node.child_by_field_name("source") else {
            return;
        };
        let specifier = unquote(self.text(source_node)).to_owned();
        if specifier.is_empty() {
            return;
        }
        let raw = self.text(node);
        let is_type_only = raw.starts_with("import type ");
        let mut names = Vec::new();
        let mut namespace = None;

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "import_clause" {
                self.collect_import_clause(child, &mut names, &mut namespace);
            }
        }

        self.parsed.imports.push(RawImport {
            specifier,
            names,
            namespace,
            line: Self::line_start(node),
            is_type_only,
        });
    }

    fn collect_import_clause(
        &self,
        clause: Node<'_>,
        names: &mut Vec<(String, String)>,
        namespace: &mut Option<String>,
    ) {
        let mut cursor = clause.walk();
        for child in clause.children(&mut cursor) {
            match child.kind() {
                "identifier" => {
                    let local = self.text(child).to_owned();
                    names.push((local, "default".to_owned()));
                }
                "namespace_import" => {
                    let mut c2 = child.walk();
                    for sub in child.children(&mut c2) {
                        if sub.kind() == "identifier" {
                            *namespace = Some(self.text(sub).to_owned());
                        }
                    }
                }
                "named_imports" => {
                    let mut c2 = child.walk();
                    for spec in child.children(&mut c2) {
                        if spec.kind() == "import_specifier" {
                            let orig = spec
                                .child_by_field_name("name")
                                .map(|n| self.text(n).to_owned())
                                .unwrap_or_default();
                            let local = spec
                                .child_by_field_name("alias")
                                .map(|n| self.text(n).to_owned())
                                .unwrap_or_else(|| orig.clone());
                            if !orig.is_empty() {
                                names.push((local, orig));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_var_decl(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() != "variable_declarator" {
                continue;
            }
            let Some(name_node) = child.child_by_field_name("name") else {
                continue;
            };
            if name_node.kind() != "identifier" {
                self.walk_children(child, enclosing_sym, parent_name, inherited_flags);
                continue;
            }
            let name = self.text(name_node).to_owned();
            let value = child.child_by_field_name("value");
            let is_fn = value.is_some_and(|v| {
                matches!(
                    v.kind(),
                    "arrow_function" | "function_expression" | "function"
                )
            });
            let should_record =
                is_fn || (enclosing_sym.is_none() && (inherited_flags & SYM_FLAG_EXPORTED) != 0);
            if should_record {
                let kind = if is_fn {
                    SymbolKind::Function
                } else {
                    SymbolKind::Const
                };
                let sig = self.sig_before_body(node);
                let sym_idx = self.push_symbol(
                    name.clone(),
                    parent_name.map(str::to_owned),
                    kind,
                    child,
                    sig,
                    inherited_flags,
                );
                if let Some(v) = value {
                    self.walk_node(v, Some(sym_idx), Some(&name), inherited_flags);
                }
            } else if let Some(v) = value {
                self.walk_node(v, enclosing_sym, parent_name, inherited_flags);
            }
        }
    }

    fn handle_call(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        let func_node = if node.kind() == "new_expression" {
            node.child_by_field_name("constructor")
        } else {
            node.child_by_field_name("function")
        };
        let Some(func) = func_node else {
            return;
        };
        let line = Self::line_start(node);
        match func.kind() {
            "identifier" => {
                let callee = self.text(func).to_owned();
                if callee == "require" {
                    if let Some(spec) = self.first_string_arg(node) {
                        self.parsed.imports.push(RawImport {
                            specifier: spec,
                            names: Vec::new(),
                            namespace: None,
                            line,
                            is_type_only: false,
                        });
                    }
                    return;
                }
                self.parsed.calls.push(RawCall {
                    caller_sym_idx: enclosing_sym,
                    receiver: None,
                    callee,
                    line,
                });
            }
            "member_expression" => {
                let receiver = func.child_by_field_name("object").and_then(|o| {
                    (o.kind() == "identifier" || o.kind() == "this")
                        .then(|| self.text(o).to_owned())
                });
                if let Some(prop) = func.child_by_field_name("property") {
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver,
                        callee: self.text(prop).to_owned(),
                        line,
                    });
                }
            }
            "import" => {
                if let Some(spec) = self.first_string_arg(node) {
                    self.parsed.imports.push(RawImport {
                        specifier: spec,
                        names: Vec::new(),
                        namespace: None,
                        line,
                        is_type_only: false,
                    });
                }
            }
            _ => {}
        }

        // Also record bare identifier callback arguments (e.g. `.map(withToolMeta)`).
        if node.kind() == "call_expression" {
            if let Some(args) = node.child_by_field_name("arguments") {
                let mut cursor = args.walk();
                for arg in args.children(&mut cursor) {
                    if arg.kind() == "identifier" {
                        let name = self.text(arg);
                        if !matches!(
                            name,
                            "undefined" | "null" | "true" | "false" | "this" | "arguments"
                        ) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: name.to_owned(),
                                line: Self::line_start(arg),
                            });
                        }
                    }
                }
            }
        }
    }

    fn first_string_arg(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if child.kind() == "string" {
                let s = unquote(self.text(child));
                if !s.is_empty() {
                    return Some(s.to_owned());
                }
            }
        }
        None
    }

    fn is_test_call(&self, node: Node<'_>) -> bool {
        let Some(func) = node.child_by_field_name("function") else {
            return false;
        };
        matches!(self.text(func), "describe" | "it" | "test" | "suite")
    }

    fn extract_class_heritage(&mut self, node: Node<'_>, sym_idx: u32) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if matches!(child.kind(), "class_heritage" | "extends_type_clause") {
                let mut c2 = child.walk();
                for clause in child.children(&mut c2) {
                    let is_implements = clause.kind() == "implements_clause";
                    let is_extends =
                        matches!(clause.kind(), "extends_clause" | "extends_type_clause");
                    if !is_implements && !is_extends {
                        continue;
                    }
                    let mut c3 = clause.walk();
                    for ident in clause.children(&mut c3) {
                        if matches!(ident.kind(), "identifier" | "type_identifier") {
                            self.parsed.type_refs.push(RawTypeRef {
                                source_sym_idx: Some(sym_idx),
                                target_name: self.text(ident).to_owned(),
                                is_implements,
                                line: Self::line_start(ident),
                            });
                        }
                    }
                }
            }
        }
    }
}

fn unquote(s: &str) -> &str {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
}
