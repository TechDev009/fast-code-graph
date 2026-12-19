use tree_sitter::Node;

use crate::ir::{compact_signature, RawCall, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::{unquote, AstCtx};
use super::ExtractCtx;

impl<'a> ExtractCtx<'a> {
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
}
