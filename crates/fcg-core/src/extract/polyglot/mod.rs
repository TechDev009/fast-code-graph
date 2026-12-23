mod cpp_types;
mod csharp_types;
mod fp_scripting;
mod jvm_mobile;
mod kotlin_fix;
mod kotlin_lambdas;
mod lua;
mod routes;
pub(crate) mod ruby;
mod scripting;
mod systems;
mod web_shell;

use crate::returns::{declared_return, extract_ident_and_type, pending};
use std::collections::{HashMap, HashSet};

use tree_sitter::{Language, Node, Parser};

use super::shared::{AstCtx, ClassScope};
use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawSymbol, RawTypeRef, SymbolKind,
    SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
};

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
    let mut effective_bytes = match lang {
        Lang::Cpp => cpp_types::strip_cpp_export_macros(bytes),
        _ => std::borrow::Cow::Borrowed(bytes),
    };
    let Some(mut tree) = parser.parse(effective_bytes.as_ref(), None) else {
        return parsed;
    };
    if lang == Lang::C {
        if let Some((cpp_tree, stripped)) = cpp_types::reparse_as_cpp(bytes, &tree) {
            (tree, effective_bytes) = (cpp_tree, stripped);
        }
    }
    if lang == Lang::Kotlin {
        let fixed = kotlin_fix::without_misread_annotations(bytes, &tree, &mut parser);
        if let Some((fixed_tree, blanked)) = fixed {
            (tree, effective_bytes) = (fixed_tree, blanked);
        }
    }
    if let Some(flat) = crate::extract::flat_fallback(tree.root_node(), lang, bytes) {
        return flat;
    }

    let mut ctx = PolyCtx {
        lang,
        src: effective_bytes.as_ref(),
        parsed: &mut parsed,
        class_scope: ClassScope::default(),
        var_types: HashMap::new(),
        fn_return_types: HashMap::new(),
        go_grpc_servers: HashMap::new(),
        local_functions: HashSet::new(),
    };
    ctx.walk(tree.root_node(), None, None, 0);
    ctx.drop_csharp_local_calls();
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
        Lang::Scala => tree_sitter_scala::LANGUAGE.into(),
        Lang::Elixir => tree_sitter_elixir::LANGUAGE.into(),
        Lang::Lua => tree_sitter_lua::LANGUAGE.into(),
        Lang::Haskell => tree_sitter_haskell::LANGUAGE.into(),
        _ => return None,
    })
}

pub(super) struct PolyCtx<'a> {
    pub(super) lang: Lang,
    pub(super) src: &'a [u8],
    pub(super) parsed: &'a mut ParsedFile,
    pub(super) class_scope: ClassScope,
    pub(super) var_types: HashMap<String, String>,
    pub(super) fn_return_types: HashMap<String, String>,
    pub(super) go_grpc_servers: HashMap<String, String>,
    pub(super) local_functions: HashSet<String>,
}

super::shared::impl_ast_ctx!(PolyCtx, walk);

impl<'a> PolyCtx<'a> {
    pub(super) fn sig_head(&self, node: Node<'_>) -> String {
        let raw = self.text(node);
        let cut = match self.lang {
            Lang::Python => python_sig_head(raw),
            Lang::Ruby => raw.lines().next().unwrap_or(raw),
            _ => raw.split('{').next().unwrap_or(raw),
        };
        compact_signature(cut, 150)
    }

    pub(super) fn push_symbol(
        &mut self,
        name: String,
        parent: Option<String>,
        kind: SymbolKind,
        node: Node<'_>,
        flags: u8,
    ) -> u32 {
        let idx = u32::try_from(self.parsed.symbols.len()).unwrap_or(u32::MAX);
        let signature = self.sig_head(node);
        if matches!(kind, SymbolKind::Function | SymbolKind::Method) {
            if let Some(ret_ty) = declared_return(self.lang, &signature) {
                if parent.is_none() || !self.fn_return_types.contains_key(&name) {
                    self.fn_return_types.insert(name.clone(), ret_ty);
                }
            }
        }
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

    pub(super) fn walk(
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
            Lang::Scala => self.walk_scala(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Elixir => self.walk_elixir(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Lua => self.walk_lua(node, enclosing_sym, parent_name, inherited_flags),
            Lang::Haskell => self.walk_haskell(node, enclosing_sym, parent_name, inherited_flags),
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Python
    // ------------------------------------------------------------------

    pub(super) fn field_name_trimmed(&self, node: Node<'_>) -> Option<String> {
        node.child_by_field_name("name")
            .map(|n| self.text(n).trim().to_owned())
            .filter(|n| !n.is_empty())
    }

    pub(super) fn walk_named_fn_with_params<F>(
        &mut self,
        node: Node<'_>,
        parent_name: Option<&str>,
        inherited_flags: u8,
        include_fileprivate: bool,
        collect_params: F,
    ) -> bool
    where
        F: FnOnce(&mut Self, Node<'_>),
    {
        let Some(name) = self.field_name_trimmed(node) else {
            return false;
        };
        let head = self.sig_head(node);
        let is_test = head.contains("@Test") || name.starts_with("test");
        let flags = inherited_flags
            | visibility_export_flag(&head, include_fileprivate)
            | if is_test { SYM_FLAG_IS_TEST } else { 0 };
        self.push_fn_and_walk_with(name, parent_name, node, flags, collect_params);
        true
    }

    pub(super) fn record_var_type(&mut self, var: &str, raw_ty: &str) {
        if let Some((v, leaf)) = extract_ident_and_type(var, raw_ty) {
            self.var_types.insert(v, leaf);
        }
    }

    pub(super) fn record_var_or_field(&mut self, is_field: bool, target: &str, raw_ty: &str) {
        let clean = if is_field {
            target
                .trim()
                .trim_start_matches("self.")
                .trim_start_matches("this.")
                .trim_start_matches("$this->")
                .trim_start_matches('@')
        } else {
            target
        };
        // A function's declared return comes first: `Make()` in C# or Go is not a type `Make`.
        let returned = raw_ty
            .trim()
            .rsplit(['.', ':'])
            .next()
            .and_then(|callee| self.fn_return_types.get(callee.trim()))
            .filter(|_| {
                let var = clean.trim().trim_start_matches('$');
                !var.is_empty() && var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
            .map(|ret| (clean.trim().trim_start_matches('$').to_owned(), ret.clone()));
        let resolved = returned.or_else(|| extract_ident_and_type(clean, raw_ty));
        if let Some((name, leaf)) = resolved {
            let map = if is_field {
                &mut self.class_scope.field_types
            } else {
                &mut self.var_types
            };
            map.insert(name, leaf);
        }
    }

    /// Leaves `var` for the graph build to type when this file does not say what `callee` returns.
    pub(super) fn record_pending(&mut self, var: &str, callee: &str) {
        let var = var.trim().trim_start_matches('$');
        if let Some(mark) = pending(var, callee.trim()) {
            self.var_types.entry(var.to_owned()).or_insert(mark);
        }
    }

    pub(super) fn collect_php_assignment_type(&mut self, node: Node<'_>) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        // `new T()` names the type; `make()` names a function whose return type does.
        let named = match right.kind() {
            "object_creation_expression" => right.named_child(0),
            "function_call_expression" => right.child_by_field_name("function"),
            _ => None,
        };
        if let Some(ty_node) = named {
            let ltxt = self.text(left);
            self.record_var_or_field(ltxt.trim().starts_with("$this->"), ltxt, self.text(ty_node));
            if right.kind() == "function_call_expression" {
                self.record_pending(ltxt, self.text(ty_node));
            }
        }
    }

    /// `val h = make()` takes `make`'s declared return type, and `let h = Svc()` is a `Svc`.
    pub(super) fn record_bound_call(&mut self, node: Node<'_>) {
        let Some((bound, value)) = self.text(node).split_once('=') else {
            return;
        };
        let (Some(var), Some((callee, args))) =
            (bound.split_whitespace().last(), value.split_once('('))
        else {
            return;
        };
        let var = var.trim_start_matches(['*', '&']);
        let callee = callee.trim();
        if let Some(ctor) = callee.strip_prefix("new ") {
            let name = without_type_arguments(ctor);
            let ty = name.rsplit('.').next().unwrap_or("").trim();
            let named =
                !ty.is_empty() && ty.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            // `new T().build()` holds what `build` returns, not a `T`.
            if named && ends_at_call(args) {
                self.record_var_type(var, ty);
            }
            return;
        }
        if !bound.contains(':') {
            if callee
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                self.record_var_or_field(false, var, callee);
            }
            self.record_pending(var, callee);
        }
    }

    pub(super) fn push_fn_and_walk(
        &mut self,
        name: String,
        parent_name: Option<&str>,
        node: Node<'_>,
        flags: u8,
    ) {
        self.push_fn_and_walk_with(name, parent_name, node, flags, |_, _| {});
    }

    fn push_fn_and_walk_with<F>(
        &mut self,
        name: String,
        parent_name: Option<&str>,
        node: Node<'_>,
        flags: u8,
        collect_params: F,
    ) where
        F: FnOnce(&mut Self, Node<'_>),
    {
        let kind = if parent_name.is_some() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let idx = self.push_symbol(name, parent_name.map(str::to_owned), kind, node, flags);
        let saved_var_types = self.var_types.clone();
        collect_params(self, node);
        self.walk_children(node, Some(idx), parent_name, flags);
        self.var_types = saved_var_types;
    }

    pub(super) fn push_import(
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

    pub(super) fn record_first_child_call(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        if let Some(callee) = node.named_child(0) {
            self.record_generic_call(callee, enclosing_sym, Self::line_start(node));
        }
    }

    pub(super) fn push_supertype(
        &mut self,
        sym_idx: u32,
        raw: &str,
        is_implements: bool,
        node: Node<'_>,
    ) {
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

    pub(super) fn record_generic_call(
        &mut self,
        func: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let raw = strip_type_arguments(self.text(func));
        if raw.is_empty() {
            return;
        }
        let (receiver, callee) = if let Some((r, c)) = raw.rsplit_once('.') {
            (
                Some(self.normalize_generic_receiver(r.trim())),
                c.trim().to_owned(),
            )
        } else if let Some((r, c)) = raw.rsplit_once("::") {
            (
                Some(self.normalize_generic_receiver(r.trim())),
                c.trim().to_owned(),
            )
        } else if let Some((r, c)) = raw.rsplit_once("->") {
            (
                Some(self.normalize_generic_receiver(r.trim())),
                c.trim().to_owned(),
            )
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

    /// `use A, B;` in a PHP class or trait body: their methods are reached like inherited ones.
    pub(super) fn collect_php_trait_uses(&mut self, body: Node<'_>, sym_idx: u32) {
        let mut cursor = body.walk();
        for member in body.named_children(&mut cursor) {
            if member.kind() != "use_declaration" {
                continue;
            }
            let mut inner = member.walk();
            for name in member.named_children(&mut inner) {
                if matches!(name.kind(), "name" | "qualified_name") {
                    self.push_php_supertype(sym_idx, name, false);
                }
            }
        }
    }

    pub(super) fn push_php_supertype(&mut self, sym_idx: u32, ty: Node<'_>, is_impl: bool) {
        let raw = self.text(ty).trim().trim_start_matches('\\');
        let written = raw.rsplit('\\').next().unwrap_or(raw).trim();
        // `use A\Base as TestCase` makes `TestCase` mean `Base`, whatever else is named `TestCase`.
        let leaf = self
            .parsed
            .imports
            .iter()
            .find(|i| i.names.iter().any(|(local, _)| local == written))
            .and_then(|i| i.specifier.rsplit('/').next())
            .unwrap_or(written);
        if !leaf.is_empty() && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            self.parsed.type_refs.push(RawTypeRef {
                source_sym_idx: Some(sym_idx),
                target_name: leaf.to_owned(),
                is_implements: is_impl,
                line: Self::line_start(ty),
            });
        }
    }

    /// Resolves simple identifiers through `var_types`, preserves clean dotted module paths
    /// (e.g. Python `pkg.submod`), and collapses chained/call expressions containing parens,
    /// brackets, or whitespace to `<expr>` so they stay member calls (matching `rust_calls.rs`).
    fn normalize_generic_receiver(&self, recv: &str) -> String {
        // `s?.f()` and `s!.f()` call on `s`.
        let recv = recv.trim_end_matches(['?', '!']);
        // Python's `super()` and `super(C, self)` name the base class, not an unknown value.
        if recv.starts_with("super(") {
            return "super".to_owned();
        }
        if recv.is_empty()
            || recv
                .bytes()
                .any(|b| matches!(b, b'(' | b')' | b'[' | b']') || b.is_ascii_whitespace())
        {
            return "<expr>".to_owned();
        }
        if let Some(field) = recv
            .strip_prefix("self.")
            .or_else(|| recv.strip_prefix("this."))
            .or_else(|| recv.strip_prefix("this->"))
            .or_else(|| recv.strip_prefix('@'))
        {
            if let Some(ty) = self.class_scope.field_types.get(field) {
                return ty.clone();
            }
        }
        // C# reads a field or property by its bare name.
        let field = || (self.lang == Lang::CSharp).then(|| self.class_scope.field_types.get(recv));
        self.var_types
            .get(recv)
            .or_else(|| field().flatten())
            .cloned()
            .unwrap_or_else(|| recv.to_owned())
    }
}

pub(super) fn first_identifier_text(node: Node<'_>, src: &[u8]) -> Option<String> {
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

pub(super) fn simple_java_or_go_type(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('*').trim();
    let base = trimmed.split('<').next().unwrap_or(trimmed).trim();
    let leaf = base.rsplit('.').next().unwrap_or(base).trim();
    if !leaf.is_empty() && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        leaf.to_owned()
    } else {
        String::new()
    }
}

pub(super) fn visibility_export_flag(head: &str, include_fileprivate: bool) -> u8 {
    let is_priv = head
        .split_whitespace()
        .any(|tok| tok == "private" || (include_fileprivate && tok == "fileprivate"));
    if is_priv {
        0
    } else {
        SYM_FLAG_EXPORTED
    }
}

fn python_sig_head(raw: &str) -> &str {
    let mut depth = 0usize;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => return &raw[..idx],
            _ => {}
        }
    }
    raw.lines().next().unwrap_or(raw)
}

/// `a.M<System.Int32>` is a call of `M`; the dots inside the brackets are not member access.
fn strip_type_arguments(raw: &str) -> &str {
    if !raw.ends_with('>') {
        return raw;
    }
    let mut depth = 0usize;
    for (at, c) in raw.char_indices().rev() {
        match c {
            '>' => depth += 1,
            '<' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let head = raw[..at].trim_end();
                    let named = head.ends_with(|c: char| c.is_alphanumeric() || c == '_');
                    return if named && !head.ends_with("operator") {
                        head
                    } else {
                        raw
                    };
                }
            }
            _ => {}
        }
    }
    raw
}

/// `Outer<A>.Inner<B>` as `Outer.Inner`.
fn without_type_arguments(name: &str) -> String {
    let mut depth = 0_i32;
    name.chars()
        .filter(|&c| {
            depth += i32::from(c == '<') - i32::from(c == '>');
            depth == 0 && c != '>'
        })
        .collect()
}

/// Whether the value stops at the parenthesis that closes `args`, or at an initializer block.
fn ends_at_call(args: &str) -> bool {
    let mut depth = 1_i32;
    for (at, c) in args.char_indices() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        if depth == 0 {
            let rest = args[at + 1..].trim_start();
            return rest.is_empty() || rest.starts_with([';', '{']);
        }
    }
    false
}
