use std::collections::HashSet;

use tree_sitter::Node;

use crate::ir::{
    ParsedFile, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_ON_OBJECT, SYM_FLAG_SCRIPT_GLOBAL,
};

use super::super::shared::AstCtx;
use super::{is_ident_name, ExtractCtx};

impl ExtractCtx<'_> {
    /// `kit.run = function () {}` and `Box.prototype.open = () => {}` declare functions too.
    pub(super) fn handle_property_function(
        &mut self,
        node: Node<'_>,
        parent_name: Option<&str>,
        flags: u8,
    ) -> bool {
        let (Some(left), Some(value)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return false;
        };
        if left.kind() != "member_expression" || !is_function_value(value) {
            return false;
        }
        let (Some(object), Some(property)) = (
            left.child_by_field_name("object"),
            left.child_by_field_name("property"),
        ) else {
            return false;
        };
        let name = self.text(property).to_owned();
        let written = self.text(object);
        // `this.f =` outside every function, like `window.f =`, declares a script's global.
        let global = matches!(written, "window" | "globalThis")
            || written == "this" && !is_inside_a_function(node);
        let owner = if global { None } else { owner_of(written) };
        // Otherwise `this.x =` is a field of one instance, and `module.exports =` names no function.
        if !global && owner.is_none() || (written == "module" && name == "exports") {
            return false;
        }
        let owner = owner.filter(|owner| !matches!(*owner, "exports" | "module"));
        let flags = flags | if global { SYM_FLAG_SCRIPT_GLOBAL } else { 0 };
        let kind = if owner.is_some() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let owner = owner.map(str::to_owned);
        let inner = owner.clone();
        let sig = self.sig_before_body(value);
        let sym = self.push_symbol(name, owner, kind, node, sig, flags | SYM_FLAG_EXPORTED);
        self.walk_function_value(value, sym, inner.as_deref().or(parent_name), flags);
        true
    }

    /// `_.extend(View.prototype, { render: function () {} })` and `var Box = { open: () => {} }`
    /// declare methods, as `render() {}` in the same place would.
    pub(super) fn handle_pair_function(
        &mut self,
        pair: Node<'_>,
        parent_name: Option<&str>,
        flags: u8,
    ) -> bool {
        let (Some(key), Some(value)) = (
            pair.child_by_field_name("key"),
            pair.child_by_field_name("value"),
        ) else {
            return false;
        };
        let name = self.text(key).to_owned();
        if !is_function_value(value) || !is_ident_name(&name) {
            return false;
        }
        // An anonymous options object declares nothing worth naming.
        let Some(written) = pair
            .parent()
            .and_then(|object| self.name_of_literal(object))
        else {
            return false;
        };
        let Some(owner) = owner_of(written) else {
            return false;
        };
        let owner = (!matches!(owner, "exports" | "module")).then(|| owner.to_owned());
        // A property is no export of the file, unless the object it is written on is.
        let (kind, exported) = if owner.is_some() {
            (SymbolKind::Method, 0)
        } else {
            (SymbolKind::Function, SYM_FLAG_EXPORTED)
        };
        let inner = owner.clone();
        let sig = self.sig_before_body(value);
        let sym = self.push_symbol(name, owner, kind, pair, sig, flags | exported);
        self.walk_function_value(value, sym, inner.as_deref().or(parent_name), flags);
        true
    }

    /// What an object literal is assigned to, or merged into by `extend(Target, {..})`.
    fn name_of_literal(&self, object: Node<'_>) -> Option<&str> {
        let holder = object.parent()?;
        let target = match holder.kind() {
            "variable_declarator" => holder.child_by_field_name("name")?,
            "assignment_expression" => holder.child_by_field_name("left")?,
            "arguments" if holder.named_child(0) != Some(object) => holder.named_child(0)?,
            // `Box.extend({..})` merges into `Box`, or makes the subclass it is assigned to.
            "arguments" => self.extended_by(holder.parent()?)?,
            _ => return None,
        };
        Some(self.text(target))
    }

    fn extended_by<'t>(&self, call: Node<'t>) -> Option<Node<'t>> {
        let callee = call.child_by_field_name("function")?;
        let property = callee.child_by_field_name("property")?;
        if self.text(property) != "extend" {
            return None;
        }
        match call
            .parent()
            .filter(|up| up.kind() == "variable_declarator")
        {
            Some(declarator) => declarator.child_by_field_name("name"),
            None => callee.child_by_field_name("object"),
        }
    }

    fn walk_function_value(
        &mut self,
        value: Node<'_>,
        sym: u32,
        parent_name: Option<&str>,
        flags: u8,
    ) {
        let saved = std::mem::take(&mut self.current_fn_params);
        self.record_ts_param_types(value);
        self.walk_node(value, Some(sym), parent_name, flags);
        self.current_fn_params = saved;
    }
}

/// The object a member is written on: `Box` for `Box.prototype`, `Deferred` for `lib.Deferred`.
fn owner_of(written: &str) -> Option<&str> {
    let written = written.strip_prefix("module.").unwrap_or(written);
    let written = written.strip_suffix(".prototype").unwrap_or(written);
    // jQuery's plugins hang on `fn`, its name for the prototype.
    let written = written.strip_suffix(".fn").unwrap_or(written);
    let mut parts = written.split('.');
    let named = parts.all(|part| is_ident_name(part) && part != "this");
    named.then(|| written.rsplit('.').next().unwrap_or(written))
}

fn is_function_value(value: Node<'_>) -> bool {
    matches!(
        value.kind(),
        "arrow_function" | "function_expression" | "function"
    )
}

fn is_inside_a_function(node: Node<'_>) -> bool {
    std::iter::successors(node.parent(), Node::parent).any(|up| {
        matches!(
            up.kind(),
            "function_declaration"
                | "function_expression"
                | "function"
                | "arrow_function"
                | "method_definition"
                | "generator_function"
                | "generator_function_declaration"
        )
    })
}

/// `{ listen, printRoutes }` makes these functions methods of that object.
pub(super) fn mark_object_members(root: Node<'_>, src: &[u8], parsed: &mut ParsedFile) {
    let mut listed = HashSet::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if node.kind() == "object" && child.kind() == "shorthand_property_identifier" {
                listed.extend(child.utf8_text(src).ok());
            }
            pending.push(child);
        }
    }
    for symbol in &mut parsed.symbols {
        if symbol.kind == SymbolKind::Function && listed.contains(symbol.name.as_str()) {
            symbol.flags |= SYM_FLAG_ON_OBJECT;
        }
    }
}

/// The methods a `delegates` chain forwards: koa's `ctx.redirect()` is `response.redirect()`.
pub(super) fn record_delegates(root: Node<'_>, src: &[u8], parsed: &mut ParsedFile) {
    let Some(delegate) = parsed.imports.iter().find(|i| i.specifier == "delegates") else {
        return;
    };
    let bound = delegate.names.iter().map(|(_, local)| local);
    let Some(delegate) = bound.chain(&delegate.namespace).next().cloned() else {
        return;
    };
    let text = |node: Node<'_>| node.utf8_text(src).unwrap_or_default().to_owned();
    let string = |call: Node<'_>, at: u32| {
        let argument = call.child_by_field_name("arguments")?.named_child(at)?;
        (argument.kind() == "string").then(|| text(argument).trim_matches(['\'', '"']).to_owned())
    };
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor));
        let Some(function) = node.child_by_field_name("function") else {
            continue;
        };
        if function
            .child_by_field_name("property")
            .map(text)
            .as_deref()
            != Some("method")
        {
            continue;
        }
        let Some(method) = string(node, 0) else {
            continue;
        };
        let mut link = function.child_by_field_name("object");
        while let Some(call) = link.filter(|n| n.kind() == "call_expression") {
            let Some(callee) = call.child_by_field_name("function") else {
                break;
            };
            if callee.kind() == "identifier" && text(callee) == delegate {
                if let Some(property) = string(call, 1) {
                    parsed.delegates.push((property, method.clone()));
                }
            }
            link = callee.child_by_field_name("object");
        }
    }
}
