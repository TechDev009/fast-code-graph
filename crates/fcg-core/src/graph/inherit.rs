//! `self.m()` and `obj.m()` where `m` comes from a base class, trait or mixin.

use std::collections::{HashMap, HashSet};

use super::resolve::CallerScope;
use super::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::ids::SymbolId;

const MAX_DEPTH: usize = 8;

pub(crate) struct Inheritance<'a> {
    methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    bases: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Inheritance<'a> {
    pub(crate) fn new(
        implementors: &'a HashMap<String, Vec<String>>,
        methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    ) -> Self {
        let mut bases: HashMap<&str, Vec<&str>> = HashMap::new();
        for (base, types) in implementors {
            for ty in types {
                bases.entry(ty.as_str()).or_default().push(base.as_str());
            }
        }
        for list in bases.values_mut() {
            list.sort_unstable();
        }
        Self { methods, bases }
    }

    /// The nearest ancestors' `callee`, when the receiver's own type does not define it.
    pub(crate) fn targets(
        &self,
        receiver: &str,
        callee: &str,
        caller_type: Option<&str>,
        scope: &CallerScope<'_>,
        symbols: &[BuildSymbol],
    ) -> Vec<SymbolId> {
        let parent_call = receiver == "super";
        let own = parent_call || matches!(receiver, "self" | "this" | "cls");
        let Some(ty) = (if own { caller_type } else { Some(receiver) }) else {
            return Vec::new();
        };
        let defines = |ty: &str| self.methods.get(&(ty.to_owned(), callee.to_owned()));
        if !parent_call && defines(ty).is_some() {
            return Vec::new();
        }
        let mut seen: HashSet<&str> = HashSet::from([ty]);
        let mut level: Vec<&str> = self.bases.get(ty).cloned().unwrap_or_default();
        for _ in 0..MAX_DEPTH {
            let mut found: Vec<SymbolId> = level
                .iter()
                .filter_map(|base| defines(base))
                .flatten()
                .copied()
                .filter(|t| scope.may_call(symbols[t.index()].file_id))
                .collect();
            if !found.is_empty() {
                // Same-named bases elsewhere in the repository lose to one the caller can see.
                if found
                    .iter()
                    .any(|t| scope.is_near(symbols[t.index()].file_id))
                {
                    found.retain(|t| scope.is_near(symbols[t.index()].file_id));
                }
                return if found.len() <= MAX_HEURISTIC_TARGETS {
                    found
                } else {
                    Vec::new()
                };
            }
            level = level
                .iter()
                .flat_map(|base| self.bases.get(base).into_iter().flatten().copied())
                .filter(|base| seen.insert(base))
                .collect();
            if level.is_empty() {
                break;
            }
        }
        Vec::new()
    }
}
