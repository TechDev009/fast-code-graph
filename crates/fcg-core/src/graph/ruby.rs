//! Ruby calls that say which class they mean by position: a parent's method called bare, and `A::B.m`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::inherit::Inheritance;
use super::resolve::CallerScope;
use super::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::extract::polyglot::ruby::RSPEC_EXAMPLES;
use crate::ids::SymbolId;
use crate::ir::{Lang, ParsedFile, RawCall};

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

/// What each method builds, and what each class declares.
pub(super) struct Builders<'a> {
    built: HashMap<&'a str, &'a str>,
    declared: HashSet<(&'a str, &'a str)>,
}

/// The class each method builds, by method name; a name that builds two classes says nothing.
pub(super) fn builders(parsed_files: &[(String, ParsedFile)]) -> Builders<'_> {
    let mut built: HashMap<&str, Option<&str>> = HashMap::new();
    let mut declared = HashSet::new();
    for (_, file) in parsed_files.iter().filter(|(_, f)| f.lang == Lang::Ruby) {
        for (_, method, class) in &file.field_types {
            let slot = built.entry(method).or_insert(Some(class));
            if *slot != Some(class.as_str()) {
                *slot = None;
            }
        }
        let owned = file.symbols.iter().filter_map(|symbol| {
            let owner = symbol.parent.as_deref()?;
            Some((owner, symbol.name.as_str()))
        });
        declared.extend(owned);
    }
    let built = built
        .into_iter()
        .filter_map(|(method, class)| Some((method, class?)))
        .collect();
    Builders { built, declared }
}

/// `call` with a receiver that is such a method replaced by the class it builds, when that class
/// declares the callee.
pub(super) fn settle<'c>(call: Cow<'c, RawCall>, builders: &Builders<'_>) -> Cow<'c, RawCall> {
    let built = call
        .receiver
        .as_deref()
        .and_then(|r| builders.built.get(r))
        .filter(|&&class| builders.declared.contains(&(class, call.callee.as_str())));
    match built {
        Some(&class) => {
            let mut settled = call.into_owned();
            settled.receiver = Some(class.to_owned());
            Cow::Owned(settled)
        }
        None => call,
    }
}
