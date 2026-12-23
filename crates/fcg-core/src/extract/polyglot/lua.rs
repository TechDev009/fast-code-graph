use tree_sitter::Node;

use crate::ir::{RawCall, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

use super::super::shared::{unquote, AstCtx};
use super::PolyCtx;

/// Methods every Lua string and file handle has.
const LUA_VALUE_METHODS: &[&str] = &[
    "byte", "close", "find", "flush", "format", "gmatch", "gsub", "len", "lines", "lower", "match",
    "read", "rep", "reverse", "seek", "sub", "upper", "write",
];

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_lua(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let raw = self.text(name_node).trim();
                    let (owner, fn_name) = if let Some((p, m)) = raw.rsplit_once(':') {
                        (Some(p.trim()), m.trim())
                    } else if let Some((p, m)) = raw.rsplit_once('.') {
                        (Some(p.trim()), m.trim())
                    } else {
                        (parent_name, raw)
                    };
                    if !fn_name.is_empty() {
                        let is_local = self.text(node).trim_start().starts_with("local ");
                        let is_test = fn_name.starts_with("test_");
                        let flags = inherited_flags
                            | if is_local { 0 } else { SYM_FLAG_EXPORTED }
                            | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                        let kind = if owner.is_some() {
                            SymbolKind::Method
                        } else {
                            SymbolKind::Function
                        };
                        let idx = self.push_symbol(
                            fn_name.to_owned(),
                            owner.map(str::to_owned),
                            kind,
                            node,
                            flags,
                        );
                        self.walk_children(node, Some(idx), owner, flags);
                        return;
                    }
                }
            }
            "function_call" => {
                if let Some(func) = node.child_by_field_name("name") {
                    let callee = self.text(func).trim();
                    if callee == "require" {
                        if let Some(args) = node.child_by_field_name("arguments") {
                            let raw_arg = self
                                .text(args)
                                .trim()
                                .trim_matches(|c| c == '(' || c == ')');
                            let spec = unquote(raw_arg.trim());
                            if !spec.is_empty() {
                                let ns = lua_require_alias(node, self.src);
                                self.push_import(spec.to_owned(), Vec::new(), ns, node);
                            }
                        }
                    }
                    if self.on_a_module_member(func) {
                        // Which function that value holds is not written here.
                    } else if func.kind() == "method_index_expression" {
                        let caller = (enclosing_sym, parent_name);
                        self.record_lua_method_call(func, caller, Self::line_start(node));
                    } else {
                        self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                    }
                }
            }
            "assignment_statement" => {
                self.walk_lua_assignment(node, enclosing_sym, parent_name, inherited_flags);
                return;
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    /// `mod.thing.f()` calls on a value the module holds, not a function of the module.
    fn on_a_module_member(&self, func: Node<'_>) -> bool {
        func.child_by_field_name("table")
            .and_then(|table| self.text(table).split_once('.'))
            .is_some_and(|(root, _)| {
                self.parsed
                    .imports
                    .iter()
                    .any(|i| i.namespace.as_deref() == Some(root.trim()))
            })
    }

    /// `M.name = function` and `local name = function` declare a function, as `function M.name` does.
    fn walk_lua_assignment(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        let statement = node.parent().filter(|p| p.kind() == "variable_declaration");
        let mut cursor = node.walk();
        let lists: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        let [targets, values] = lists[..] else {
            self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
            return;
        };
        self.walk_children(targets, enclosing_sym, parent_name, inherited_flags);
        for (at, value) in values.named_children(&mut values.walk()).enumerate() {
            let target = u32::try_from(at)
                .ok()
                .and_then(|at| targets.named_child(at))
                .map(|t| self.text(t).trim().to_owned())
                .filter(|t| value.kind() == "function_definition" && !t.contains(['[', '(', ':']));
            let Some(target) = target else {
                self.walk_lua(value, enclosing_sym, parent_name, inherited_flags);
                continue;
            };
            let (owner, name) = match target.rsplit_once('.') {
                Some(("self", name)) => (parent_name, name),
                Some((owner, name)) => (Some(owner), name),
                None => (None, target.as_str()),
            };
            let flags = inherited_flags
                | if statement.is_some() {
                    0
                } else {
                    SYM_FLAG_EXPORTED
                }
                | if name.starts_with("test_") {
                    SYM_FLAG_IS_TEST
                } else {
                    0
                };
            let kind = if owner.is_some() {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            };
            let declared = statement.unwrap_or(node);
            let idx = self.push_symbol(
                name.to_owned(),
                owner.map(str::to_owned),
                kind,
                declared,
                flags,
            );
            self.walk_children(value, Some(idx), owner, flags);
        }
    }

    fn record_lua_method_call(
        &mut self,
        func: Node<'_>,
        (enclosing_sym, parent_name): (Option<u32>, Option<&str>),
        line: u32,
    ) {
        let (Some(table), Some(method)) = (
            func.child_by_field_name("table"),
            func.child_by_field_name("method"),
        ) else {
            return;
        };
        let written = self.text(table).trim();
        let callee = self.text(method).trim().to_owned();
        // A string's or file handle's own method, on a local value, names nothing in the repository.
        let local_value = written != "self"
            && !written.starts_with(|c: char| c.is_ascii_uppercase())
            && !self
                .parsed
                .imports
                .iter()
                .any(|i| i.namespace.as_deref() == Some(written));
        if local_value && LUA_VALUE_METHODS.contains(&callee.as_str()) {
            return;
        }
        // A Lua table is no class symbol, so `self` is named here for the link to find it.
        let receiver = Some(match (written, parent_name) {
            ("self", Some(owner)) => owner.to_owned(),
            _ => self.normalize_generic_receiver(written),
        });
        self.parsed.calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver,
            callee,
            line,
        });
    }
}

fn lua_require_alias(call: Node<'_>, src: &[u8]) -> Option<String> {
    let mut cur = call.parent();
    while let Some(parent) = cur {
        if parent.kind() == "assignment_statement" {
            let txt = parent.utf8_text(src).ok()?;
            let lhs = txt.split_once('=')?.0;
            let name = lhs.split_whitespace().last()?.trim();
            return (!name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .then(|| name.to_owned());
        }
        cur = parent.parent();
    }
    None
}
