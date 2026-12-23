use std::collections::HashMap;

use crate::graph::resolve::CallerScope;
use crate::graph::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::ids::SymbolId;
use crate::ir::SymbolKind;

/// Methods a call on a trait or interface name may reach, computed once per name pair: generated
/// code can give one trait thousands of implementors, called from thousands of places.
pub(crate) struct TraitDispatch<'a> {
    implementors: &'a HashMap<String, Vec<String>>,
    methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    cache: HashMap<(String, String), Vec<SymbolId>>,
}

impl<'a> TraitDispatch<'a> {
    pub(crate) fn new(
        implementors: &'a HashMap<String, Vec<String>>,
        methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    ) -> Self {
        Self {
            implementors,
            methods,
            cache: HashMap::new(),
        }
    }

    /// [`Self::methods`] without the caller itself.
    pub(crate) fn others(&mut self, base: &str, callee: &str, caller: SymbolId) -> Vec<SymbolId> {
        let found = self.methods(base, callee).iter().copied();
        found.filter(|&target| target != caller).collect()
    }

    /// [`Self::others`] the caller may reach. Dispatch can land on an implementor anywhere, so
    /// near ones are preferred only when several unrelated types share `base`'s name.
    pub(crate) fn others_scoped(
        &mut self,
        base: &str,
        callee: &str,
        caller: SymbolId,
        scope: &CallerScope<'_>,
        symbols: &[BuildSymbol],
        declared: &[SymbolId],
    ) -> Vec<SymbolId> {
        let ambiguous = declared
            .iter()
            .filter(|id| {
                matches!(
                    symbols[id.index()].kind,
                    SymbolKind::Trait
                        | SymbolKind::Interface
                        | SymbolKind::Class
                        | SymbolKind::Struct
                )
            })
            .nth(1)
            .is_some();
        let mut found: Vec<SymbolId> = self
            .others(base, callee, caller)
            .into_iter()
            .filter(|t| scope.may_call(symbols[t.index()].file_id))
            .collect();
        if ambiguous
            && found
                .iter()
                .any(|t| scope.is_near(symbols[t.index()].file_id))
        {
            found.retain(|t| scope.is_near(symbols[t.index()].file_id));
        }
        found
    }

    /// Stops two past the edge cap, so dropping the caller still shows the set was too large.
    pub(crate) fn methods(&mut self, base: &str, callee: &str) -> &[SymbolId] {
        let Some(types) = self.implementors.get(base) else {
            return &[];
        };
        let methods = self.methods;
        self.cache
            .entry((base.to_owned(), callee.to_owned()))
            .or_insert_with(|| {
                let mut found = Vec::new();
                for implementor in types {
                    let key = (implementor.clone(), callee.to_owned());
                    for &target in methods.get(&key).into_iter().flatten() {
                        if !found.contains(&target) {
                            found.push(target);
                        }
                    }
                    if found.len() >= MAX_HEURISTIC_TARGETS + 2 {
                        break;
                    }
                }
                found
            })
    }
}
