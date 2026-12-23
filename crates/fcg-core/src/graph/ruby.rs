//! Ruby calls that say which class they mean by position: a parent's method called bare, and `A::B.m`.

use std::collections::HashMap;

use super::inherit::Inheritance;
use super::resolve::CallerScope;
use super::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::extract::polyglot::ruby::RSPEC_EXAMPLES;
use crate::ids::SymbolId;
use crate::ir::RawCall;

type Named = HashMap<String, Vec<SymbolId>>;
type Methods = HashMap<(String, String), Vec<SymbolId>>;

/// The declarations of `class` that sit directly inside `outer`.
pub(super) fn declared_in<'s>(
    class: &str,
    outer: &'s str,
    named: &'s Named,
    symbols: &'s [BuildSymbol],
) -> impl Iterator<Item = &'s BuildSymbol> + 's {
    named
        .get(class)
        .into_iter()
        .flatten()
        .map(|id| &symbols[id.index()])
        .filter(move |s| s.parent.as_deref() == Some(outer))
}

fn is_spec(path: &str) -> bool {
    path.ends_with("_spec.rb") || path.starts_with("spec/") || path.contains("/spec/")
}

pub(super) fn targets(
    call: &RawCall,
    class: Option<&str>,
    inheritance: &Inheritance<'_>,
    (named, methods): (&Named, &Methods),
    scope: &CallerScope<'_>,
    symbols: &[BuildSymbol],
) -> Vec<SymbolId> {
    let Some(receiver) = call.receiver.as_deref() else {
        // An example block has no class of its own; what RSpec mixes in is in reach.
        let class = class.or_else(|| is_spec(scope.rel_path).then_some(RSPEC_EXAMPLES));
        return inheritance.targets("self", &call.callee, class, scope, symbols);
    };
    let Some((outer, name)) = receiver.rsplit_once("::") else {
        return Vec::new();
    };
    let outer = outer.rsplit("::").next().unwrap_or(outer);
    let files: Vec<_> = declared_in(name, outer, named, symbols)
        .map(|s| s.file_id)
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    let Some(own) = methods.get(&(name.to_owned(), call.callee.clone())) else {
        return inheritance.targets(name, &call.callee, None, scope, symbols);
    };
    let found: Vec<SymbolId> = own
        .iter()
        .copied()
        .filter(|t| {
            let file = symbols[t.index()].file_id;
            files.contains(&file) && scope.may_call(file)
        })
        .collect();
    if found.len() > MAX_HEURISTIC_TARGETS {
        return Vec::new();
    }
    found
}
