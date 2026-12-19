use tree_sitter::Node;

use crate::ir::{compact_signature, RawCall, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::unquote;
use super::{simple_java_or_go_type, PolyCtx};

impl<'a> PolyCtx<'a> {
    pub(super) fn maybe_record_python_routes(&mut self, decorated_node: Node<'_>) {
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

    pub(super) fn maybe_record_django_route(&mut self, call_node: Node<'_>) {
        let Some(func) = call_node.child_by_field_name("function") else {
            return;
        };
        let func_txt = self.text(func);
        let leaf = func_txt.rsplit('.').next().unwrap_or(func_txt);
        if !matches!(leaf, "path" | "re_path" | "url") {
            return;
        }
        let positional = super::super::call_positional_args(call_node);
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

    pub(super) fn maybe_record_go_route(&mut self, call_node: Node<'_>) {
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
        let positional = super::super::call_positional_args(call_node);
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

    pub(super) fn maybe_record_rails_route(&mut self, call_node: Node<'_>, method: &str) {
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

    pub(super) fn extract_spring_class_prefix(&self, class_node: Node<'_>) -> Option<String> {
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

    pub(super) fn maybe_record_spring_routes(&mut self, method_node: Node<'_>, handler: &str) {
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

    pub(super) fn maybe_record_laravel_route(&mut self, call_node: Node<'_>) {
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

    pub(super) fn record_go_param_types(&mut self, fn_node: Node<'_>) {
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

    pub(super) fn record_go_short_var_client(&mut self, node: Node<'_>) {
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

    pub(super) fn maybe_record_go_grpc_client_call(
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
    pub(super) fn record_java_di_fields(&mut self, class_node: Node<'_>, class_sym_idx: u32) {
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

    pub(super) fn record_java_param_types(&mut self, method_node: Node<'_>) {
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
