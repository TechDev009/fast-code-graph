mod calls;
mod jsx_routes;
mod nestjs_di;
mod nextjs;
mod rpc;

pub use nextjs::{attach_nextjs_app_route, attach_nextjs_middleware_routes};

use std::collections::HashMap;

use tree_sitter::{Language, Node, Parser};

use super::shared::unquote;
use crate::ir::{
    compact_signature, Lang, ParsedFile, RawImport, RawReexport, RawTypeRef, SymbolKind,
    SYM_FLAG_DEFAULT_EXPORT, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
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
    if let Some(flat) = crate::extract::flat_fallback(tree.root_node(), lang, bytes) {
        return flat;
    }

    let mut ctx = ExtractCtx {
        src: bytes,
        parsed: &mut parsed,
        class_route_prefix: None,
        var_types: HashMap::new(),
        class_field_types: HashMap::new(),
        current_fn_params: Vec::new(),
        tauri_wrappers: HashMap::new(),
        deferred_wrapper_calls: Vec::new(),
        file_middlewares: Vec::new(),
    };
    ctx.walk_node(tree.root_node(), None, None, 0);
    ctx.resolve_deferred_tauri_wrappers();
    parsed
}

/// Emits a `SymbolKind::Route` for Next.js App Router API/page route files
/// (`app/**/route.{ts,tsx,js,mjs}` or `src/app/**/route.{ts,tsx,js,mjs}`)
pub(super) struct DeferredWrapperCall {
    pub(super) caller_sym_idx: Option<u32>,
    pub(super) callee: String,
    pub(super) string_args: Vec<Option<String>>,
    pub(super) line: u32,
}

pub(super) struct ExtractCtx<'a> {
    pub(super) src: &'a [u8],
    pub(super) parsed: &'a mut ParsedFile,
    pub(super) class_route_prefix: Option<String>,
    pub(super) var_types: HashMap<String, String>,
    pub(super) class_field_types: HashMap<String, String>,
    pub(super) current_fn_params: Vec<String>,
    pub(super) tauri_wrappers: HashMap<String, usize>,
    pub(super) deferred_wrapper_calls: Vec<DeferredWrapperCall>,
    pub(super) file_middlewares: Vec<(String, String)>,
}

impl<'a> ExtractCtx<'a> {
    pub(super) fn text(&self, node: Node<'_>) -> &'a str {
        super::node_text(self.src, node)
    }

    pub(super) fn line_start(node: Node<'_>) -> u32 {
        super::node_line_start(node)
    }

    pub(super) fn sig_before_body(&self, node: Node<'_>) -> String {
        super::sig_before_brace(self.src, node)
    }

    pub(super) fn walk_node(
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
                    let saved_types = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    let saved_params = std::mem::take(&mut self.current_fn_params);
                    self.record_ts_param_types(node);
                    self.walk_children(node, Some(sym_idx), Some(&name), inherited_flags);
                    self.current_fn_params = saved_params;
                    if let Some(prev) = saved_types {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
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
                    let prev_prefix = self.class_route_prefix.take();
                    let prev_fields = std::mem::take(&mut self.class_field_types);
                    self.class_route_prefix = self.extract_nestjs_controller_prefix(node);
                    // Pre-scan class fields & constructor DI (`@Inject`, `private readonly svc: BillingService`)
                    self.record_class_di_fields(node, sym_idx);
                    self.walk_children(node, Some(sym_idx), Some(&name), inherited_flags);
                    self.class_route_prefix = prev_prefix;
                    self.class_field_types = prev_fields;
                    return;
                }
            }
            "method_definition" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_owned();
                    let sym_idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        SymbolKind::Method,
                        node,
                        self.sig_before_body(node),
                        inherited_flags,
                    );
                    self.maybe_record_nestjs_method_route(node, &name);
                    let saved_types = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                    let saved_params = std::mem::take(&mut self.current_fn_params);
                    self.record_ts_param_types(node);
                    self.walk_children(node, Some(sym_idx), parent_name, inherited_flags);
                    self.current_fn_params = saved_params;
                    if let Some(prev) = saved_types {
                        self.var_types = prev;
                    } else {
                        self.var_types.clear();
                    }
                    return;
                }
            }
            "jsx_opening_element" | "jsx_self_closing_element" => {
                self.handle_jsx_navigation(node, enclosing_sym);
            }
            "object" => {
                self.maybe_record_route_config_object(node);
            }
            "pair" => {
                if self.handle_object_pair(node, enclosing_sym, parent_name, inherited_flags) {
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
                let route_enclosing = self.handle_call(node, enclosing_sym, parent_name);
                // Detect test runner blocks like describe/it/test and propagate SYM_FLAG_IS_TEST.
                let next_flags = if self.is_test_call(node) {
                    inherited_flags | SYM_FLAG_IS_TEST
                } else {
                    inherited_flags
                };
                if let Some(route_idx) = route_enclosing {
                    // Walk receiver/function with original enclosing_sym, and inline handler args with route_idx.
                    if let Some(func) = node.child_by_field_name("function") {
                        self.walk_node(func, enclosing_sym, parent_name, next_flags);
                    }
                    if let Some(args) = node.child_by_field_name("arguments") {
                        self.walk_node(args, Some(route_idx), parent_name, next_flags);
                    }
                } else {
                    self.walk_children(node, enclosing_sym, parent_name, next_flags);
                }
                return;
            }
            _ => {}
        }

        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    pub(super) fn walk_children(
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

    pub(super) fn push_symbol(
        &mut self,
        name: String,
        parent: Option<String>,
        kind: SymbolKind,
        node: Node<'_>,
        signature: String,
        flags: u8,
    ) -> u32 {
        super::push_raw_symbol(self.parsed, name, parent, kind, node, signature, flags)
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
            // Track static type from annotation (`const svc: BillingService = ...`) or `new BillingService(...)`.
            if let Some(ty_ann) = child.child_by_field_name("type") {
                let ty = extract_ts_type_name(self.text(ty_ann));
                if !ty.is_empty() {
                    self.var_types.insert(name.clone(), ty);
                }
            } else if let Some(v) = value {
                if v.kind() == "new_expression" {
                    if let Some(ctor) = v.child_by_field_name("constructor") {
                        let ty = extract_ts_type_name(self.text(ctor));
                        if !ty.is_empty() {
                            self.var_types.insert(name.clone(), ty);
                        }
                    }
                }
            }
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
                    if is_fn {
                        let saved = (!self.var_types.is_empty()).then(|| self.var_types.clone());
                        let saved_params = std::mem::take(&mut self.current_fn_params);
                        self.record_ts_param_types(v);
                        self.walk_node(v, Some(sym_idx), Some(&name), inherited_flags);
                        self.current_fn_params = saved_params;
                        if let Some(prev) = saved {
                            self.var_types = prev;
                        } else {
                            self.var_types.clear();
                        }
                    } else {
                        self.walk_node(v, Some(sym_idx), Some(&name), inherited_flags);
                    }
                }
            } else if let Some(v) = value {
                self.walk_node(v, enclosing_sym, parent_name, inherited_flags);
            }
        }
    }

    fn record_ts_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for child in params.children(&mut cursor) {
            if child.kind() == "identifier" {
                self.current_fn_params.push(self.text(child).to_owned());
                continue;
            }
            if !matches!(child.kind(), "required_parameter" | "optional_parameter") {
                continue;
            }
            let Some(pat) = child.child_by_field_name("pattern") else {
                continue;
            };
            if pat.kind() == "identifier" {
                let var = self.text(pat).to_owned();
                self.current_fn_params.push(var.clone());
                if let Some(ty_ann) = child.child_by_field_name("type") {
                    let ty = extract_ts_type_name(self.text(ty_ann));
                    if !ty.is_empty() {
                        self.var_types.insert(var, ty);
                    }
                }
            }
        }
    }

    fn is_test_call(&self, node: Node<'_>) -> bool {
        let Some(func) = node.child_by_field_name("function") else {
            return false;
        };
        matches!(self.text(func), "describe" | "it" | "test" | "suite")
    }

    /// Records class fields and constructor DI parameters (`@Injectable`, `@Inject`,
    /// `private readonly billing: BillingService`) for `this.<field>.method()` resolution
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

pub(super) fn extract_ts_type_name(raw: &str) -> String {
    let s = raw.trim().trim_start_matches(':').trim();
    let s = if let Some((outer, rest)) = s.split_once('<') {
        let outer = outer.trim();
        if matches!(outer, "Promise" | "Readonly" | "Partial" | "Required") {
            rest.trim_end_matches('>').trim()
        } else {
            outer
        }
    } else {
        s
    };
    let first = s
        .split(['|', '&', '['])
        .next()
        .unwrap_or(s)
        .trim()
        .rsplit('.')
        .next()
        .unwrap_or(s)
        .trim();
    if first.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && is_ident_name(first) {
        first.to_owned()
    } else {
        String::new()
    }
}

pub(super) fn join_route_path(prefix: &str, sub: &str) -> String {
    let p = prefix.trim().trim_matches('/');
    let s = sub.trim().trim_matches('/');
    match (p.is_empty(), s.is_empty()) {
        (true, true) => "/".to_owned(),
        (false, true) => format!("/{p}"),
        (true, false) => format!("/{s}"),
        (false, false) => format!("/{p}/{s}"),
    }
}

pub(super) fn is_ident_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
}

pub(super) fn is_http_route_method(name: &str) -> bool {
    matches!(
        name,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "all" | "use"
    )
}

pub(super) fn normalize_http_client_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    let path_part = if let Some(after_scheme) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    {
        let slash = after_scheme.find('/')?;
        &after_scheme[slash..]
    } else if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        trimmed
    } else {
        return None;
    };
    let clean = path_part
        .split(['?', '#'])
        .next()
        .unwrap_or(path_part)
        .trim_end_matches('/');
    if clean.len() > 1 && clean.starts_with('/') {
        Some(clean.to_owned())
    } else {
        None
    }
}

pub(super) fn is_tauri_wrapper_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.contains("invoke") && lower != "invoke" && lower != "invokewithtimeout")
        || lower.contains("tauri")
}

pub(super) fn is_noisy_dom_event(ev: &str) -> bool {
    matches!(
        ev.to_ascii_lowercase().as_str(),
        "click"
            | "dblclick"
            | "change"
            | "input"
            | "submit"
            | "keydown"
            | "keyup"
            | "keypress"
            | "focus"
            | "blur"
            | "scroll"
            | "resize"
            | "load"
            | "unload"
            | "beforeunload"
            | "domcontentloaded"
            | "mouseenter"
            | "mouseleave"
            | "mousemove"
            | "mousedown"
            | "mouseup"
            | "pointerdown"
            | "pointerup"
            | "error"
            | "close"
            | "data"
            | "end"
            | "finish"
            | "drain"
            | "exit"
            | "sigint"
            | "sigterm"
    )
}
