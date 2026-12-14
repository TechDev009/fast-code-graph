use tree_sitter::{Language, Node, Parser};

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawSymbol, RawTypeRef, SymbolKind,
    SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
};

/// Tree-sitter AST extractor for Python, Go, Java, C, C++, C#, Ruby, PHP, and Bash.
pub fn extract_polyglot(lang: Lang, bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(lang, bytes);
    let Some(ts_lang) = ts_language(lang) else {
        return parsed;
    };

    let mut parser = Parser::new();
    if parser.set_language(&ts_lang).is_err() {
        let mut fallback = crate::extract::generic::extract_generic_code(bytes);
        fallback.lang = lang;
        return fallback;
    }
    let Some(tree) = parser.parse(bytes, None) else {
        return parsed;
    };

    let mut ctx = PolyCtx {
        lang,
        src: bytes,
        parsed: &mut parsed,
        class_route_prefix: None,
    };
    ctx.walk(tree.root_node(), None, None, 0);
    parsed
}

fn ts_language(lang: Lang) -> Option<Language> {
    Some(match lang {
        Lang::Python => tree_sitter_python::LANGUAGE.into(),
        Lang::Go => tree_sitter_go::LANGUAGE.into(),
        Lang::Java => tree_sitter_java::LANGUAGE.into(),
        Lang::C => tree_sitter_c::LANGUAGE.into(),
        Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
        Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
        Lang::Ruby => tree_sitter_ruby::LANGUAGE.into(),
        Lang::Php => tree_sitter_php::LANGUAGE_PHP.into(),
        Lang::Bash => tree_sitter_bash::LANGUAGE.into(),
        _ => return None,
    })
}

struct PolyCtx<'a> {
    lang: Lang,
    src: &'a [u8],
    parsed: &'a mut ParsedFile,
    class_route_prefix: Option<String>,
}

impl<'a> PolyCtx<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    fn line_start(node: Node<'_>) -> u32 {
        u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX)
    }

    fn line_end(node: Node<'_>) -> u32 {
        u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX)
    }

    fn sig_head(&self, node: Node<'_>) -> String {
        let raw = self.text(node);
        let cut = match self.lang {
            Lang::Python => raw.split(':').next().unwrap_or(raw),
            Lang::Ruby => raw.lines().next().unwrap_or(raw),
            _ => raw.split('{').next().unwrap_or(raw),
        };
        compact_signature(cut, 150)
    }

    fn push_symbol(
        &mut self,
        name: String,
        parent: Option<String>,
        kind: SymbolKind,
        node: Node<'_>,
        flags: u8,
    ) -> u32 {
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        let signature = self.sig_head(node);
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

    fn walk(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match self.lang {
            Lang::Python => self.walk_python(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Go => self.walk_go(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Java | Lang::CSharp => {
                self.walk_java_csharp(node, enclosing_sym, parent_name, inherited_flags);
            }
            Lang::C | Lang::Cpp => {
                self.walk_c_cpp(node, enclosing_sym, parent_name, inherited_flags)
            }
            Lang::Ruby => self.walk_ruby(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Php => self.walk_php(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Bash => self.walk_bash(node, enclosing_sym, parent_name, inherited_flags),
            _ => {}
        }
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
            self.walk(child, enclosing_sym, parent_name, inherited_flags);
        }
    }

    // ------------------------------------------------------------------
    // Python
    // ------------------------------------------------------------------
    fn walk_python(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "decorated_definition" => {
                self.maybe_record_python_routes(node);
            }
            "function_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let is_test = name.starts_with("test_");
                    let flags = inherited_flags
                        | if !name.starts_with('_') {
                            SYM_FLAG_EXPORTED
                        } else {
                            0
                        }
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    let kind = if parent_name.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "class_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let flags = inherited_flags
                        | if !name.starts_with('_') {
                            SYM_FLAG_EXPORTED
                        } else {
                            0
                        }
                        | if name.starts_with("Test") {
                            SYM_FLAG_IS_TEST
                        } else {
                            0
                        };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Class,
                        node,
                        flags,
                    );
                    if let Some(supers) = node.child_by_field_name("superclasses") {
                        let mut c = supers.walk();
                        for sub in supers.children(&mut c) {
                            if sub.kind() == "identifier" {
                                self.parsed.type_refs.push(RawTypeRef {
                                    source_sym_idx: Some(idx),
                                    target_name: self.text(sub).to_owned(),
                                    is_implements: false,
                                    line: Self::line_start(sub),
                                });
                            }
                        }
                    }
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "import_statement" => {
                let raw = self.text(node);
                if let Some(rest) = raw.strip_prefix("import ") {
                    for part in rest.split(',') {
                        let (mod_path, alias) = match part.split_once(" as ") {
                            Some((m, a)) => (m.trim(), a.trim()),
                            None => (part.trim(), part.trim().rsplit('.').next().unwrap_or("")),
                        };
                        if !mod_path.is_empty() {
                            self.parsed.imports.push(RawImport {
                                specifier: mod_path.to_owned(),
                                names: Vec::new(),
                                namespace: (!alias.is_empty()).then(|| alias.to_owned()),
                                line: Self::line_start(node),
                                is_type_only: false,
                            });
                        }
                    }
                }
                return;
            }
            "import_from_statement" => {
                let raw = self.text(node);
                if let Some((from_part, imp_part)) = raw.split_once(" import ") {
                    let mod_path = from_part.trim().trim_start_matches("from ").trim();
                    let cleaned = imp_part.trim().trim_matches(|c| c == '(' || c == ')');
                    let mut names = Vec::new();
                    for part in cleaned.split(',') {
                        let part = part.trim();
                        if part.is_empty() || part == "*" {
                            continue;
                        }
                        let (orig, local) = match part.split_once(" as ") {
                            Some((o, a)) => (o.trim(), a.trim()),
                            None => (part, part),
                        };
                        names.push((local.to_owned(), orig.to_owned()));
                    }
                    if !mod_path.is_empty() {
                        self.parsed.imports.push(RawImport {
                            specifier: mod_path.to_owned(),
                            names,
                            namespace: None,
                            line: Self::line_start(node),
                            is_type_only: false,
                        });
                    }
                }
                return;
            }
            "call" => {
                self.maybe_record_django_route(node);
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // Go
    // ------------------------------------------------------------------
    fn walk_go(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_declaration" | "method_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                    let is_test = name.starts_with("Test") || name.starts_with("Benchmark");
                    let flags = inherited_flags
                        | if exported { SYM_FLAG_EXPORTED } else { 0 }
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    let kind = if node.kind() == "method_declaration" {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "type_spec" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                    let flags = inherited_flags | if exported { SYM_FLAG_EXPORTED } else { 0 };
                    let kind =
                        node.child_by_field_name("type")
                            .map_or(SymbolKind::TypeAlias, |t| match t.kind() {
                                "struct_type" => SymbolKind::Struct,
                                "interface_type" => SymbolKind::Interface,
                                _ => SymbolKind::TypeAlias,
                            });
                    let _ = self.push_symbol(name, None, kind, node, flags);
                    return;
                }
            }
            "import_spec" => {
                if let Some(p) = node.child_by_field_name("path") {
                    let spec = unquote(self.text(p)).to_owned();
                    let alias = node
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_owned())
                        .or_else(|| spec.rsplit('/').next().map(str::to_owned));
                    if !spec.is_empty() {
                        self.parsed.imports.push(RawImport {
                            specifier: spec,
                            names: Vec::new(),
                            namespace: alias,
                            line: Self::line_start(node),
                            is_type_only: false,
                        });
                    }
                }
                return;
            }
            "call_expression" => {
                self.maybe_record_go_route(node);
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // Java & C#
    // ------------------------------------------------------------------
    fn walk_java_csharp(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_declaration"
            | "struct_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {
                if let Some(name) = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_owned())
                    .or_else(|| first_identifier_text(node, self.src))
                {
                    let kind = match node.kind() {
                        "struct_declaration" => SymbolKind::Struct,
                        "interface_declaration" => SymbolKind::Interface,
                        "enum_declaration" => SymbolKind::Enum,
                        _ => SymbolKind::Class,
                    };
                    let flags = inherited_flags | SYM_FLAG_EXPORTED;
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    let prev_prefix = self.class_route_prefix.take();
                    self.class_route_prefix = self.extract_spring_class_prefix(node);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    self.class_route_prefix = prev_prefix;
                    return;
                }
            }
            "method_declaration" | "constructor_declaration" => {
                if let Some(name) = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_owned())
                    .or_else(|| first_identifier_text(node, self.src))
                {
                    let raw = self.text(node);
                    let is_test = raw.contains("@Test")
                        || raw.contains("[Fact]")
                        || raw.contains("[Test]")
                        || name.starts_with("test");
                    let flags = inherited_flags
                        | SYM_FLAG_EXPORTED
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Method,
                        node,
                        flags,
                    );
                    self.maybe_record_spring_routes(node, &name);
                    self.walk_children(node, Some(idx), parent_name, flags);
                    return;
                }
            }
            "import_declaration" | "using_directive" => {
                let raw = self.text(node);
                let cleaned = raw
                    .trim()
                    .trim_start_matches("import ")
                    .trim_start_matches("static ")
                    .trim_start_matches("using ")
                    .trim_end_matches(';')
                    .trim();
                if !cleaned.is_empty() {
                    let leaf = cleaned.rsplit('.').next().unwrap_or(cleaned);
                    let names = if leaf == "*" {
                        Vec::new()
                    } else {
                        vec![(leaf.to_owned(), leaf.to_owned())]
                    };
                    self.parsed.imports.push(RawImport {
                        specifier: cleaned.to_owned(),
                        names,
                        namespace: None,
                        line: Self::line_start(node),
                        is_type_only: false,
                    });
                }
                return;
            }
            "method_invocation" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let recv = node
                        .child_by_field_name("object")
                        .map(|o| self.text(o).to_owned());
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: recv,
                        callee: self.text(n).to_owned(),
                        line: Self::line_start(node),
                    });
                }
            }
            "invocation_expression" => {
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // C & C++
    // ------------------------------------------------------------------
    fn walk_c_cpp(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_definition" => {
                if let Some(decl) = node.child_by_field_name("declarator") {
                    if let Some(name) = extract_c_declarator_name(decl, self.src) {
                        let idx = self.push_symbol(
                            name.clone(),
                            parent_name.map(str::to_owned),
                            if parent_name.is_some() {
                                SymbolKind::Method
                            } else {
                                SymbolKind::Function
                            },
                            node,
                            inherited_flags | SYM_FLAG_EXPORTED,
                        );
                        self.walk_children(node, Some(idx), parent_name, inherited_flags);
                        return;
                    }
                }
            }
            "struct_specifier" | "class_specifier" | "enum_specifier" | "namespace_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = match node.kind() {
                        "class_specifier" => SymbolKind::Class,
                        "enum_specifier" => SymbolKind::Enum,
                        "namespace_definition" => SymbolKind::Module,
                        _ => SymbolKind::Struct,
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "preproc_include" => {
                if let Some(path_node) = node.child_by_field_name("path") {
                    let spec = unquote(self.text(path_node))
                        .trim_matches(|c| c == '<' || c == '>')
                        .to_owned();
                    if !spec.is_empty() {
                        self.parsed.imports.push(RawImport {
                            specifier: spec,
                            names: Vec::new(),
                            namespace: None,
                            line: Self::line_start(node),
                            is_type_only: false,
                        });
                    }
                }
                return;
            }
            "call_expression" => {
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // Ruby
    // ------------------------------------------------------------------
    fn walk_ruby(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "method" | "singleton_method" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = if parent_name.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let idx = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), parent_name, inherited_flags);
                    return;
                }
            }
            "class" | "module" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = if node.kind() == "module" {
                        SymbolKind::Module
                    } else {
                        SymbolKind::Class
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "call" => {
                if let Some(method) = node.child_by_field_name("method") {
                    let mname = self.text(method);
                    if mname == "require" || mname == "require_relative" {
                        if let Some(args) = node.child_by_field_name("arguments") {
                            let spec =
                                unquote(self.text(args).trim_matches(|c| c == '(' || c == ')'))
                                    .to_owned();
                            if !spec.is_empty() {
                                let prefixed =
                                    if mname == "require_relative" && !spec.starts_with('.') {
                                        format!("./{spec}")
                                    } else {
                                        spec
                                    };
                                self.parsed.imports.push(RawImport {
                                    specifier: prefixed,
                                    names: Vec::new(),
                                    namespace: None,
                                    line: Self::line_start(node),
                                    is_type_only: false,
                                });
                            }
                        }
                        return;
                    }
                    self.maybe_record_rails_route(node, mname);
                    let recv = node
                        .child_by_field_name("receiver")
                        .map(|r| self.text(r).to_owned());
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: recv,
                        callee: mname.to_owned(),
                        line: Self::line_start(node),
                    });
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // PHP
    // ------------------------------------------------------------------
    fn walk_php(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_definition" | "method_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = if node.kind() == "method_declaration" {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let idx = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), parent_name, inherited_flags);
                    return;
                }
            }
            "class_declaration" | "interface_declaration" | "trait_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = match node.kind() {
                        "interface_declaration" => SymbolKind::Interface,
                        "trait_declaration" => SymbolKind::Trait,
                        _ => SymbolKind::Class,
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "namespace_use_declaration" => {
                let raw = self.text(node);
                let cleaned = raw
                    .trim()
                    .trim_start_matches("use ")
                    .trim_end_matches(';')
                    .trim();
                if !cleaned.is_empty() {
                    let (orig, local) = match cleaned.split_once(" as ") {
                        Some((o, a)) => (o.trim(), a.trim()),
                        None => (cleaned, cleaned.rsplit('\\').next().unwrap_or(cleaned)),
                    };
                    self.parsed.imports.push(RawImport {
                        specifier: orig.replace('\\', "/"),
                        names: vec![(local.to_owned(), local.to_owned())],
                        namespace: None,
                        line: Self::line_start(node),
                        is_type_only: false,
                    });
                }
                return;
            }
            "function_call_expression" | "member_call_expression" | "scoped_call_expression" => {
                if node.kind() == "scoped_call_expression" {
                    self.maybe_record_laravel_route(node);
                }
                if let Some(n) = node
                    .child_by_field_name("name")
                    .or_else(|| node.child_by_field_name("function"))
                {
                    let callee = self.text(n).trim_start_matches('\\').to_owned();
                    if !callee.is_empty() {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: enclosing_sym,
                            receiver: None,
                            callee,
                            line: Self::line_start(node),
                        });
                    }
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    // ------------------------------------------------------------------
    // Bash
    // ------------------------------------------------------------------
    fn walk_bash(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let idx = self.push_symbol(
                        name,
                        None,
                        SymbolKind::Function,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), None, inherited_flags);
                    return;
                }
            }
            "command" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let cmd = self.text(name_node);
                    if cmd == "source" || cmd == "." {
                        let raw = self.text(node);
                        let mut parts = raw.split_whitespace();
                        let _ = parts.next();
                        if let Some(arg) = parts.next() {
                            let spec = unquote(arg).to_owned();
                            if !spec.is_empty() {
                                self.parsed.imports.push(RawImport {
                                    specifier: spec,
                                    names: Vec::new(),
                                    namespace: None,
                                    line: Self::line_start(node),
                                    is_type_only: false,
                                });
                            }
                        }
                        return;
                    }
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: None,
                        callee: cmd.to_owned(),
                        line: Self::line_start(node),
                    });
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn maybe_record_python_routes(&mut self, decorated_node: Node<'_>) {
        let mut fn_name: Option<String> = None;
        let mut decorators: Vec<(String, String, u32)> = Vec::new();
        let mut cursor = decorated_node.walk();
        for child in decorated_node.children(&mut cursor) {
            match child.kind() {
                "function_definition" => {
                    if let Some(n) = child.child_by_field_name("name") {
                        fn_name = Some(self.text(n).to_owned());
                    }
                }
                "decorator" => {
                    if let Some((method, path)) = parse_python_route_decorator(self.text(child)) {
                        decorators.push((method, path, Self::line_start(child)));
                    }
                }
                _ => {}
            }
        }
        let Some(handler) = fn_name else {
            return;
        };
        for (method, route_path, line) in decorators {
            let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
            let signature = compact_signature(&format!("{method} {route_path} -> {handler}"), 150);
            self.parsed.symbols.push(RawSymbol {
                name: route_path,
                parent: None,
                kind: SymbolKind::Route,
                line_start: line,
                line_end: Self::line_end(decorated_node),
                signature,
                flags: SYM_FLAG_EXPORTED,
            });
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(idx),
                receiver: None,
                callee: handler.clone(),
                line,
            });
        }
    }

    fn maybe_record_django_route(&mut self, call_node: Node<'_>) {
        let Some(func) = call_node.child_by_field_name("function") else {
            return;
        };
        let func_txt = self.text(func);
        let leaf = func_txt.rsplit('.').next().unwrap_or(func_txt);
        if !matches!(leaf, "path" | "re_path" | "url") {
            return;
        }
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let positional: Vec<Node<'_>> = args
            .children(&mut cursor)
            .filter(|c| !matches!(c.kind(), "(" | ")" | ","))
            .collect();
        let Some(arg0) = positional.first().copied() else {
            return;
        };
        if arg0.kind() != "string" {
            return;
        }
        let raw_pat = self
            .text(arg0)
            .trim()
            .trim_start_matches(['r', 'R', 'u', 'U']);
        let mut pat = unquote(raw_pat);
        if leaf != "path" {
            pat = pat.trim_start_matches('^').trim_end_matches('$');
        }
        let route_path = if pat.starts_with('/') {
            pat.to_owned()
        } else {
            format!("/{pat}")
        };

        let Some(mut view_node) = positional.get(1).copied() else {
            return;
        };
        if view_node.kind() == "keyword_argument" {
            let is_view = view_node
                .child_by_field_name("name")
                .is_some_and(|n| self.text(n) == "view");
            if !is_view {
                return;
            }
            let Some(val) = view_node.child_by_field_name("value") else {
                return;
            };
            view_node = val;
        }

        let (receiver, callee) = match view_node.kind() {
            "identifier" => (None, self.text(view_node).to_owned()),
            "attribute" => {
                let raw = self.text(view_node);
                if let Some((r, c)) = raw.rsplit_once('.') {
                    (Some(r.trim().to_owned()), c.trim().to_owned())
                } else {
                    (None, raw.trim().to_owned())
                }
            }
            "call" => {
                let Some(inner_fn) = view_node.child_by_field_name("function") else {
                    return;
                };
                let inner_txt = self.text(inner_fn);
                if inner_txt == "include" || inner_txt.ends_with(".include") {
                    return;
                }
                if let Some(view_cls) = inner_txt.strip_suffix(".as_view") {
                    (
                        None,
                        view_cls
                            .rsplit('.')
                            .next()
                            .unwrap_or(view_cls)
                            .trim()
                            .to_owned(),
                    )
                } else {
                    return;
                }
            }
            _ => return,
        };
        if callee.is_empty() {
            return;
        }

        let line = Self::line_start(call_node);
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        let signature = compact_signature(&format!("ROUTE {route_path} -> {callee}"), 150);
        self.parsed.symbols.push(RawSymbol {
            name: route_path,
            parent: None,
            kind: SymbolKind::Route,
            line_start: line,
            line_end: Self::line_end(call_node),
            signature,
            flags: SYM_FLAG_EXPORTED,
        });
        self.parsed.calls.push(RawCall {
            caller_sym_idx: Some(idx),
            receiver,
            callee,
            line,
        });
    }

    fn maybe_record_go_route(&mut self, call_node: Node<'_>) {
        let Some(func) = call_node.child_by_field_name("function") else {
            return;
        };
        if func.kind() != "selector_expression" {
            return;
        }
        let Some(field) = func.child_by_field_name("field") else {
            return;
        };
        let method = self.text(field);
        if !matches!(
            method,
            "GET"
                | "POST"
                | "PUT"
                | "PATCH"
                | "DELETE"
                | "HEAD"
                | "OPTIONS"
                | "Any"
                | "Get"
                | "Post"
                | "Put"
                | "Patch"
                | "Delete"
                | "Head"
                | "Options"
                | "HandleFunc"
                | "Handle"
                | "Match"
                | "MATCH"
        ) {
            return;
        }
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let positional: Vec<Node<'_>> = args
            .children(&mut cursor)
            .filter(|c| !matches!(c.kind(), "(" | ")" | ","))
            .collect();
        let Some(arg0) = positional.first().copied() else {
            return;
        };
        if !matches!(
            arg0.kind(),
            "interpreted_string_literal" | "raw_string_literal"
        ) {
            return;
        }
        let route_path = unquote(self.text(arg0));
        if !route_path.starts_with('/') {
            return;
        }

        let mut handlers: Vec<(Option<String>, String)> = Vec::new();
        for arg in positional.iter().skip(1) {
            match arg.kind() {
                "identifier" => {
                    let name = self.text(*arg).trim().to_owned();
                    if !name.is_empty() {
                        handlers.push((None, name));
                    }
                }
                "selector_expression" => {
                    let raw = self.text(*arg);
                    if let Some((r, c)) = raw.rsplit_once('.') {
                        handlers.push((Some(r.trim().to_owned()), c.trim().to_owned()));
                    }
                }
                _ => {}
            }
        }
        let Some((_, last_callee)) = handlers.last() else {
            return;
        };

        let line = Self::line_start(call_node);
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        let signature = compact_signature(
            &format!(
                "{} {} -> {last_callee}",
                method.to_ascii_uppercase(),
                route_path
            ),
            150,
        );
        self.parsed.symbols.push(RawSymbol {
            name: route_path.to_owned(),
            parent: None,
            kind: SymbolKind::Route,
            line_start: line,
            line_end: Self::line_end(call_node),
            signature,
            flags: SYM_FLAG_EXPORTED,
        });
        for (receiver, callee) in handlers {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(idx),
                receiver,
                callee,
                line,
            });
        }
    }

    fn maybe_record_rails_route(&mut self, call_node: Node<'_>, method: &str) {
        if !matches!(
            method,
            "get" | "post" | "put" | "patch" | "delete" | "match"
        ) {
            return;
        }
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let children: Vec<Node<'_>> = args
            .children(&mut cursor)
            .filter(|c| !matches!(c.kind(), "(" | ")" | ","))
            .collect();
        let Some(arg0) = children.first().copied() else {
            return;
        };
        if arg0.kind() != "string" {
            return;
        }
        let route_path = unquote(self.text(arg0));
        if !route_path.starts_with('/') {
            return;
        }

        let args_txt = self.text(args);
        let Some((ctrl, action)) = parse_rails_to_target(args_txt) else {
            return;
        };

        let line = Self::line_start(call_node);
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        let signature = compact_signature(
            &format!(
                "{} {} -> {ctrl}#{action}",
                method.to_ascii_uppercase(),
                route_path
            ),
            150,
        );
        self.parsed.symbols.push(RawSymbol {
            name: route_path.to_owned(),
            parent: None,
            kind: SymbolKind::Route,
            line_start: line,
            line_end: Self::line_end(call_node),
            signature,
            flags: SYM_FLAG_EXPORTED,
        });
        self.parsed.calls.push(RawCall {
            caller_sym_idx: Some(idx),
            receiver: (!ctrl.is_empty()).then(|| ctrl.to_owned()),
            callee: action.to_owned(),
            line,
        });
    }

    fn extract_spring_class_prefix(&self, class_node: Node<'_>) -> Option<String> {
        let mut cursor = class_node.walk();
        for child in class_node.children(&mut cursor) {
            if child.kind() == "modifiers" {
                let mut c2 = child.walk();
                for ann in child.children(&mut c2) {
                    let raw = self.text(ann);
                    if raw.starts_with("@RequestMapping") {
                        return Some(extract_annotation_path(raw).unwrap_or_default());
                    }
                }
            }
        }
        None
    }

    fn maybe_record_spring_routes(&mut self, method_node: Node<'_>, handler: &str) {
        let mut routes: Vec<(String, String, u32)> = Vec::new();
        let mut cursor = method_node.walk();
        for child in method_node.children(&mut cursor) {
            if child.kind() != "modifiers" {
                continue;
            }
            let mut c2 = child.walk();
            for ann in child.children(&mut c2) {
                let raw = self.text(ann).trim();
                let http_method = if raw.starts_with("@GetMapping") {
                    Some("GET")
                } else if raw.starts_with("@PostMapping") {
                    Some("POST")
                } else if raw.starts_with("@PutMapping") {
                    Some("PUT")
                } else if raw.starts_with("@PatchMapping") {
                    Some("PATCH")
                } else if raw.starts_with("@DeleteMapping") {
                    Some("DELETE")
                } else if raw.starts_with("@RequestMapping") {
                    Some("ROUTE")
                } else {
                    None
                };
                if let Some(m) = http_method {
                    let sub = extract_annotation_path(raw).unwrap_or_default();
                    let full = combine_route_paths(self.class_route_prefix.as_deref(), &sub);
                    if !full.is_empty() {
                        routes.push((m.to_owned(), full, Self::line_start(ann)));
                    }
                }
            }
        }
        for (method, route_path, line) in routes {
            let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
            let signature = compact_signature(&format!("{method} {route_path} -> {handler}"), 150);
            self.parsed.symbols.push(RawSymbol {
                name: route_path,
                parent: None,
                kind: SymbolKind::Route,
                line_start: line,
                line_end: Self::line_end(method_node),
                signature,
                flags: SYM_FLAG_EXPORTED,
            });
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(idx),
                receiver: None,
                callee: handler.to_owned(),
                line,
            });
        }
    }

    fn maybe_record_laravel_route(&mut self, call_node: Node<'_>) {
        let raw = self.text(call_node);
        let Some((method, route_path, receiver, callee)) = parse_laravel_route(raw) else {
            return;
        };
        let line = Self::line_start(call_node);
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        let sig_target = match &receiver {
            Some(r) => format!("{r}@{callee}"),
            None => callee.clone(),
        };
        let signature = compact_signature(&format!("{method} {route_path} -> {sig_target}"), 150);
        self.parsed.symbols.push(RawSymbol {
            name: route_path,
            parent: None,
            kind: SymbolKind::Route,
            line_start: line,
            line_end: Self::line_end(call_node),
            signature,
            flags: SYM_FLAG_EXPORTED,
        });
        self.parsed.calls.push(RawCall {
            caller_sym_idx: Some(idx),
            receiver,
            callee,
            line,
        });
    }

    fn record_generic_call(&mut self, func: Node<'_>, enclosing_sym: Option<u32>, line: u32) {
        let raw = self.text(func);
        if raw.is_empty() {
            return;
        }
        let (receiver, callee) = if let Some((r, c)) = raw.rsplit_once('.') {
            (Some(r.trim().to_owned()), c.trim().to_owned())
        } else if let Some((r, c)) = raw.rsplit_once("::") {
            (Some(r.trim().to_owned()), c.trim().to_owned())
        } else if let Some((r, c)) = raw.rsplit_once("->") {
            (Some(r.trim().to_owned()), c.trim().to_owned())
        } else {
            (None, raw.trim().to_owned())
        };
        if !callee.is_empty() {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver,
                callee,
                line,
            });
        }
    }
}

fn first_identifier_text(node: Node<'_>, src: &[u8]) -> Option<String> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "identifier" {
            if let Ok(txt) = child.utf8_text(src) {
                return Some(txt.to_owned());
            }
        }
    }
    None
}

fn extract_c_declarator_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    if matches!(
        node.kind(),
        "identifier" | "field_identifier" | "qualified_identifier" | "destructor_name"
    ) {
        let txt = node.utf8_text(src).ok()?;
        return Some(txt.rsplit("::").next().unwrap_or(txt).to_owned());
    }
    if let Some(inner) = node.child_by_field_name("declarator") {
        return extract_c_declarator_name(inner, src);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(found) = extract_c_declarator_name(child, src) {
            return Some(found);
        }
    }
    None
}

fn parse_python_route_decorator(dec: &str) -> Option<(String, String)> {
    let trimmed = dec.trim().strip_prefix('@')?.trim();
    let (head, rest) = trimmed.split_once('(')?;
    let method = head.trim().rsplit('.').next().unwrap_or(head.trim());
    if !matches!(
        method,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "route"
    ) {
        return None;
    }
    let first_arg = rest.split(',').next()?.trim().trim_end_matches(')').trim();
    let path = unquote(first_arg);
    if !path.starts_with('/') {
        return None;
    }
    Some((method.to_ascii_uppercase(), path.to_owned()))
}

fn parse_rails_to_target(args_txt: &str) -> Option<(&str, &str)> {
    let after_to = args_txt.split_once("to:").map(|(_, r)| r).or_else(|| {
        args_txt
            .split_once(":to")
            .and_then(|(_, r)| r.split_once("=>"))
            .map(|(_, r)| r)
    })?;
    let trimmed = after_to.trim_start();
    let quote = trimmed.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let rest = &trimmed[quote.len_utf8()..];
    let end = rest.find(quote)?;
    let target = &rest[..end];
    let (ctrl, action) = target.split_once('#')?;
    let (ctrl, action) = (ctrl.trim(), action.trim());
    if action.is_empty() {
        return None;
    }
    Some((ctrl, action))
}

fn extract_annotation_path(raw: &str) -> Option<String> {
    let open = raw.find('(')?;
    let close = raw.rfind(')')?;
    if close <= open {
        return None;
    }
    let inner = &raw[open + 1..close];
    let q1 = inner.find('"')?;
    let rest = &inner[q1 + 1..];
    let q2 = rest.find('"')?;
    Some(rest[..q2].to_owned())
}

fn combine_route_paths(prefix: Option<&str>, sub: &str) -> String {
    let p = prefix.unwrap_or("").trim().trim_matches('/');
    let s = sub.trim().trim_matches('/');
    match (p.is_empty(), s.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("/{p}"),
        (true, false) => format!("/{s}"),
        (false, false) => format!("/{p}/{s}"),
    }
}

fn parse_laravel_route(raw: &str) -> Option<(String, String, Option<String>, String)> {
    let trimmed = raw.trim().trim_start_matches('\\');
    let after_route = trimmed.strip_prefix("Route::")?;
    let open = after_route.find('(')?;
    let method = after_route[..open].trim();
    if !matches!(
        method,
        "get" | "post" | "put" | "patch" | "delete" | "any" | "match"
    ) {
        return None;
    }
    let close = after_route.rfind(')')?;
    if close <= open {
        return None;
    }
    let args = &after_route[open + 1..close];
    let (arg0, arg1) = args.split_once(',')?;
    let route_raw = unquote(arg0);
    if route_raw.is_empty() {
        return None;
    }
    let route_path = if route_raw.starts_with('/') {
        route_raw.to_owned()
    } else {
        format!("/{route_raw}")
    };
    let target = arg1.trim();
    // Pattern 1: [OrderController::class, 'index']
    if let Some(inner) = target.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let (cls_raw, act_raw) = inner.split_once(',')?;
        let cls = cls_raw
            .trim()
            .trim_end_matches("::class")
            .rsplit('\\')
            .next()
            .unwrap_or("")
            .trim();
        let action = unquote(act_raw).trim();
        if !action.is_empty() {
            return Some((
                method.to_ascii_uppercase(),
                route_path,
                (!cls.is_empty()).then(|| cls.to_owned()),
                action.to_owned(),
            ));
        }
    }
    // Pattern 2: 'OrderController@index'
    let unq = unquote(target);
    if let Some((cls, action)) = unq.split_once('@') {
        let cls = cls.trim().rsplit('\\').next().unwrap_or("").trim();
        let action = action.trim();
        if !action.is_empty() {
            return Some((
                method.to_ascii_uppercase(),
                route_path,
                (!cls.is_empty()).then(|| cls.to_owned()),
                action.to_owned(),
            ));
        }
    }
    None
}

fn unquote(s: &str) -> &str {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
}
