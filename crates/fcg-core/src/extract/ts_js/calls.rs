use tree_sitter::Node;

use crate::ir::{compact_signature, RawCall, RawImport, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::unquote;
use super::{
    is_http_route_method, is_ident_name, is_noisy_dom_event, is_tauri_wrapper_name,
    normalize_http_client_path, DeferredWrapperCall, ExtractCtx,
};

impl<'a> ExtractCtx<'a> {
    pub(super) fn extract_handler_target(
        &self,
        node: Node<'_>,
    ) -> Option<(Option<String>, String)> {
        match node.kind() {
            "identifier" => {
                let name = self.text(node);
                (!matches!(name, "undefined" | "null" | "true" | "false"))
                    .then(|| (None, name.to_owned()))
            }
            "member_expression" => {
                let prop = node.child_by_field_name("property")?;
                let recv = node
                    .child_by_field_name("object")
                    .and_then(|o| (o.kind() == "identifier").then(|| self.text(o).to_owned()));
                Some((recv, self.text(prop).to_owned()))
            }
            _ => None,
        }
    }

    pub(super) fn record_call_arg_handlers(
        &mut self,
        call_node: Node<'_>,
        route_idx: u32,
        line: u32,
    ) {
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        for arg in args.children(&mut cursor) {
            if let Some((receiver, callee)) = self.extract_handler_target(arg) {
                self.parsed.calls.push(RawCall {
                    caller_sym_idx: Some(route_idx),
                    receiver,
                    callee,
                    line,
                });
            }
        }
    }

    pub(super) fn handle_call(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
    ) -> Option<u32> {
        let func_node = if node.kind() == "new_expression" {
            node.child_by_field_name("constructor")
        } else {
            node.child_by_field_name("function")
        };
        let func = func_node?;
        let line = Self::line_start(node);
        let mut route_enclosing: Option<u32> = None;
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
                    return None;
                }
                if matches!(callee.as_str(), "invoke" | "invokeWithTimeout") {
                    if let Some(cmd) = self.first_string_arg(node) {
                        if is_ident_name(&cmd) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: Some("__tauri__".to_owned()),
                                callee: cmd,
                                line,
                            });
                        }
                    } else if let Some(fn_name) = parent_name {
                        if let Some(arg0_ident) = self.first_ident_arg(node) {
                            if let Some(pidx) =
                                self.current_fn_params.iter().position(|p| p == &arg0_ident)
                            {
                                self.tauri_wrappers.insert(fn_name.to_owned(), pidx);
                            }
                        }
                    }
                } else if is_tauri_wrapper_name(&callee) {
                    if let Some(cmd) = self.first_string_arg(node) {
                        if is_ident_name(&cmd) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: Some("__tauri__".to_owned()),
                                callee: cmd,
                                line,
                            });
                        }
                    }
                } else if matches!(callee.as_str(), "addEventListener" | "dispatchEvent") {
                    if let Some(ridx) =
                        self.maybe_record_event_emitter(node, callee.as_str(), enclosing_sym, line)
                    {
                        route_enclosing = Some(ridx);
                    }
                } else if matches!(callee.as_str(), "emit" | "emitTo" | "listen" | "once") {
                    self.maybe_record_tauri_event(node, callee.as_str(), enclosing_sym, line);
                } else if callee == "defineAgentCapability" {
                    route_enclosing = self.maybe_record_nifra_capability(node, line);
                } else if callee == "live" {
                    self.maybe_record_nifra_live(node, parent_name, line);
                } else if callee == "publish" {
                    self.maybe_record_nifra_publish(node, enclosing_sym, line);
                } else if callee == "fetch" {
                    if let Some(raw_url) = self.first_route_arg(node) {
                        if let Some(api_path) = normalize_http_client_path(&raw_url) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: api_path,
                                line,
                            });
                        }
                    }
                } else if matches!(
                    callee.as_str(),
                    "navigate" | "redirect" | "permanentRedirect" | "goto" | "navigateTo"
                ) {
                    if let Some(raw_path) = self.first_route_arg(node) {
                        if let Some(nav_key) = crate::extract::normalize_nav_route(&raw_path) {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: enclosing_sym,
                                receiver: None,
                                callee: nav_key,
                                line,
                            });
                        }
                    }
                }
                if self.deferred_wrapper_calls.len() < 1_024
                    && !matches!(callee.as_str(), "invoke" | "invokeWithTimeout")
                    && !is_tauri_wrapper_name(&callee)
                {
                    let string_args = self.collect_positional_string_args(node, 4);
                    if string_args.iter().any(Option::is_some) {
                        self.deferred_wrapper_calls.push(DeferredWrapperCall {
                            caller_sym_idx: enclosing_sym,
                            callee: callee.clone(),
                            string_args,
                            line,
                        });
                    }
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
                    if o.kind() == "this" {
                        parent_name
                            .map(str::to_owned)
                            .or_else(|| Some("this".to_owned()))
                    } else if o.kind() == "identifier" {
                        let raw = self.text(o);
                        Some(
                            self.var_types
                                .get(raw)
                                .cloned()
                                .unwrap_or_else(|| raw.to_owned()),
                        )
                    } else if o.kind() == "member_expression" {
                        // Resolve DI field calls: `this.billingService.charge()` -> `BillingService`
                        let is_this = o
                            .child_by_field_name("object")
                            .is_some_and(|inner| inner.kind() == "this");
                        if is_this {
                            o.child_by_field_name("property")
                                .and_then(|p| self.class_field_types.get(self.text(p)).cloned())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });
                if let Some(prop) = func.child_by_field_name("property") {
                    let prop_name = self.text(prop);
                    if prop_name == "invoke" {
                        if let Some(cmd) = self.first_string_arg(node) {
                            if is_ident_name(&cmd) {
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: enclosing_sym,
                                    receiver: Some("__tauri__".to_owned()),
                                    callee: cmd,
                                    line,
                                });
                            }
                        }
                    } else if matches!(prop_name, "emit" | "emitTo" | "listen" | "once") {
                        self.maybe_record_tauri_event(node, prop_name, enclosing_sym, line);
                        if matches!(prop_name, "emit" | "once") {
                            if let Some(ridx) = self.maybe_record_event_emitter(
                                node,
                                prop_name,
                                enclosing_sym,
                                line,
                            ) {
                                route_enclosing = Some(ridx);
                            }
                        }
                    } else if matches!(
                        prop_name,
                        "on" | "addListener" | "addEventListener" | "subscribe" | "dispatchEvent"
                    ) {
                        if let Some(ridx) =
                            self.maybe_record_event_emitter(node, prop_name, enclosing_sym, line)
                        {
                            route_enclosing = Some(ridx);
                        }
                    } else if is_tauri_wrapper_name(prop_name) {
                        if let Some(cmd) = self.first_string_arg(node) {
                            if is_ident_name(&cmd) {
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: enclosing_sym,
                                    receiver: Some("__tauri__".to_owned()),
                                    callee: cmd,
                                    line,
                                });
                            }
                        }
                    } else if prop_name == "publish" {
                        self.maybe_record_nifra_publish(node, enclosing_sym, line);
                    } else if prop_name == "addService" && node.kind() == "call_expression" {
                        self.maybe_record_grpc_add_service(node, line);
                    }
                    // TS gRPC client stub call: `billingClient.chargeCard(...)` -> `grpc:BillingService.ChargeCard`
                    if node.kind() == "call_expression" {
                        if let Some(ref recv_ty) = receiver {
                            if recv_ty.ends_with("Client")
                                && !matches!(prop_name, "close" | "waitForReady" | "getChannel")
                            {
                                if let Some(grpc_key) =
                                    crate::extract::grpc_route_key(recv_ty, prop_name)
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
                    }
                    if node.kind() == "call_expression" && is_http_route_method(prop_name) {
                        let recv_is_http_client = receiver.as_deref().is_some_and(|r| {
                            let lower = r.to_ascii_lowercase();
                            matches!(lower.as_str(), "axios" | "ky" | "got" | "http" | "api")
                                || lower.ends_with("client")
                                || lower.ends_with("http")
                        });
                        if recv_is_http_client {
                            if let Some(raw_url) = self.first_route_arg(node) {
                                if let Some(api_path) = normalize_http_client_path(&raw_url) {
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: enclosing_sym,
                                        receiver: None,
                                        callee: api_path,
                                        line,
                                    });
                                }
                            }
                            if matches!(
                                prop_name,
                                "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
                            ) {
                                self.maybe_record_nifra_client_call(func, enclosing_sym, line);
                            }
                        } else if prop_name == "use" {
                            let skip_non_http = receiver.as_deref().is_some_and(|r| {
                                matches!(
                                    r.to_ascii_lowercase().as_str(),
                                    "react"
                                        | "vue"
                                        | "pinia"
                                        | "chai"
                                        | "dayjs"
                                        | "moment"
                                        | "i18next"
                                        | "unified"
                                        | "remark"
                                        | "rehype"
                                )
                            });
                            if !skip_non_http {
                                self.maybe_record_middleware_use(node);
                                if let Some(ridx) =
                                    self.maybe_record_http_route(node, prop_name, line)
                                {
                                    route_enclosing = Some(ridx);
                                }
                            }
                        } else if let Some(ridx) =
                            self.maybe_record_http_route(node, prop_name, line)
                        {
                            route_enclosing = Some(ridx);
                        } else if matches!(
                            prop_name,
                            "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
                        ) {
                            // Nifra typed client call: e.g. `api.users({ id: "42" }).get()`
                            self.maybe_record_nifra_client_call(func, enclosing_sym, line);
                        }
                    }
                    if node.kind() == "call_expression"
                        && matches!(prop_name, "push" | "replace" | "navigate" | "prefetch")
                    {
                        let recv_is_router = receiver.as_deref().is_some_and(|r| {
                            let lower = r.to_ascii_lowercase();
                            lower.contains("router")
                                || lower.contains("nav")
                                || lower.contains("history")
                                || lower.contains("location")
                        });
                        if recv_is_router {
                            if let Some(raw_path) = self.first_route_arg(node) {
                                if let Some(nav_key) =
                                    crate::extract::normalize_nav_route(&raw_path)
                                {
                                    self.parsed.calls.push(RawCall {
                                        caller_sym_idx: enclosing_sym,
                                        receiver: None,
                                        callee: nav_key,
                                        line,
                                    });
                                }
                            }
                        }
                    }
                    if node.kind() == "call_expression"
                        && matches!(
                            prop_name,
                            "useQuery"
                                | "useMutation"
                                | "useSuspenseQuery"
                                | "useInfiniteQuery"
                                | "mutate"
                                | "query"
                        )
                    {
                        self.maybe_record_trpc_client_call(func, enclosing_sym, line);
                    }
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver,
                        callee: prop_name.to_owned(),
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
        route_enclosing
    }

    pub(super) fn resolve_deferred_tauri_wrappers(&mut self) {
        if self.tauri_wrappers.is_empty() || self.deferred_wrapper_calls.is_empty() {
            return;
        }
        let calls = std::mem::take(&mut self.deferred_wrapper_calls);
        for call in calls {
            if let Some(&param_idx) = self.tauri_wrappers.get(&call.callee) {
                if let Some(Some(cmd)) = call.string_args.get(param_idx) {
                    if is_ident_name(cmd) {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: call.caller_sym_idx,
                            receiver: Some("__tauri__".to_owned()),
                            callee: cmd.clone(),
                            line: call.line,
                        });
                    }
                }
            }
        }
    }

    pub(super) fn first_ident_arg(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if matches!(child.kind(), "(" | ")" | ",") {
                continue;
            }
            if child.kind() == "identifier" {
                return Some(self.text(child).to_owned());
            }
            break;
        }
        None
    }

    fn collect_positional_string_args(
        &self,
        call_node: Node<'_>,
        max_args: usize,
    ) -> Vec<Option<String>> {
        let mut out = Vec::new();
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return out;
        };
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if matches!(child.kind(), "(" | ")" | ",") {
                continue;
            }
            if out.len() >= max_args {
                break;
            }
            if child.kind() == "string" {
                let s = unquote(self.text(child));
                out.push((!s.is_empty()).then(|| s.to_owned()));
            } else {
                out.push(None);
            }
        }
        out
    }

    fn maybe_record_middleware_use(&mut self, call_node: Node<'_>) {
        if self.file_middlewares.len() >= 32 {
            return;
        }
        let Some(args) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut prefix = String::new();
        let mut arg_idx = 0usize;
        let mut cursor = args.walk();
        for arg in args.children(&mut cursor) {
            if matches!(arg.kind(), "(" | ")" | ",") {
                continue;
            }
            if self.file_middlewares.len() >= 32 {
                break;
            }
            match arg.kind() {
                "string" if arg_idx == 0 => {
                    let s = unquote(self.text(arg));
                    if s.starts_with('/') && s.len() <= 256 {
                        prefix = s.trim_end_matches('/').to_owned();
                    }
                }
                "identifier" => {
                    let name = self.text(arg);
                    if !matches!(name, "undefined" | "null" | "true" | "false") {
                        self.file_middlewares
                            .push((prefix.clone(), name.to_owned()));
                    }
                }
                "member_expression" => {
                    if let Some(prop) = arg.child_by_field_name("property") {
                        let name = self.text(prop);
                        if !name.is_empty() {
                            self.file_middlewares
                                .push((prefix.clone(), name.to_owned()));
                        }
                    }
                }
                _ => {}
            }
            arg_idx += 1;
        }
    }

    /// Connects JS/TS EventEmitter / EventTarget / PubSub listeners (`on`, `once`, `addListener`,
    /// `addEventListener`, `subscribe`) and emitters (`emit`, `dispatchEvent`) via `event:<name>`.
    fn maybe_record_event_emitter(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        enclosing_sym: Option<u32>,
        line: u32,
    ) -> Option<u32> {
        let ev_name = if method == "dispatchEvent" {
            self.extract_custom_event_name(call_node)?
        } else {
            self.first_string_arg(call_node)?
        };
        let ev = ev_name.trim();
        if ev.is_empty() || ev.len() > 128 || is_noisy_dom_event(ev) {
            return None;
        }
        let event_sym = format!("event:{ev}");
        if matches!(method, "emit" | "dispatchEvent") {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: event_sym,
                line,
            });
            return None;
        }

        let route_idx = self.push_symbol(
            event_sym,
            None,
            SymbolKind::Route,
            call_node,
            compact_signature(&format!("EVENT_LISTENER {ev}"), 150),
            SYM_FLAG_EXPORTED,
        );
        self.record_call_arg_handlers(call_node, route_idx, line);
        Some(route_idx)
    }

    fn extract_custom_event_name(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if child.kind() == "new_expression" {
                if let Some(ev) = self.first_string_arg(child) {
                    return Some(ev);
                }
            } else if child.kind() == "string" {
                let s = unquote(self.text(child));
                if !s.is_empty() {
                    return Some(s.to_owned());
                }
            }
        }
        None
    }

    fn maybe_record_tauri_event(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(ev) = self.first_string_arg(call_node) else {
            return;
        };
        if !is_ident_name(&ev) {
            return;
        }
        let event_sym = format!("tauri:event:{ev}");
        if matches!(method, "listen" | "once") {
            let route_idx = self.push_symbol(
                event_sym,
                None,
                SymbolKind::Route,
                call_node,
                compact_signature(&format!("TAURI_EVENT {ev}"), 150),
                SYM_FLAG_EXPORTED,
            );
            if let Some(args) = call_node.child_by_field_name("arguments") {
                let mut cursor = args.walk();
                for arg in args.children(&mut cursor) {
                    if arg.kind() == "identifier" {
                        let name = self.text(arg);
                        if !matches!(name, "undefined" | "null" | "true" | "false") {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(route_idx),
                                receiver: None,
                                callee: name.to_owned(),
                                line,
                            });
                        }
                    }
                }
            }
        } else {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: event_sym,
                line,
            });
        }
    }

    fn maybe_record_http_route(
        &mut self,
        call_node: Node<'_>,
        method: &str,
        line: u32,
    ) -> Option<u32> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let mut route_path: Option<String> = None;
        let mut handlers: Vec<(Option<String>, String)> = Vec::new();
        for arg in args.children(&mut cursor) {
            if route_path.is_none() {
                if arg.kind() == "string" {
                    let s = unquote(self.text(arg));
                    if s.starts_with('/') {
                        route_path = Some(s.to_owned());
                    } else {
                        return None;
                    }
                }
                continue;
            }
            match arg.kind() {
                "identifier" => {
                    let name = self.text(arg);
                    if !matches!(name, "undefined" | "null" | "true" | "false") {
                        handlers.push((None, name.to_owned()));
                    }
                }
                "member_expression" => {
                    if let Some(prop) = arg.child_by_field_name("property") {
                        let recv = arg.child_by_field_name("object").and_then(|o| {
                            (o.kind() == "identifier").then(|| self.text(o).to_owned())
                        });
                        handlers.push((recv, self.text(prop).to_owned()));
                    }
                }
                _ => {}
            }
        }
        let route_path = route_path?;
        let mut matched_mws: Vec<String> = Vec::new();
        if method != "use" {
            for (prefix, mw) in &self.file_middlewares {
                if (prefix.is_empty()
                    || route_path == *prefix
                    || route_path.starts_with(&format!("{prefix}/")))
                    && !matched_mws.contains(mw)
                    && !handlers.iter().any(|(_, h)| h == mw)
                {
                    matched_mws.push(mw.clone());
                }
            }
        }
        let method_upper = method.to_ascii_uppercase();
        let sig = if handlers.is_empty() && matched_mws.is_empty() {
            format!("{method_upper} {route_path}")
        } else {
            let mut all_names: Vec<&str> = matched_mws.iter().map(String::as_str).collect();
            all_names.extend(handlers.iter().map(|(_, h)| h.as_str()));
            compact_signature(
                &format!("{method_upper} {route_path} -> {}", all_names.join(" -> ")),
                150,
            )
        };
        let route_sym_idx = self.push_symbol(
            route_path,
            None,
            SymbolKind::Route,
            call_node,
            sig,
            SYM_FLAG_EXPORTED,
        );
        for mw in matched_mws {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_sym_idx),
                receiver: None,
                callee: mw,
                line,
            });
        }
        for (recv, handler) in handlers {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_sym_idx),
                receiver: recv,
                callee: handler,
                line,
            });
        }
        Some(route_sym_idx)
    }

    // -------------------------------------------------------------------------
    // NestJS decorators (@Controller + @Get/@Post/@Put/@Patch/@Delete/@All)
    // -------------------------------------------------------------------------

    pub(super) fn first_string_arg(&self, call_node: Node<'_>) -> Option<String> {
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

    /// Extracts the first string or template-string route argument (e.g. `"/settings"` or `` `/users/${id}` ``).
    pub(super) fn first_route_arg(&self, call_node: Node<'_>) -> Option<String> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        for child in args.children(&mut cursor) {
            if let Some(route) = self.extract_route_string(child) {
                return Some(route);
            }
            if child.kind() == "object" {
                // Support `router.push({ pathname: "/settings" })` and `router.push({ path: "/settings" })`
                let mut ocur = child.walk();
                for entry in child.children(&mut ocur) {
                    if entry.kind() == "pair" {
                        if let (Some(k), Some(v)) = (
                            entry.child_by_field_name("key"),
                            entry.child_by_field_name("value"),
                        ) {
                            if matches!(unquote(self.text(k)), "pathname" | "path" | "to") {
                                if let Some(route) = self.extract_route_string(v) {
                                    return Some(route);
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Extracts a route string from a string literal, template string (replacing `${...}` with `:*`),
    /// or JSX expression container wrapping one.
    pub(super) fn extract_route_string(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "string" => {
                let s = unquote(self.text(node));
                (!s.is_empty()).then(|| s.to_owned())
            }
            "template_string" => {
                let raw = unquote(self.text(node));
                if raw.is_empty() {
                    return None;
                }
                // Replace `${...}` interpolations with `:*` so `/users/${id}` normalizes to `nav:/users/:*`.
                let mut out = String::with_capacity(raw.len());
                let mut rest = raw;
                while let Some(start) = rest.find("${") {
                    out.push_str(&rest[..start]);
                    out.push_str(":*");
                    if let Some(end) = rest[start + 2..].find('}') {
                        rest = &rest[start + 2 + end + 1..];
                    } else {
                        rest = "";
                        break;
                    }
                }
                out.push_str(rest);
                (!out.is_empty()).then_some(out)
            }
            "jsx_expression" => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if matches!(child.kind(), "{" | "}") {
                        continue;
                    }
                    if let Some(route) = self.extract_route_string(child) {
                        return Some(route);
                    }
                }
                None
            }
            _ => None,
        }
    }
}
