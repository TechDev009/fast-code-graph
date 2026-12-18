use std::collections::HashMap;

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
    if let Some(flat) = crate::extract::flat_fallback(tree.root_node(), lang, bytes) {
        return flat;
    }

    let mut ctx = PolyCtx {
        lang,
        src: bytes,
        parsed: &mut parsed,
        class_route_prefix: None,
        var_types: HashMap::new(),
        class_field_types: HashMap::new(),
        go_grpc_servers: HashMap::new(),
    };
    ctx.walk(tree.root_node(), None, None, 0);
    parsed
}

pub(crate) fn ts_language(lang: Lang) -> Option<Language> {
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
        Lang::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        Lang::Swift => tree_sitter_swift::LANGUAGE.into(),
        Lang::Zig => tree_sitter_zig::LANGUAGE.into(),
        Lang::Html => tree_sitter_html::LANGUAGE.into(),
        Lang::Css => tree_sitter_css::LANGUAGE.into(),
        _ => return None,
    })
}

struct PolyCtx<'a> {
    lang: Lang,
    src: &'a [u8],
    parsed: &'a mut ParsedFile,
    class_route_prefix: Option<String>,
    var_types: HashMap<String, String>,
    class_field_types: HashMap<String, String>,
    go_grpc_servers: HashMap<String, String>,
}

impl<'a> PolyCtx<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        super::node_text(self.src, node)
    }

    fn line_start(node: Node<'_>) -> u32 {
        super::node_line_start(node)
    }

    fn line_end(node: Node<'_>) -> u32 {
        super::node_line_end(node)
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
            Lang::Kotlin => self.walk_kotlin(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Swift => self.walk_swift(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Zig => self.walk_zig(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Html => self.walk_html(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Css => self.walk_css(node, enclosing_sym, parent_name, inherited_flags),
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
                    let recv_type = if node.kind() == "method_declaration" {
                        extract_go_receiver_type(node, self.src)
                    } else {
                        None
                    };
                    let kind = if node.kind() == "method_declaration" {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let sym_parent = recv_type.clone().or_else(|| parent_name.map(str::to_owned));
                    let idx = self.push_symbol(name.clone(), sym_parent, kind, node, flags);
                    // Go gRPC server method: `func (s *billingServer) ChargeCard(...)`
                    if exported {
                        if let Some(ref rt) = recv_type {
                            if let Some(svc) = self.go_grpc_servers.get(rt).cloned() {
                                if let Some(grpc_key) = crate::extract::grpc_route_key(&svc, &name)
                                {
                                    let line = Self::line_start(node);
                                    let route_idx = u32::try_from(self.parsed.symbols.len())
                                        .unwrap_or(u32::MAX);
                                    self.parsed.symbols.push(RawSymbol {
                                        name: grpc_key.clone(),
                                        parent: None,
                                        kind: SymbolKind::Route,
                                        line_start: line,
                                        line_end: Self::line_end(node),
                                        signature: compact_signature(
                                            &format!("GRPC_HANDLER {grpc_key} -> {name}"),
                                            150,
                                        ),
                                        flags: SYM_FLAG_EXPORTED,
                                    });
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: Some(route_idx),
                                        receiver: Some(rt.clone()),
                                        callee: name.clone(),
                                        line,
                                    });
                                }
                            }
                        }
                    }
                    let saved = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    self.record_go_param_types(node);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    if let Some(prev) = saved {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
            }
            "short_var_declaration" => {
                self.record_go_short_var_client(node);
            }
            "type_spec" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                    let flags = inherited_flags | if exported { SYM_FLAG_EXPORTED } else { 0 };
                    let type_node = node.child_by_field_name("type");
                    let kind = type_node.map_or(SymbolKind::TypeAlias, |t| match t.kind() {
                        "struct_type" => SymbolKind::Struct,
                        "interface_type" => SymbolKind::Interface,
                        _ => SymbolKind::TypeAlias,
                    });
                    if let Some(t) = type_node {
                        if t.kind() == "struct_type" {
                            if let Some(svc) = detect_go_embedded_grpc_server(self.text(t)) {
                                self.go_grpc_servers.insert(name.clone(), svc);
                            }
                        }
                    }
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
                    let line = Self::line_start(node);
                    self.maybe_record_go_grpc_client_call(func, enclosing_sym, line);
                    self.record_generic_call(func, enclosing_sym, line);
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
                    let prev_fields = std::mem::take(&mut self.class_field_types);
                    self.class_route_prefix = self.extract_spring_class_prefix(node);
                    self.record_java_di_fields(node, idx);
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    self.class_route_prefix = prev_prefix;
                    self.class_field_types = prev_fields;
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
                    let saved = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    self.record_java_param_types(node);
                    self.walk_children(node, Some(idx), parent_name, flags);
                    if let Some(prev) = saved {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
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
                    let recv = node.child_by_field_name("object").map(|o| {
                        let raw = self.text(o).trim();
                        let field = raw.strip_prefix("this.").unwrap_or(raw);
                        self.var_types
                            .get(field)
                            .or_else(|| self.class_field_types.get(field))
                            .cloned()
                            .unwrap_or_else(|| raw.to_owned())
                    });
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

    // ------------------------------------------------------------------
    // Kotlin & Swift
    // ------------------------------------------------------------------
    fn field_name_trimmed(&self, node: Node<'_>) -> Option<String> {
        node.child_by_field_name("name")
            .map(|n| self.text(n).trim().to_owned())
            .filter(|n| !n.is_empty())
    }

    fn walk_named_fn(
        &mut self,
        node: Node<'_>,
        parent_name: Option<&str>,
        inherited_flags: u8,
        include_fileprivate: bool,
    ) -> bool {
        let Some(name) = self.field_name_trimmed(node) else {
            return false;
        };
        let head = self.sig_head(node);
        let is_test = head.contains("@Test") || name.starts_with("test");
        let flags = inherited_flags
            | visibility_export_flag(&head, include_fileprivate)
            | if is_test { SYM_FLAG_IS_TEST } else { 0 };
        self.push_fn_and_walk(name, parent_name, node, flags);
        true
    }

    fn push_fn_and_walk(
        &mut self,
        name: String,
        parent_name: Option<&str>,
        node: Node<'_>,
        flags: u8,
    ) {
        let kind = if parent_name.is_some() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let idx = self.push_symbol(name, parent_name.map(str::to_owned), kind, node, flags);
        self.walk_children(node, Some(idx), parent_name, flags);
    }

    fn push_import(
        &mut self,
        specifier: String,
        names: Vec<(String, String)>,
        namespace: Option<String>,
        node: Node<'_>,
    ) {
        self.parsed.imports.push(RawImport {
            specifier,
            names,
            namespace,
            line: Self::line_start(node),
            is_type_only: false,
        });
    }

    fn record_first_child_call(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        if let Some(callee) = node.named_child(0) {
            self.record_generic_call(callee, enclosing_sym, Self::line_start(node));
        }
    }

    fn push_supertype(&mut self, sym_idx: u32, raw: &str, is_implements: bool, node: Node<'_>) {
        let base = raw.split('(').next().unwrap_or(raw);
        let target = simple_java_or_go_type(base);
        if !target.is_empty() {
            self.parsed.type_refs.push(RawTypeRef {
                source_sym_idx: Some(sym_idx),
                target_name: target,
                is_implements,
                line: Self::line_start(node),
            });
        }
    }

    fn walk_kotlin(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_declaration" | "object_declaration" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let head = self.sig_head(node);
                    let decl_prefix = head.split(&name).next().unwrap_or(&head);
                    let kind = if node.kind() == "object_declaration" {
                        SymbolKind::Class
                    } else if decl_prefix.split_whitespace().any(|t| t == "interface") {
                        SymbolKind::Interface
                    } else if decl_prefix.split_whitespace().any(|t| t == "enum") {
                        SymbolKind::Enum
                    } else {
                        SymbolKind::Class
                    };
                    let flags = inherited_flags | visibility_export_flag(&head, false);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        if child.kind() == "delegation_specifiers" {
                            let mut c2 = child.walk();
                            for spec in child.children(&mut c2) {
                                if spec.kind() == "delegation_specifier" {
                                    let raw = self.text(spec).to_owned();
                                    self.push_supertype(
                                        idx,
                                        &raw,
                                        kind != SymbolKind::Interface,
                                        spec,
                                    );
                                }
                            }
                        }
                    }
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "companion_object" => {
                self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
                return;
            }
            "function_declaration" => {
                if self.walk_named_fn(node, parent_name, inherited_flags, false) {
                    return;
                }
            }
            "type_alias" => {
                if let Some(name) = first_identifier_text(node, self.src) {
                    let flags =
                        inherited_flags | visibility_export_flag(&self.sig_head(node), false);
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        flags,
                    );
                    return;
                }
            }
            "import" => {
                let raw = self.text(node).trim();
                let cleaned = raw
                    .strip_prefix("import ")
                    .unwrap_or(raw)
                    .trim_end_matches(';')
                    .trim();
                let (spec, alias) = match cleaned.split_once(" as ") {
                    Some((lhs, rhs)) => (lhs.trim(), Some(rhs.trim())),
                    None => (cleaned, None),
                };
                if !spec.is_empty() {
                    let leaf = spec.rsplit('.').next().unwrap_or(spec);
                    let names = if leaf == "*" {
                        Vec::new()
                    } else {
                        vec![(alias.unwrap_or(leaf).to_owned(), leaf.to_owned())]
                    };
                    self.push_import(spec.to_owned(), names, None, node);
                }
                return;
            }
            "call_expression" => self.record_first_child_call(node, enclosing_sym),
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn walk_swift(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_declaration" | "protocol_declaration" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let decl_kind = if node.kind() == "protocol_declaration" {
                        "protocol"
                    } else {
                        node.child_by_field_name("declaration_kind")
                            .map_or("class", |k| self.text(k).trim())
                    };
                    let kind = match decl_kind {
                        "struct" => SymbolKind::Struct,
                        "enum" => SymbolKind::Enum,
                        "protocol" => SymbolKind::Trait,
                        _ => SymbolKind::Class,
                    };
                    let flags =
                        inherited_flags | visibility_export_flag(&self.sig_head(node), true);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    if decl_kind == "extension" {
                        self.push_supertype(idx, &name, false, node);
                    }
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        if child.kind() == "inheritance_specifier" {
                            let target_node =
                                child.child_by_field_name("inherits_from").unwrap_or(child);
                            let raw = self.text(target_node).to_owned();
                            self.push_supertype(idx, &raw, true, child);
                        }
                    }
                    self.walk_children(node, Some(idx), Some(&name), flags);
                    return;
                }
            }
            "function_declaration" | "protocol_function_declaration" => {
                if self.walk_named_fn(node, parent_name, inherited_flags, true) {
                    return;
                }
            }
            "init_declaration" => {
                let flags = inherited_flags | visibility_export_flag(&self.sig_head(node), true);
                let idx = self.push_symbol(
                    "init".to_owned(),
                    parent_name.map(str::to_owned),
                    SymbolKind::Method,
                    node,
                    flags,
                );
                self.walk_children(node, Some(idx), parent_name, flags);
                return;
            }
            "typealias_declaration" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let flags =
                        inherited_flags | visibility_export_flag(&self.sig_head(node), true);
                    let _ = self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        flags,
                    );
                    return;
                }
            }
            "import_declaration" => {
                let raw = self.text(node).trim();
                let mut rest = raw
                    .trim_start_matches("@testable ")
                    .trim()
                    .strip_prefix("import ")
                    .unwrap_or("")
                    .trim();
                for kind_kw in [
                    "typealias ",
                    "struct ",
                    "class ",
                    "enum ",
                    "protocol ",
                    "let ",
                    "var ",
                    "func ",
                ] {
                    if let Some(after) = rest.strip_prefix(kind_kw) {
                        rest = after.trim();
                        break;
                    }
                }
                let spec = rest.split_whitespace().next().unwrap_or("").trim();
                if !spec.is_empty() {
                    let leaf = spec.rsplit('.').next().unwrap_or(spec);
                    self.push_import(
                        spec.to_owned(),
                        vec![(leaf.to_owned(), leaf.to_owned())],
                        Some(leaf.to_owned()),
                        node,
                    );
                }
                return;
            }
            "call_expression" => self.record_first_child_call(node, enclosing_sym),
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn walk_zig(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_declaration" => {
                if let Some(name) = self
                    .field_name_trimmed(node)
                    .or_else(|| first_identifier_text(node, self.src))
                {
                    let exported = self.text(node).trim_start().starts_with("pub ");
                    let flags = inherited_flags | if exported { SYM_FLAG_EXPORTED } else { 0 };
                    self.push_fn_and_walk(name, parent_name, node, flags);
                    return;
                }
            }
            "test_declaration" => {
                let mut test_name = "test".to_owned();
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "string" {
                        let s = unquote(self.text(ch));
                        if !s.is_empty() {
                            test_name = s.to_owned();
                            break;
                        }
                    }
                }
                let flags = inherited_flags | SYM_FLAG_IS_TEST;
                let idx = self.push_symbol(test_name, None, SymbolKind::Function, node, flags);
                self.walk_children(node, Some(idx), parent_name, flags);
                return;
            }
            "variable_declaration" => {
                if let Some(name) = first_identifier_text(node, self.src) {
                    let mut import_spec: Option<String> = None;
                    let mut decl_kind: Option<SymbolKind> = None;
                    let mut c = node.walk();
                    for ch in node.children(&mut c) {
                        match ch.kind() {
                            "builtin_function" => {
                                let raw_bi = self.text(ch);
                                if let Some(after) = raw_bi.strip_prefix("@import(") {
                                    if let Some(end) = after.find(')') {
                                        let spec = unquote(&after[..end]);
                                        if !spec.is_empty() {
                                            import_spec = Some(spec.to_owned());
                                        }
                                    }
                                }
                            }
                            "struct_declaration" | "union_declaration" => {
                                decl_kind = Some(SymbolKind::Struct);
                            }
                            "enum_declaration" => {
                                decl_kind = Some(SymbolKind::Enum);
                            }
                            _ => {}
                        }
                    }
                    if let Some(spec) = import_spec {
                        self.push_import(spec, Vec::new(), Some(name), node);
                        return;
                    }
                    if let Some(k) = decl_kind {
                        let exported = self.text(node).trim_start().starts_with("pub ");
                        let flags = inherited_flags | if exported { SYM_FLAG_EXPORTED } else { 0 };
                        let idx = self.push_symbol(
                            name.clone(),
                            parent_name.map(str::to_owned),
                            k,
                            node,
                            flags,
                        );
                        self.walk_children(node, Some(idx), Some(&name), flags);
                        return;
                    }
                }
            }
            "call_expression" => self.record_first_child_call(node, enclosing_sym),
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn walk_html(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        if matches!(node.kind(), "element" | "script_element" | "style_element") {
            let mut tag_name = String::new();
            let mut id_attr: Option<String> = None;
            let mut src_or_href: Option<String> = None;
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if ch.kind() == "start_tag" {
                    let mut tc = ch.walk();
                    for part in ch.children(&mut tc) {
                        if part.kind() == "tag_name" {
                            tag_name = self.text(part).trim().to_ascii_lowercase();
                        } else if part.kind() == "attribute" {
                            let mut aname = "";
                            let mut aval = "";
                            let mut ac = part.walk();
                            for apart in part.children(&mut ac) {
                                if apart.kind() == "attribute_name" {
                                    aname = self.text(apart).trim();
                                } else if matches!(
                                    apart.kind(),
                                    "quoted_attribute_value" | "attribute_value"
                                ) {
                                    aval = unquote(self.text(apart));
                                }
                            }
                            if aname.eq_ignore_ascii_case("id") && !aval.is_empty() {
                                id_attr = Some(aval.to_owned());
                            } else if (aname.eq_ignore_ascii_case("src")
                                || aname.eq_ignore_ascii_case("href"))
                                && !aval.is_empty()
                            {
                                src_or_href = Some(aval.to_owned());
                            }
                        }
                    }
                }
            }
            if let Some(asset) = src_or_href {
                let lower = asset.to_ascii_lowercase();
                if matches!(tag_name.as_str(), "script" | "link")
                    && !lower.starts_with("http://")
                    && !lower.starts_with("https://")
                    && !lower.starts_with("//")
                    && !lower.starts_with("data:")
                    && !lower.starts_with("javascript:")
                    && !lower.starts_with("mailto:")
                    && !lower.starts_with('#')
                {
                    self.push_import(asset, Vec::new(), None, node);
                }
            }
            let sym_spec = id_attr.map(|id| (id, SymbolKind::Const)).or_else(|| {
                tag_name
                    .contains('-')
                    .then_some((tag_name, SymbolKind::Class))
            });
            if let Some((name, kind)) = sym_spec {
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
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn walk_css(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "rule_set" => {
                let mut sel_name = String::new();
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "selectors" {
                        let first = self.text(ch).split(',').next().unwrap_or("").trim();
                        if let Some(cls) = first.strip_prefix('.') {
                            if !cls.is_empty()
                                && cls
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                            {
                                sel_name = cls.to_owned();
                            } else {
                                sel_name = compact_signature(first, 64);
                            }
                        } else if !first.is_empty() {
                            sel_name = compact_signature(first, 64);
                        }
                        break;
                    }
                }
                if !sel_name.is_empty() {
                    let idx = self.push_symbol(
                        sel_name,
                        None,
                        SymbolKind::ConfigKey,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), parent_name, inherited_flags);
                    return;
                }
            }
            "keyframes_statement" => {
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "keyframes_name" {
                        let name = self.text(ch).trim().to_owned();
                        if !name.is_empty() {
                            let _ = self.push_symbol(
                                name,
                                None,
                                SymbolKind::Const,
                                node,
                                inherited_flags | SYM_FLAG_EXPORTED,
                            );
                        }
                        return;
                    }
                }
            }
            "import_statement" => {
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "string_value" {
                        let spec = unquote(self.text(ch)).to_owned();
                        if !spec.is_empty() {
                            self.push_import(spec, Vec::new(), None, node);
                        }
                        return;
                    }
                }
            }
            "declaration" => {
                let mut prop = String::new();
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "property_name" {
                        prop = self.text(ch).trim().to_owned();
                        break;
                    }
                }
                if prop.starts_with("--") && prop.len() > 2 {
                    let idx = self.push_symbol(
                        prop,
                        None,
                        SymbolKind::ConfigKey,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), parent_name, inherited_flags);
                    return;
                }
            }
            "call_expression" => {
                let raw = self.text(node).trim();
                if let Some(after) = raw.strip_prefix("var(") {
                    let inner = after.trim_start();
                    if inner.starts_with("--") {
                        let end = inner
                            .bytes()
                            .take_while(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                            .count();
                        if end > 2 {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: inner[..end].to_owned(),
                                line: Self::line_start(node),
                            });
                        }
                    }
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
        let positional = super::call_positional_args(call_node);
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
        let positional = super::call_positional_args(call_node);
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

    fn record_go_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for child in params.children(&mut cursor) {
            if child.kind() != "parameter_declaration" {
                continue;
            }
            let Some(ty_node) = child.child_by_field_name("type") else {
                continue;
            };
            let ty = simple_java_or_go_type(self.text(ty_node));
            if ty.is_empty() {
                continue;
            }
            if let Some(name_node) = child.child_by_field_name("name") {
                let var = self.text(name_node).trim().to_owned();
                if !var.is_empty() {
                    self.var_types.insert(var, ty);
                }
            }
        }
    }

    fn record_go_short_var_client(&mut self, node: Node<'_>) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let Some(right) = node.child_by_field_name("right") else {
            return;
        };
        let var = self.text(left).split(',').next().unwrap_or("").trim();
        if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return;
        }
        // Match `client := pb.NewBillingServiceClient(conn)`
        let rhs = self.text(right).trim();
        let head = rhs.split('(').next().unwrap_or("").trim();
        let leaf = head.rsplit('.').next().unwrap_or(head).trim();
        if let Some(rest) = leaf.strip_prefix("New") {
            if rest.ends_with("Client") {
                self.var_types.insert(var.to_owned(), rest.to_owned());
            }
        }
    }

    fn maybe_record_go_grpc_client_call(
        &mut self,
        func: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        if func.kind() != "selector_expression" {
            return;
        }
        let (Some(op), Some(field)) = (
            func.child_by_field_name("operand"),
            func.child_by_field_name("field"),
        ) else {
            return;
        };
        let recv_var = self.text(op).trim();
        let method = self.text(field).trim();
        if let Some(recv_ty) = self.var_types.get(recv_var) {
            if recv_ty.ends_with("Client") {
                if let Some(grpc_key) = crate::extract::grpc_route_key(recv_ty, method) {
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: None,
                        callee: grpc_key,
                        line,
                    });
                }
            }
        }
    }

    /// Records Spring Boot / Java DI fields (`@Autowired`, `@Inject`, `@Resource`, or `final` beans)
    /// for both field-typed method dispatch and class-level DI dependency edges.
    fn record_java_di_fields(&mut self, class_node: Node<'_>, class_sym_idx: u32) {
        let Some(body) = class_node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        for member in body.children(&mut cursor) {
            if member.kind() != "field_declaration" {
                continue;
            }
            let Some(ty_node) = member.child_by_field_name("type") else {
                continue;
            };
            let ty = simple_java_or_go_type(self.text(ty_node));
            if ty.is_empty() {
                continue;
            }
            let raw = self.text(member);
            let is_di = raw.contains("@Autowired")
                || raw.contains("@Inject")
                || raw.contains("@Resource")
                || raw.contains(" final ");
            let mut c2 = member.walk();
            for child in member.children(&mut c2) {
                if child.kind() == "variable_declarator" {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let field_name = self.text(name_node).trim().to_owned();
                        if !field_name.is_empty() {
                            self.class_field_types.insert(field_name, ty.clone());
                            if is_di {
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: Some(class_sym_idx),
                                    receiver: None,
                                    callee: ty.clone(),
                                    line: Self::line_start(member),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    fn record_java_param_types(&mut self, method_node: Node<'_>) {
        let Some(params) = method_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for child in params.children(&mut cursor) {
            if child.kind() != "formal_parameter" {
                continue;
            }
            let (Some(ty_node), Some(name_node)) = (
                child.child_by_field_name("type"),
                child.child_by_field_name("name"),
            ) else {
                continue;
            };
            let ty = simple_java_or_go_type(self.text(ty_node));
            let var = self.text(name_node).trim().to_owned();
            if !ty.is_empty() && !var.is_empty() {
                self.var_types.insert(var, ty);
            }
        }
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

fn extract_go_receiver_type(method_node: Node<'_>, src: &[u8]) -> Option<String> {
    let recv = method_node.child_by_field_name("receiver")?;
    let mut cursor = recv.walk();
    for child in recv.children(&mut cursor) {
        if child.kind() == "parameter_declaration" {
            if let Some(ty) = child.child_by_field_name("type") {
                let name = simple_java_or_go_type(ty.utf8_text(src).unwrap_or(""));
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

fn detect_go_embedded_grpc_server(struct_text: &str) -> Option<String> {
    for line in struct_text.lines() {
        let t = line.trim();
        let leaf = t.rsplit('.').next().unwrap_or(t).trim();
        if (leaf.starts_with("Unimplemented") || leaf.starts_with("Unsafe"))
            && leaf.ends_with("Server")
        {
            return Some(leaf.to_owned());
        }
    }
    None
}

fn simple_java_or_go_type(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('*').trim();
    let base = trimmed.split('<').next().unwrap_or(trimmed).trim();
    let leaf = base.rsplit('.').next().unwrap_or(base).trim();
    if !leaf.is_empty() && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        leaf.to_owned()
    } else {
        String::new()
    }
}

fn unquote(s: &str) -> &str {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
}

fn visibility_export_flag(head: &str, include_fileprivate: bool) -> u8 {
    let is_priv = head
        .split_whitespace()
        .any(|tok| tok == "private" || (include_fileprivate && tok == "fileprivate"));
    if is_priv {
        0
    } else {
        SYM_FLAG_EXPORTED
    }
}
