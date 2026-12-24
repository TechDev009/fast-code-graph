use tree_sitter::{Node, Parser};

use crate::ir::{RawCall, RawImport, RawTypeRef, SymbolKind, SYM_FLAG_EXPORTED};

use super::super::shared::{unquote, AstCtx};
use super::PolyCtx;

/// The stand-in type for every RSpec example, which `config.include` mixes modules into.
pub(crate) const RSPEC_EXAMPLES: &str = "rspec-examples";

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_ruby(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "method" | "singleton_method" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    self.record_ruby_builder(node, &name, parent_name);
                    self.push_fn_and_walk(
                        name,
                        parent_name,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    return;
                }
            }
            "class" | "module" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = self.text(n).to_owned();
                    let kind = if node.kind() == "module" {
                        SymbolKind::Module
                    } else {
                        SymbolKind::Class
                    };
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    if node.kind() == "class" {
                        if let Some(sup) = node.child_by_field_name("superclass") {
                            let raw = self.text(sup).trim().trim_start_matches('<').trim();
                            // `A::B` keeps `A`, joined by `.`: `::` means a Rust impl and its trait.
                            let written = raw.trim_start_matches("::").replace("::", ".");
                            if !written.is_empty()
                                && written
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
                            {
                                self.parsed.type_refs.push(RawTypeRef {
                                    source_sym_idx: Some(idx),
                                    target_name: written,
                                    is_implements: false,
                                    line: Self::line_start(sup),
                                });
                            }
                        }
                    }
                    let prev = std::mem::take(&mut self.class_scope);
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    self.class_scope = prev;
                    return;
                }
            }
            "assignment" => {
                if let (Some(lhs), Some(rhs)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    if matches!(lhs.kind(), "identifier" | "instance_variable")
                        && rhs.kind() == "call"
                        && rhs.child_by_field_name("method").map(|m| self.text(m)) == Some("new")
                    {
                        if let Some(recv) = rhs.child_by_field_name("receiver") {
                            self.record_var_or_field(
                                lhs.kind() == "instance_variable",
                                self.text(lhs),
                                self.text(recv),
                            );
                        }
                    }
                }
            }
            "call" => {
                if let Some(method) = node.child_by_field_name("method") {
                    let mname = self.text(method);
                    if mname == "require" || mname == "require_relative" {
                        if let Some(args) = node.child_by_field_name("arguments") {
                            let spec =
                                unquote(self.text(args).trim_matches(|c| c == '(' || c == ')'))
                                    .to_owned();
                            if !spec.is_empty() {
                                let prefixed =
                                    if mname == "require_relative" && !spec.starts_with('.') {
                                        format!("./{spec}")
                                    } else {
                                        spec
                                    };
                                self.parsed.imports.push(RawImport {
                                    specifier: prefixed,
                                    names: Vec::new(),
                                    namespace: None,
                                    line: Self::line_start(node),
                                    is_type_only: false,
                                });
                            }
                        }
                        return;
                    }
                    if mname == "include" {
                        self.record_ruby_mixin(node, enclosing_sym);
                    }
                    self.maybe_record_rails_route(node, mname);
                    let recv = node.child_by_field_name("receiver").map(|r| {
                        let raw = self.text(r).trim();
                        self.normalize_generic_receiver(raw)
                    });
                    // `a.name = x` calls the setter `name=`, not `name`.
                    let written_to = node.parent().is_some_and(|p| {
                        p.kind() == "assignment" && p.child_by_field_name("left") == Some(node)
                    });
                    let setter = if written_to { "=" } else { "" };
                    self.parsed.calls.push(RawCall {
                        caller_sym_idx: enclosing_sym,
                        receiver: recv,
                        callee: format!("{mname}{setter}"),
                        line: Self::line_start(node),
                    });
                }
            }
            "heredoc_body" => self.record_ruby_eval(node, enclosing_sym),
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    /// Code in a `<<-RUBY` heredoc is evaluated as methods (`class_eval`), so its calls are real.
    fn record_ruby_eval(&mut self, body: Node<'_>, enclosing_sym: Option<u32>) {
        let mut cursor = body.walk();
        let parts: Vec<Node<'_>> = body.children(&mut cursor).collect();
        let Some(end) = parts.iter().find(|part| part.kind() == "heredoc_end") else {
            return;
        };
        if !self.text(*end).starts_with("RUBY") {
            return;
        }
        let start = body.start_byte();
        let mut code = self.src[start..end.start_byte()].to_vec();
        // `#{name}` becomes a placeholder name of the same length, keeping every line.
        for part in parts.iter().filter(|part| part.kind() == "interpolation") {
            let inside = &mut code[part.start_byte() - start..part.end_byte() - start];
            inside
                .iter_mut()
                .filter(|b| **b != b'\n')
                .for_each(|b| *b = b'x');
        }
        let mut parser = Parser::new();
        if parser
            .set_language(&tree_sitter_ruby::LANGUAGE.into())
            .is_err()
        {
            return;
        }
        let Some(tree) = parser.parse(&code, None) else {
            return;
        };
        let first_line = Self::line_start(body);
        let mut pending = vec![tree.root_node()];
        while let Some(node) = pending.pop() {
            let mut cursor = node.walk();
            pending.extend(node.named_children(&mut cursor));
            let method = node.child_by_field_name("method");
            let Some(method) = method.filter(|_| node.kind() == "call") else {
                continue;
            };
            let text = |n: Node<'_>| n.utf8_text(&code).unwrap_or_default().trim().to_owned();
            let receiver = node.child_by_field_name("receiver");
            self.parsed.calls.push(RawCall {
                caller_sym_idx: enclosing_sym,
                receiver: receiver.map(|r| self.normalize_generic_receiver(&text(r))),
                callee: text(method),
                line: first_line + u32::try_from(node.start_position().row).unwrap_or_default(),
            });
        }
    }

    /// A method ending in `X.new`, memoised or not, makes `name.f` a call of `X#f`.
    fn record_ruby_builder(&mut self, method: Node<'_>, name: &str, owner: Option<&str>) {
        let Some(mut last) = method.child_by_field_name("body").and_then(|body| {
            let last = body.named_child_count().checked_sub(1)?;
            body.named_child(u32::try_from(last).ok()?)
        }) else {
            return;
        };
        if matches!(last.kind(), "assignment" | "operator_assignment") {
            let Some(value) = last.child_by_field_name("right") else {
                return;
            };
            last = value;
        }
        if last.kind() != "call"
            || last.child_by_field_name("method").map(|m| self.text(m)) != Some("new")
        {
            return;
        }
        let built = last
            .child_by_field_name("receiver")
            .filter(|r| matches!(r.kind(), "constant" | "scope_resolution"));
        let Some(built) = built else {
            return;
        };
        let leaf = self.text(built).rsplit("::").next().unwrap_or_default();
        let fact = (
            owner.unwrap_or_default().to_owned(),
            name.to_owned(),
            leaf.to_owned(),
        );
        self.parsed.field_types.push(fact);
    }

    /// `include M` in a class or module, or `config.include M` for RSpec's examples.
    fn record_ruby_mixin(&mut self, node: Node<'_>, enclosing_sym: Option<u32>) {
        let within = enclosing_sym.filter(|&idx| {
            matches!(
                self.parsed.symbols[idx as usize].kind,
                SymbolKind::Class | SymbolKind::Module
            )
        });
        let configured = node.child_by_field_name("receiver").is_some();
        if (configured && !self.configures_rspec(node)) || (!configured && within.is_none()) {
            return;
        }
        let Some(arguments) = node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = arguments.walk();
        for module in arguments.named_children(&mut cursor) {
            if !matches!(module.kind(), "constant" | "scope_resolution") {
                continue;
            }
            let written = self
                .text(module)
                .trim_start_matches("::")
                .replace("::", ".");
            let (source_sym_idx, target_name) = if configured {
                // `::` here reads as "implemented by", the examples being the implementor.
                (None, format!("{RSPEC_EXAMPLES}::{written}"))
            } else {
                (within, written)
            };
            self.parsed.type_refs.push(RawTypeRef {
                source_sym_idx,
                target_name,
                is_implements: true,
                line: Self::line_start(module),
            });
        }
    }

    fn configures_rspec(&self, node: Node<'_>) -> bool {
        let mut outer = node.parent();
        while let Some(found) = outer {
            if found.kind() == "call"
                && found
                    .child_by_field_name("receiver")
                    .is_some_and(|r| self.text(r) == "RSpec")
                && found
                    .child_by_field_name("method")
                    .is_some_and(|m| self.text(m) == "configure")
            {
                return true;
            }
            outer = found.parent();
        }
        false
    }
}
