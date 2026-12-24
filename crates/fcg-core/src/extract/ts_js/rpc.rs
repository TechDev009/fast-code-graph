use tree_sitter::Node;

use crate::ir::{compact_signature, RawCall, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::{unquote, AstCtx};
use super::{is_ident_name, ExtractCtx};

impl<'a> ExtractCtx<'a> {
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

        self.handle_pair_function(pair, parent_name, inherited_flags)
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
