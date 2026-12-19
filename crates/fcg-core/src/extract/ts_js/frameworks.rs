use tree_sitter::Node;

use crate::ir::{compact_signature, ParsedFile, RawCall, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::unquote;
use super::{extract_ts_type_name, is_ident_name, join_route_path, ExtractCtx};

pub fn attach_nextjs_app_route(rel_path: &str, parsed: &mut ParsedFile) {
    let norm = rel_path.trim_start_matches("./");
    let after_app = if let Some(rest) = norm.strip_prefix("src/app/") {
        rest
    } else if let Some(rest) = norm.strip_prefix("app/") {
        rest
    } else {
        return;
    };
    let Some(dir_part) = after_app
        .strip_suffix("/route.ts")
        .or_else(|| after_app.strip_suffix("/route.tsx"))
        .or_else(|| after_app.strip_suffix("/route.js"))
        .or_else(|| after_app.strip_suffix("/route.mjs"))
    else {
        return;
    };

    let mut clean_segments: Vec<&str> = Vec::new();
    for seg in dir_part.split('/') {
        if seg.is_empty() || (seg.starts_with('(') && seg.ends_with(')')) {
            continue;
        }
        clean_segments.push(seg);
    }
    let route_path = format!("/{}", clean_segments.join("/"));

    let mut http_handlers: Vec<(String, u32)> = Vec::new();
    for sym in &parsed.symbols {
        if (sym.flags & SYM_FLAG_EXPORTED) != 0
            && matches!(
                sym.name.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
            )
        {
            http_handlers.push((sym.name.clone(), sym.line_start));
        }
    }
    if http_handlers.is_empty() {
        return;
    }
    let methods: Vec<&str> = http_handlers.iter().map(|(m, _)| m.as_str()).collect();
    let line = http_handlers[0].1;
    let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
    parsed.symbols.push(RawSymbol {
        name: route_path.clone(),
        parent: None,
        kind: SymbolKind::Route,
        line_start: line,
        line_end: line,
        signature: compact_signature(
            &format!("NEXT_ROUTE {route_path} ({})", methods.join(", ")),
            150,
        ),
        flags: SYM_FLAG_EXPORTED,
    });
    for (handler, hline) in http_handlers {
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver: None,
            callee: handler,
            line: hline,
        });
    }
}

/// Connects Next.js `middleware.{ts,js}` / `proxy.{ts,js}` `config.matcher` patterns to
/// their matched `nav:<path>` or `/api/...` routes so `fcg impact` and `fcg trace` surface
/// middleware that executes before route/page handlers.
pub fn attach_nextjs_middleware_routes(rel_path: &str, parsed: &mut ParsedFile, bytes: &[u8]) {
    let norm = rel_path.trim_start_matches("./");
    let is_mw_file = matches!(
        norm,
        "middleware.ts"
            | "middleware.js"
            | "src/middleware.ts"
            | "src/middleware.js"
            | "proxy.ts"
            | "proxy.js"
            | "src/proxy.ts"
            | "src/proxy.js"
    );
    if !is_mw_file {
        return;
    }
    let mw_sym = parsed
        .symbols
        .iter()
        .enumerate()
        .find(|(_, s)| {
            matches!(s.name.as_str(), "middleware" | "proxy")
                && matches!(s.kind, SymbolKind::Function | SymbolKind::Const)
        })
        .map(|(i, s)| {
            (
                u32::try_from(i).unwrap_or(u32::MAX),
                s.name.clone(),
                s.line_start,
            )
        });
    let Some((_, mw_name, mw_line)) = mw_sym else {
        return;
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    // Locate `matcher:` outside `//` line comments.
    let mut after_colon: Option<&str> = None;
    let mut search_from = 0usize;
    while let Some(rel_pos) = text[search_from..].find("matcher") {
        let pos = search_from + rel_pos;
        let line_start = text[..pos].rfind('\n').map_or(0, |n| n + 1);
        let prefix_on_line = text[line_start..pos].trim_start();
        let tail = &text[pos + "matcher".len()..];
        let trimmed_tail = tail.trim_start();
        if !prefix_on_line.starts_with("//") && trimmed_tail.starts_with(':') {
            after_colon = Some(trimmed_tail[1..].trim_start());
            break;
        }
        search_from = pos + "matcher".len();
    }
    let Some(after_colon) = after_colon else {
        return;
    };
    let snippet = if let Some(arr_start) = after_colon.find('[') {
        let Some(arr_end) = after_colon[arr_start..].find(']') else {
            return;
        };
        &after_colon[arr_start..arr_start + arr_end + 1]
    } else {
        after_colon.lines().next().unwrap_or("")
    };

    let mut matched_routes: Vec<String> = Vec::new();
    let mut scan = snippet;
    while let Some(q_idx) = scan.find(['"', '\'']) {
        let quote = scan.as_bytes()[q_idx] as char;
        let tail = &scan[q_idx + 1..];
        let Some(end_idx) = tail.find(quote) else {
            break;
        };
        let raw_pat = tail[..end_idx].trim();
        scan = &tail[end_idx + 1..];
        if !raw_pat.starts_with('/') || raw_pat.len() > 256 {
            continue;
        }
        // Strip Next.js wildcard suffixes like `/:path*` or `/(.*)` to get the base route prefix.
        let base = raw_pat
            .split("/:")
            .next()
            .unwrap_or(raw_pat)
            .split("/(")
            .next()
            .unwrap_or(raw_pat)
            .trim_end_matches('/');
        let clean = if base.is_empty() { "/" } else { base };
        let route_key = if clean == "/api" || clean.starts_with("/api/") {
            clean.to_owned()
        } else if let Some(nav) = crate::extract::normalize_nav_route(clean) {
            nav
        } else {
            continue;
        };
        if !matched_routes.contains(&route_key) && matched_routes.len() < 16 {
            matched_routes.push(route_key);
        }
    }

    for route_key in matched_routes {
        let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
        parsed.symbols.push(RawSymbol {
            name: route_key.clone(),
            parent: None,
            kind: SymbolKind::Route,
            line_start: mw_line,
            line_end: mw_line,
            signature: compact_signature(&format!("NEXT_MIDDLEWARE {route_key} -> {mw_name}"), 150),
            flags: SYM_FLAG_EXPORTED,
        });
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver: None,
            callee: mw_name.clone(),
            line: mw_line,
        });
    }
}

impl<'a> ExtractCtx<'a> {
    pub(super) fn collect_decorators<'n>(
        &self,
        node: Node<'n>,
        check_export_parent: bool,
    ) -> Vec<Node<'n>> {
        let mut out = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "decorator" {
                out.push(child);
            }
        }
        let mut prev = node.prev_named_sibling();
        while let Some(sib) = prev {
            if sib.kind() == "decorator" {
                out.push(sib);
                prev = sib.prev_named_sibling();
            } else {
                break;
            }
        }
        if check_export_parent {
            if let Some(parent) = node.parent() {
                if parent.kind() == "export_statement" {
                    let mut pcur = parent.walk();
                    for child in parent.children(&mut pcur) {
                        if child.kind() == "decorator" {
                            out.push(child);
                        }
                    }
                }
            }
        }
        out
    }

    fn parse_decorator(&self, dec: Node<'_>) -> Option<(String, Option<String>)> {
        let mut cursor = dec.walk();
        for child in dec.children(&mut cursor) {
            match child.kind() {
                "call_expression" => {
                    let func = child.child_by_field_name("function")?;
                    let name = self.text(func).trim().to_owned();
                    let arg = self.first_string_arg(child);
                    return Some((name, arg));
                }
                "identifier" => {
                    return Some((self.text(child).trim().to_owned(), None));
                }
                _ => {}
            }
        }
        None
    }

    pub(super) fn extract_nestjs_controller_prefix(&self, class_node: Node<'_>) -> Option<String> {
        for dec in self.collect_decorators(class_node, true) {
            if let Some((name, arg)) = self.parse_decorator(dec) {
                if name == "Controller" {
                    return Some(arg.unwrap_or_default());
                }
            }
        }
        None
    }

    pub(super) fn maybe_record_nestjs_method_route(
        &mut self,
        method_node: Node<'_>,
        method_name: &str,
    ) {
        let decorators = self.collect_decorators(method_node, false);
        if decorators.is_empty() {
            return;
        }
        let prefix = self.class_route_prefix.clone().unwrap_or_default();
        let line = Self::line_start(method_node);
        for dec in decorators {
            let Some((dec_name, arg)) = self.parse_decorator(dec) else {
                continue;
            };
            if !matches!(
                dec_name.as_str(),
                "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" | "All"
            ) {
                continue;
            }
            let sub = arg.as_deref().unwrap_or("");
            let full_path = join_route_path(&prefix, sub);
            let method_upper = dec_name.to_ascii_uppercase();
            let route_idx = self.push_symbol(
                full_path.clone(),
                None,
                SymbolKind::Route,
                method_node,
                compact_signature(
                    &format!("NEST_{method_upper} {full_path} -> {method_name}"),
                    150,
                ),
                SYM_FLAG_EXPORTED,
            );
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: method_name.to_owned(),
                line,
            });
        }
    }

    // -------------------------------------------------------------------------
    // GraphQL TS/JS Resolvers & tRPC Router Procedures (object literal pairs)
    // -------------------------------------------------------------------------

    pub(super) fn handle_object_pair(
        &mut self,
        pair: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) -> bool {
        let Some(key_node) = pair.child_by_field_name("key") else {
            return false;
        };
        let Some(val_node) = pair.child_by_field_name("value") else {
            return false;
        };
        let key = unquote(self.text(key_node));

        // 1. GraphQL resolver maps: `Query: { user: getUser, ... }`
        if matches!(key, "Query" | "Mutation" | "Subscription") && val_node.kind() == "object" {
            self.extract_graphql_resolver_map(key, val_node, parent_name, inherited_flags);
            return true;
        }

        // 2. tRPC router procedures: `getUser: publicProcedure.input(...).query(findUser)`
        if is_ident_name(key) && val_node.kind() == "call_expression" {
            if let Some(trpc_kind) = self.detect_trpc_procedure(val_node) {
                let route_name = format!("trpc:{key}");
                let line = Self::line_start(pair);
                let route_idx = self.push_symbol(
                    route_name,
                    None,
                    SymbolKind::Route,
                    pair,
                    compact_signature(
                        &format!("TRPC_{} {key}", trpc_kind.to_ascii_uppercase()),
                        150,
                    ),
                    SYM_FLAG_EXPORTED,
                );
                self.record_call_arg_handlers(val_node, route_idx, line);
                self.walk_node(val_node, Some(route_idx), parent_name, inherited_flags);
                let _ = enclosing_sym;
                return true;
            }
        }

        false
    }

    pub(super) fn extract_graphql_resolver_map(
        &mut self,
        op_type: &str,
        obj_node: Node<'_>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let mut cursor = obj_node.walk();
        for child in obj_node.children(&mut cursor) {
            match child.kind() {
                "pair" => {
                    let Some(k) = child.child_by_field_name("key") else {
                        continue;
                    };
                    let Some(v) = child.child_by_field_name("value") else {
                        continue;
                    };
                    let field = unquote(self.text(k));
                    if !is_ident_name(field) {
                        continue;
                    }
                    let line = Self::line_start(child);
                    let route_idx = self.push_symbol(
                        format!("gql:{op_type}.{field}"),
                        None,
                        SymbolKind::Route,
                        child,
                        compact_signature(&format!("GQL_RESOLVER {op_type}.{field}"), 150),
                        SYM_FLAG_EXPORTED,
                    );
                    match v.kind() {
                        "identifier" => {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(route_idx),
                                receiver: None,
                                callee: self.text(v).to_owned(),
                                line,
                            });
                        }
                        "member_expression" => {
                            if let Some(prop) = v.child_by_field_name("property") {
                                let recv = v.child_by_field_name("object").and_then(|o| {
                                    (o.kind() == "identifier").then(|| self.text(o).to_owned())
                                });
                                self.parsed.calls.push(RawCall {
                                    caller_sym_idx: Some(route_idx),
                                    receiver: recv,
                                    callee: self.text(prop).to_owned(),
                                    line,
                                });
                            }
                        }
                        _ => {
                            self.walk_node(v, Some(route_idx), parent_name, inherited_flags);
                        }
                    }
                }
                "method_definition" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let field = self.text(name_node).to_owned();
                        if is_ident_name(&field) {
                            let route_idx = self.push_symbol(
                                format!("gql:{op_type}.{field}"),
                                None,
                                SymbolKind::Route,
                                child,
                                compact_signature(&format!("GQL_RESOLVER {op_type}.{field}"), 150),
                                SYM_FLAG_EXPORTED,
                            );
                            self.walk_children(
                                child,
                                Some(route_idx),
                                parent_name,
                                inherited_flags,
                            );
                        }
                    }
                }
                "shorthand_property_identifier" => {
                    let field = self.text(child);
                    if is_ident_name(field) {
                        let line = Self::line_start(child);
                        let route_idx = self.push_symbol(
                            format!("gql:{op_type}.{field}"),
                            None,
                            SymbolKind::Route,
                            child,
                            compact_signature(&format!("GQL_RESOLVER {op_type}.{field}"), 150),
                            SYM_FLAG_EXPORTED,
                        );
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: field.to_owned(),
                            line,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn detect_trpc_procedure(&self, call_node: Node<'_>) -> Option<&'static str> {
        let func = call_node.child_by_field_name("function")?;
        if func.kind() != "member_expression" {
            return None;
        }
        let prop = self.text(func.child_by_field_name("property")?);
        let kind = match prop {
            "query" => "query",
            "mutation" => "mutation",
            "subscription" => "subscription",
            _ => return None,
        };
        let chain_text = self.text(func.child_by_field_name("object")?);
        if chain_text.contains("Procedure") || chain_text.contains(".procedure") {
            Some(kind)
        } else {
            None
        }
    }

    pub(super) fn maybe_record_trpc_client_call(
        &mut self,
        member_func: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(obj) = member_func.child_by_field_name("object") else {
            return;
        };
        if obj.kind() != "member_expression" {
            return;
        }
        let Some(proc_prop) = obj.child_by_field_name("property") else {
            return;
        };
        let proc_name = self.text(proc_prop);
        if !is_ident_name(proc_name) {
            return;
        }
        let mut root = obj;
        while root.kind() == "member_expression" {
            let Some(next) = root.child_by_field_name("object") else {
                break;
            };
            root = next;
        }
        let root_name = self.text(root).to_ascii_lowercase();
        if matches!(root_name.as_str(), "trpc" | "trpcclient" | "api" | "utils")
            || root_name.ends_with("trpc")
        {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: None,
                callee: format!("trpc:{proc_name}"),
                line,
            });
        }
    }

    // -------------------------------------------------------------------------
    // Nifra Framework Bridges
    //   1. Typed client: `api.users({ id: "42" }).get()` -> `"/users/:id"`
    //   2. Agent capabilities: `defineAgentCapability({ name, execute, ... })`
    //   3. Live refresh: `live("key")` <-> `publish("key")`
    // -------------------------------------------------------------------------

    pub(super) fn maybe_record_nifra_client_call(
        &mut self,
        member_func: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(mut cur) = member_func.child_by_field_name("object") else {
            return;
        };
        let mut segments: Vec<String> = Vec::new();
        let mut root_ident: Option<String> = None;

        for _ in 0..16 {
            match cur.kind() {
                "member_expression" => {
                    if let Some(prop) = cur.child_by_field_name("property") {
                        segments.push(self.text(prop).to_owned());
                    }
                    if let Some(obj) = cur.child_by_field_name("object") {
                        cur = obj;
                    } else {
                        break;
                    }
                }
                "call_expression" => {
                    let mut param_keys: Vec<String> = Vec::new();
                    if let Some(args) = cur.child_by_field_name("arguments") {
                        let mut acur = args.walk();
                        for arg in args.children(&mut acur) {
                            if arg.kind() == "object" {
                                let mut ocur = arg.walk();
                                for entry in arg.children(&mut ocur) {
                                    match entry.kind() {
                                        "pair" => {
                                            if let Some(k) = entry.child_by_field_name("key") {
                                                let key = unquote(self.text(k));
                                                if is_ident_name(key) {
                                                    param_keys.push(format!(":{key}"));
                                                }
                                            }
                                        }
                                        "shorthand_property_identifier" => {
                                            let key = self.text(entry);
                                            if is_ident_name(key) {
                                                param_keys.push(format!(":{key}"));
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                break;
                            }
                        }
                    }
                    for pk in param_keys.into_iter().rev() {
                        segments.push(pk);
                    }
                    let Some(callee) = cur.child_by_field_name("function") else {
                        break;
                    };
                    if callee.kind() == "member_expression" {
                        if let Some(prop) = callee.child_by_field_name("property") {
                            segments.push(self.text(prop).to_owned());
                        }
                        if let Some(obj) = callee.child_by_field_name("object") {
                            cur = obj;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                "identifier" => {
                    root_ident = Some(self.text(cur).to_owned());
                    break;
                }
                _ => break,
            }
        }

        if segments.is_empty() {
            return;
        }
        let Some(root) = root_ident else {
            return;
        };
        let root_lower = root.to_ascii_lowercase();
        if !matches!(root_lower.as_str(), "api" | "client")
            && !root_lower.ends_with("api")
            && !root_lower.ends_with("client")
        {
            return;
        }
        segments.reverse();
        let route_path = format!("/{}", segments.join("/"));
        self.parsed.calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver: None,
            callee: route_path,
            line,
        });
    }

    pub(super) fn maybe_record_nifra_capability(
        &mut self,
        call_node: Node<'_>,
        line: u32,
    ) -> Option<u32> {
        let args = call_node.child_by_field_name("arguments")?;
        let mut acur = args.walk();
        let obj = args.children(&mut acur).find(|c| c.kind() == "object")?;

        let mut cap_name: Option<String> = None;
        let mut handlers: Vec<(Option<String>, String)> = Vec::new();

        let mut ocur = obj.walk();
        for entry in obj.children(&mut ocur) {
            if entry.kind() != "pair" {
                continue;
            }
            let Some(k) = entry.child_by_field_name("key") else {
                continue;
            };
            let Some(v) = entry.child_by_field_name("value") else {
                continue;
            };
            let key = unquote(self.text(k));
            if key == "name" && v.kind() == "string" {
                let s = unquote(self.text(v));
                if !s.is_empty() {
                    cap_name = Some(s.to_owned());
                }
            } else if matches!(key, "execute" | "predict" | "reconcile") {
                if let Some((receiver, callee)) = self.extract_handler_target(v) {
                    handlers.push((receiver, callee));
                }
            }
        }

        let name = cap_name?;
        let cap_sym = format!("nifra:cap:{name}");
        let route_idx = self.push_symbol(
            cap_sym,
            None,
            SymbolKind::Route,
            call_node,
            compact_signature(&format!("NIFRA_CAPABILITY {name}"), 150),
            SYM_FLAG_EXPORTED,
        );
        for (recv, handler) in handlers {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: recv,
                callee: handler,
                line,
            });
        }
        Some(route_idx)
    }

    pub(super) fn maybe_record_nifra_live(
        &mut self,
        call_node: Node<'_>,
        parent_name: Option<&str>,
        line: u32,
    ) {
        let Some(key) = self.first_string_arg(call_node) else {
            return;
        };
        if key.is_empty() {
            return;
        }
        let live_sym = format!("nifra:live:{key}");
        let route_idx = self.push_symbol(
            live_sym,
            None,
            SymbolKind::Route,
            call_node,
            compact_signature(&format!("NIFRA_LIVE {key}"), 150),
            SYM_FLAG_EXPORTED,
        );
        if let Some(loader) = parent_name {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: loader.to_owned(),
                line,
            });
        }
    }

    pub(super) fn maybe_record_nifra_publish(
        &mut self,
        call_node: Node<'_>,
        enclosing_sym: Option<u32>,
        line: u32,
    ) {
        let Some(key) = self.first_string_arg(call_node) else {
            return;
        };
        if key.is_empty() {
            return;
        }
        self.parsed.calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver: None,
            callee: format!("nifra:live:{key}"),
            line,
        });
    }

    /// Extracts frontend navigation links (`<Link href="/..."/>`, `<NavLink to="/..."/>`,
    /// `<a href="/..."/>`, `<Navigate to="/..."/>`) and declarative React Router `<Route>` definitions.
    pub(super) fn handle_jsx_navigation(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let tag_name = self.text(name_node);
        let leaf_tag = tag_name.rsplit('.').next().unwrap_or(tag_name);
        let line = Self::line_start(node);

        // Emit component composition call edges for PascalCase JSX components
        // (e.g. `<Button />`, `<Dialog.Trigger />`) so `impact` and `trace` follow UI usage.
        if leaf_tag != "Fragment" && tag_name != "React.Fragment" {
            if let Some((root, member)) = tag_name.split_once('.') {
                let first_ok = root.bytes().next().is_some_and(|b| b.is_ascii_uppercase());
                if first_ok && !member.is_empty() {
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: Some(root.to_owned()),
                        callee: member.rsplit('.').next().unwrap_or(member).to_owned(),
                        line,
                    });
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: None,
                        callee: root.to_owned(),
                        line,
                    });
                }
            } else if tag_name
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_uppercase())
            {
                self.parsed.calls.push(RawCall {
                    caller_sym_idx: enclosing_sym,
                    receiver: None,
                    callee: tag_name.to_owned(),
                    line,
                });
            }
        }

        if leaf_tag == "Route" {
            let mut path_raw: Option<String> = None;
            let mut targets: Vec<String> = Vec::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() != "jsx_attribute" {
                    continue;
                }
                let Some((attr_name, attr_val)) = self.jsx_attr_pair(child) else {
                    continue;
                };
                match attr_name {
                    "path" => {
                        path_raw = self.extract_route_string(attr_val);
                    }
                    "element" | "Component" | "component" => {
                        self.collect_route_component_targets(attr_val, &mut targets, 0);
                    }
                    _ => {}
                }
            }
            if let Some(raw_path) = path_raw {
                if let Some(nav_key) = crate::extract::normalize_nav_route(&raw_path) {
                    let sig = if targets.is_empty() {
                        compact_signature(&format!("ROUTE {raw_path}"), 150)
                    } else {
                        compact_signature(
                            &format!("ROUTE {raw_path} -> {}", targets.join(", ")),
                            150,
                        )
                    };
                    let route_idx = self.push_symbol(
                        nav_key,
                        None,
                        SymbolKind::Route,
                        node,
                        sig,
                        SYM_FLAG_EXPORTED,
                    );
                    for target in targets {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: target,
                            line,
                        });
                    }
                }
            }
            return;
        }

        if matches!(
            leaf_tag,
            "Link" | "NavLink" | "NuxtLink" | "RouterLink" | "Navigate" | "Redirect" | "a"
        ) {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() != "jsx_attribute" {
                    continue;
                }
                let Some((attr_name, attr_val)) = self.jsx_attr_pair(child) else {
                    continue;
                };
                if matches!(attr_name, "href" | "to") {
                    if let Some(raw_path) = self.extract_route_string(attr_val) {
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
            }
        }
    }

    /// Detects React Router / Vue Router / TanStack Router route config objects:
    /// `{ path: "/settings", element: <SettingsPage /> }` or `{ path: "/settings", component: SettingsView }`.
    pub(super) fn maybe_record_route_config_object(&mut self, obj_node: Node<'_>) {
        let mut path_raw: Option<String> = None;
        let mut targets: Vec<String> = Vec::new();
        let mut cursor = obj_node.walk();
        for child in obj_node.children(&mut cursor) {
            if child.kind() != "pair" {
                continue;
            }
            let (Some(k), Some(v)) = (
                child.child_by_field_name("key"),
                child.child_by_field_name("value"),
            ) else {
                continue;
            };
            match unquote(self.text(k)) {
                "path" => {
                    path_raw = self.extract_route_string(v);
                }
                "element" | "Component" | "component" => {
                    self.collect_route_component_targets(v, &mut targets, 0);
                }
                _ => {}
            }
        }
        let Some(raw_path) = path_raw else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let Some(nav_key) = crate::extract::normalize_nav_route(&raw_path) else {
            return;
        };
        let line = Self::line_start(obj_node);
        let sig = compact_signature(&format!("ROUTE {raw_path} -> {}", targets.join(", ")), 150);
        let route_idx = self.push_symbol(
            nav_key,
            None,
            SymbolKind::Route,
            obj_node,
            sig,
            SYM_FLAG_EXPORTED,
        );
        for target in targets {
            self.parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver: None,
                callee: target,
                line,
            });
        }
    }

    fn jsx_attr_pair<'n>(&self, attr_node: Node<'n>) -> Option<(&'a str, Node<'n>)> {
        let mut name: Option<&'a str> = None;
        let mut value: Option<Node<'n>> = None;
        let mut cursor = attr_node.walk();
        for child in attr_node.children(&mut cursor) {
            match child.kind() {
                "property_identifier" | "jsx_namespace_name" if name.is_none() => {
                    name = Some(self.text(child));
                }
                "=" => {}
                _ if name.is_some() && value.is_none() => {
                    value = Some(child);
                }
                _ => {}
            }
        }
        Some((name?, value?))
    }

    fn collect_route_component_targets(&self, node: Node<'_>, out: &mut Vec<String>, depth: u8) {
        if depth > 6 || out.len() >= 4 {
            return;
        }
        match node.kind() {
            "identifier" => {
                let name = self.text(node);
                if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    && !out.iter().any(|existing| existing == name)
                {
                    out.push(name.to_owned());
                }
            }
            "jsx_self_closing_element" | "jsx_opening_element" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let raw = self.text(name_node);
                    let leaf = raw.rsplit('.').next().unwrap_or(raw);
                    if leaf.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && !out.iter().any(|existing| existing == leaf)
                    {
                        out.push(leaf.to_owned());
                    }
                }
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if out.len() >= 4 {
                        break;
                    }
                    self.collect_route_component_targets(child, out, depth + 1);
                }
            }
        }
    }

    pub(super) fn record_class_di_fields(&mut self, class_node: Node<'_>, class_sym_idx: u32) {
        let Some(body) = class_node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        for member in body.children(&mut cursor) {
            match member.kind() {
                "public_field_definition" | "property_definition" => {
                    let Some(name_node) = member.child_by_field_name("name") else {
                        continue;
                    };
                    let field_name = self.text(name_node).trim().to_owned();
                    let ty = member
                        .child_by_field_name("type")
                        .map(|t| extract_ts_type_name(self.text(t)))
                        .unwrap_or_default();
                    if !field_name.is_empty() && !ty.is_empty() {
                        self.class_field_types.insert(field_name, ty.clone());
                        let raw = self.text(member);
                        if raw.contains("@Inject") || raw.contains("readonly ") {
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(class_sym_idx),
                                receiver: None,
                                callee: ty,
                                line: Self::line_start(member),
                            });
                        }
                    }
                }
                "method_definition" => {
                    let is_ctor = member
                        .child_by_field_name("name")
                        .is_some_and(|n| self.text(n) == "constructor");
                    if !is_ctor {
                        continue;
                    }
                    let Some(params) = member.child_by_field_name("parameters") else {
                        continue;
                    };
                    let mut pcur = params.walk();
                    for param in params.children(&mut pcur) {
                        if !matches!(param.kind(), "required_parameter" | "optional_parameter") {
                            continue;
                        }
                        let Some(pat) = param.child_by_field_name("pattern") else {
                            continue;
                        };
                        let Some(ty_node) = param.child_by_field_name("type") else {
                            continue;
                        };
                        if pat.kind() != "identifier" {
                            continue;
                        }
                        let field_name = self.text(pat).to_owned();
                        let ty = extract_ts_type_name(self.text(ty_node));
                        if field_name.is_empty() || ty.is_empty() {
                            continue;
                        }
                        let raw_param = self.text(param);
                        let is_di_param = raw_param.contains("private ")
                            || raw_param.contains("protected ")
                            || raw_param.contains("public ")
                            || raw_param.contains("readonly ")
                            || raw_param.contains("@Inject");
                        if is_di_param {
                            self.class_field_types.insert(field_name, ty.clone());
                            self.parsed.calls.push(RawCall {
                                caller_sym_idx: Some(class_sym_idx),
                                receiver: None,
                                callee: ty,
                                line: Self::line_start(param),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// `@grpc/grpc-js` server registration: `server.addService(BillingServiceService, { chargeCard: handleCharge })`
    pub(super) fn maybe_record_grpc_add_service(&mut self, call_node: Node<'_>, line: u32) {
        let positional = super::super::call_positional_args(call_node);
        let (Some(svc_node), Some(impl_node)) = (positional.first(), positional.get(1)) else {
            return;
        };
        let svc_raw = self.text(*svc_node).trim();
        if impl_node.kind() != "object" {
            return;
        }
        let mut ocur = impl_node.walk();
        for entry in impl_node.children(&mut ocur) {
            match entry.kind() {
                "pair" => {
                    let (Some(k), Some(v)) = (
                        entry.child_by_field_name("key"),
                        entry.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    let rpc_name = unquote(self.text(k));
                    let Some(grpc_key) = crate::extract::grpc_route_key(svc_raw, rpc_name) else {
                        continue;
                    };
                    let route_idx = self.push_symbol(
                        grpc_key.clone(),
                        None,
                        SymbolKind::Route,
                        entry,
                        compact_signature(&format!("GRPC_HANDLER {grpc_key}"), 150),
                        SYM_FLAG_EXPORTED,
                    );
                    if v.kind() == "identifier" {
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: self.text(v).to_owned(),
                            line,
                        });
                    }
                }
                "shorthand_property_identifier" => {
                    let rpc_name = self.text(entry);
                    if let Some(grpc_key) = crate::extract::grpc_route_key(svc_raw, rpc_name) {
                        let route_idx = self.push_symbol(
                            grpc_key.clone(),
                            None,
                            SymbolKind::Route,
                            entry,
                            compact_signature(&format!("GRPC_HANDLER {grpc_key}"), 150),
                            SYM_FLAG_EXPORTED,
                        );
                        self.parsed.calls.push(RawCall {
                            caller_sym_idx: Some(route_idx),
                            receiver: None,
                            callee: rpc_name.to_owned(),
                            line,
                        });
                    }
                }
                _ => {}
            }
        }
    }
}
