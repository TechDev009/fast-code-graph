use tree_sitter::Node;

use crate::ir::{compact_signature, RawCall, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::{unquote, AstCtx};
use super::PolyCtx;

/// The written-out end of a `source` path: what follows the last segment built at run time,
/// read from the script's folder. A path under the home directory is not a repository file.
fn sourced_path(word: &str) -> Option<&str> {
    let path = unquote(word);
    let first = path.split('/').next().unwrap_or_default();
    if first.starts_with('~') || matches!(first.trim_matches('"'), "$HOME" | "${HOME}") {
        return None;
    }
    let tail = match path.rfind(['$', '`', ')', '}', '"']) {
        Some(dynamic) => path[dynamic..].split_once('/')?.1,
        None => path,
    };
    (!tail.is_empty()).then_some(tail)
}

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_bash(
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
                        let argument = node.child_by_field_name("argument");
                        if let Some(spec) = argument.and_then(|arg| sourced_path(self.text(arg))) {
                            let spec = spec.to_owned();
                            self.push_import(spec, Vec::new(), None, node);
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

    pub(super) fn walk_html(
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

    pub(super) fn walk_css(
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
}
