//! Call sites in Rust, including those the grammar leaves inside macro arguments.

use tree_sitter::Node;

use super::rust::{simple_type_name, RustExtractCtx};
use super::rust_macros::{token_calls, TokenReceiver};
use super::shared::AstCtx;
use crate::ir::{compact_signature, RawCall, RawImport, SymbolKind, SYM_FLAG_EXPORTED};

impl RustExtractCtx<'_> {
    pub(super) fn record_field_types(&mut self, node: Node<'_>, owner: &str) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let generics = node
            .child_by_field_name("type_parameters")
            .map(|p| self.text(p));
        let mut cursor = body.walk();
        for field in body.named_children(&mut cursor) {
            let (Some(name), Some(ty)) = (
                field.child_by_field_name("name"),
                field.child_by_field_name("type"),
            ) else {
                continue;
            };
            let leaf = derefed_type_name(self.text(ty));
            // A type parameter names no type.
            let generic = generics.is_some_and(|list| {
                list.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| word == leaf)
            });
            if !leaf.is_empty() && !generic {
                let key = (owner.to_owned(), self.text(name).to_owned());
                self.field_types.insert(key, leaf);
            }
        }
    }

    fn self_field_type(&self, value: Node<'_>, owner: Option<&str>) -> Option<String> {
        let on_self = value.child_by_field_name("value")?.kind() == "self";
        let field = value.child_by_field_name("field").filter(|_| on_self)?;
        let key = (owner?.to_owned(), self.text(field).to_owned());
        self.field_types.get(&key).cloned()
    }

    pub(super) fn handle_call(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
    ) {
        let Some(func) = node.child_by_field_name("function") else {
            return;
        };
        // `value.method::<T>()` wraps the callee it names.
        let func = match func.kind() {
            "generic_function" => func.child_by_field_name("function").unwrap_or(func),
            _ => func,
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
                    self.record_module_path(recv, line);
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: Some(simple_type_name(recv)),
                        callee: callee.to_owned(),
                        line,
                    });
                }
            }
            "field_expression" => {
                let receiver = func.child_by_field_name("value").and_then(|v| {
                    if v.kind() == "self" {
                        parent_name
                            .map(str::to_owned)
                            .or_else(|| Some("self".to_owned()))
                    } else if v.kind() == "identifier" {
                        let raw = self.text(v);
                        Some(
                            self.var_types
                                .get(raw)
                                .cloned()
                                .unwrap_or_else(|| raw.to_owned()),
                        )
                    } else {
                        // `a.b().c()` is still a member call: with no receiver it would resolve
                        // like a bare `c()`.
                        let last = v.child_by_field_name("field").map(|f| self.text(f));
                        let declared = self.self_field_type(v, parent_name);
                        Some(declared.unwrap_or_else(|| last.unwrap_or("<expr>").to_owned()))
                    }
                });
                if let Some(field) = func.child_by_field_name("field") {
                    let field_name = self.text(field);
                    let mut tauri_handled = false;
                    if field_name == "route" {
                        self.maybe_record_axum_route(node, line);
                    } else if matches!(field_name, "emit" | "emit_to" | "listen" | "once") {
                        tauri_handled =
                            self.maybe_record_tauri_event(node, field_name, enclosing_sym, line);
                    }
                    // A Tauri event is already recorded as `tauri:event:<name>`; recording it again as
                    // `event:<name>` would double every edge.
                    if !tauri_handled {
                        crate::extract::framework::record_polyglot_event_call(
                            self.src,
                            node,
                            field_name,
                            enclosing_sym,
                            self.parsed,
                        );
                    }
                    // Tonic gRPC client call: `billing_client.charge_card(req)` -> `grpc:BillingService.ChargeCard`
                    if let Some(ref recv_ty) = receiver {
                        if recv_ty.ends_with("Client")
                            && !matches!(field_name, "connect" | "with_interceptor" | "clone")
                        {
                            if let Some(grpc_key) =
                                crate::extract::grpc_route_key(recv_ty, field_name)
                            {
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: enclosing_sym,
                                    receiver: None,
                                    callee: grpc_key,
                                    line,
                                });
                            }
                        }
                    }
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver,
                        callee: field_name.to_owned(),
                        line,
                    });
                }
            }
            _ => {}
        }
    }
    pub(super) fn handle_macro_calls(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
    ) {
        for call in token_calls(node) {
            let receiver = match call.receiver {
                TokenReceiver::Bare => None,
                TokenReceiver::Member(value) => Some(value.map_or_else(
                    || "<expr>".to_owned(),
                    |v| {
                        let raw = self.text(v);
                        match (v.kind(), parent_name) {
                            ("self", Some(parent)) => parent.to_owned(),
                            _ => self
                                .var_types
                                .get(raw)
                                .map_or(raw, String::as_str)
                                .to_owned(),
                        }
                    },
                )),
                TokenReceiver::Path(first, last) => {
                    let path = &self.src[first.start_byte()..last.end_byte()];
                    if let Ok(path) = std::str::from_utf8(path) {
                        self.record_module_path(path, Self::line_start(call.name));
                    }
                    Some(self.text(last).to_owned())
                }
            };
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver,
                callee: self.text(call.name).to_owned(),
                line: Self::line_start(call.name),
            });
        }
    }

    fn maybe_record_tauri_event(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        enclosing_sym: Option<u32>,
        line: u32,
    ) -> bool {
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return false;
        };
        let mut cursor = args.walk();
        let mut ev_name: Option<String> = None;
        for arg in args.children(&mut cursor) {
            if arg.kind() == "string_literal" {
                let s = self.text(arg).trim().trim_matches('"');
                if !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
                {
                    ev_name = Some(s.to_owned());
                }
                break;
            }
        }
        let Some(ev) = ev_name else {
            return false;
        };
        let event_sym = format!("tauri:event:{ev}");
        if matches!(method, "listen" | "once") {
            let _ = self.push_symbol_with_sig(
                event_sym,
                None,
                SymbolKind::Route,
                call_node,
                compact_signature(&format!("TAURI_EVENT {ev}"), 150),
                SYM_FLAG_EXPORTED,
            );
        } else {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: event_sym,
                line,
            });
        }
        true
    }

    fn maybe_record_axum_route(&mut self, call_node: Node<'_>, line: u32) {
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let mut route_path: Option<String> = None;
        let mut handlers: Vec<(String, String)> = Vec::new();
        for arg in args.children(&mut cursor) {
            if route_path.is_none() {
                if arg.kind() == "string_literal" {
                    let s = self.text(arg).trim().trim_matches('"');
                    if s.starts_with('/') {
                        route_path = Some(s.to_owned());
                    } else {
                        return;
                    }
                }
                continue;
            }
            self.collect_axum_handlers(arg, &mut handlers);
        }
        let Some(route_path) = route_path else {
            return;
        };
        let sig = if handlers.is_empty() {
            format!("ROUTE {route_path}")
        } else {
            let parts: Vec<String> = handlers
                .iter()
                .map(|(m, h)| format!("{m} -> {h}"))
                .collect();
            compact_signature(&format!("{route_path} ({})", parts.join(", ")), 150)
        };
        let route_idx = self.push_symbol_with_sig(
            route_path,
            None,
            SymbolKind::Route,
            call_node,
            sig,
            SYM_FLAG_EXPORTED,
        );
        for (_, handler) in handlers {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: handler,
                line,
            });
        }
    }

    fn collect_axum_handlers(&self, node: Node<'_>, out: &mut Vec<(String, String)>) {
        if node.kind() == "call_expression" {
            if let Some(func) = node.child_by_field_name("function") {
                let method_name = match func.kind() {
                    "identifier" => self.text(func),
                    "scoped_identifier" => self
                        .text(func)
                        .rsplit_once("::")
                        .map_or("", |(_, leaf)| leaf),
                    "field_expression" => func
                        .child_by_field_name("field")
                        .map_or("", |f| self.text(f)),
                    _ => "",
                };
                if matches!(
                    method_name,
                    "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "any"
                ) {
                    if let Some(args) = node.child_by_field_name("arguments") {
                        let mut c = args.walk();
                        for arg in args.children(&mut c) {
                            match arg.kind() {
                                "identifier" => {
                                    out.push((
                                        method_name.to_ascii_uppercase(),
                                        self.text(arg).to_owned(),
                                    ));
                                    break;
                                }
                                "scoped_identifier" => {
                                    let txt = self.text(arg);
                                    let leaf = txt.rsplit("::").next().unwrap_or(txt);
                                    out.push((method_name.to_ascii_uppercase(), leaf.to_owned()));
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.collect_axum_handlers(child, out);
        }
    }

    /// `crate::task::coop::poll()` depends on `coop` as much as a `use` of it would.
    fn record_module_path(&mut self, path: &str, line: u32) {
        if path == "crate" {
            if !self.parsed.imports.iter().any(|i| i.specifier == path) {
                self.parsed.imports.push(RawImport {
                    specifier: path.to_owned(),
                    names: Vec::new(),
                    namespace: Some(path.to_owned()),
                    line,
                    is_type_only: false,
                });
            }
            return;
        }
        let Some((prefix, last)) = path.rsplit_once("::") else {
            return;
        };
        if !last.starts_with(|c: char| c.is_ascii_lowercase()) || path.contains('<') {
            return;
        }
        let names = vec![(last.to_owned(), last.to_owned())];
        let known = |i: &RawImport| i.specifier == prefix && i.names == names;
        if !self.parsed.imports.iter().any(known) {
            self.parsed.imports.push(RawImport {
                specifier: prefix.to_owned(),
                names,
                namespace: None,
                line,
                is_type_only: false,
            });
        }
    }
}

/// The type whose methods a value of `written` offers: what `&`, `Box`, `Rc`, `Arc` and `Pin`
/// deref to. `Option` or `Vec` keep their own.
fn derefed_type_name(written: &str) -> String {
    let mut ty = written.trim_start_matches('&').trim();
    if ty.starts_with('\'') {
        ty = ty.split_once(' ').map_or(ty, |(_, rest)| rest);
    }
    ty = ty.trim_start_matches("mut ").trim_start_matches("dyn ");
    match ty.split_once('<') {
        Some(("Box" | "Rc" | "Arc" | "Pin", inner)) => {
            derefed_type_name(inner.strip_suffix('>').unwrap_or(inner))
        }
        _ => simple_type_name(ty),
    }
}
