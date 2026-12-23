//! A Rust trait method is callable once its trait is in scope, whatever the receiver: that is how
//! `use rayon::prelude::*` puts `par_windows` on a `Vec`.

use std::collections::HashMap;

use super::resolve::resolve_exported_symbol;
use super::types::{BuildSymbol, ReexportMap};
use crate::ids::{FileId, SymbolId};
use crate::ir::SymbolKind;

/// Compound method names the standard library already owns: a repository trait sharing one says
/// nothing about which of the two an unknown receiver gets.
const STD_METHODS: &[&str] = &[
    "and_then",
    "as_bytes",
    "as_mut",
    "as_ref",
    "as_slice",
    "as_str",
    "binary_search",
    "char_indices",
    "chunks_exact",
    "chunks_mut",
    "clone_from",
    "copy_from_slice",
    "ends_with",
    "extend_from_slice",
    "filter_map",
    "find_map",
    "flat_map",
    "flush_all",
    "for_each",
    "get_mut",
    "into_iter",
    "is_empty",
    "is_err",
    "is_none",
    "is_ok",
    "is_some",
    "iter_mut",
    "map_err",
    "max_by",
    "max_by_key",
    "min_by",
    "min_by_key",
    "ok_or",
    "ok_or_else",
    "or_else",
    "partial_cmp",
    "skip_while",
    "sort_by",
    "sort_by_key",
    "sort_unstable",
    "sort_unstable_by",
    "split_at",
    "split_at_mut",
    "split_mut",
    "split_whitespace",
    "starts_with",
    "take_while",
    "to_owned",
    "to_string",
    "to_vec",
    "try_fold",
    "try_for_each",
    "try_into",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "write_all",
];

pub(crate) struct TraitScope<'a> {
    pub(crate) file_id: FileId,
    pub(crate) imported: &'a HashMap<String, SymbolId>,
    /// Modules brought in whole, with `use m::*`.
    pub(crate) globs: &'a [FileId],
    pub(crate) file_exports: &'a HashMap<(FileId, String), SymbolId>,
    pub(crate) file_export_collisions: &'a HashMap<(FileId, String), Vec<SymbolId>>,
    pub(crate) reexports: &'a ReexportMap,
}

impl TraitScope<'_> {
    /// The methods named `callee` among `cands` that a trait in scope declares.
    pub(crate) fn targets(
        &self,
        callee: &str,
        cands: &[SymbolId],
        symbols: &[BuildSymbol],
    ) -> Vec<SymbolId> {
        if !callee.trim_matches('_').contains('_') || STD_METHODS.contains(&callee) {
            return Vec::new();
        }
        cands
            .iter()
            .copied()
            .filter(|&id| {
                let method = &symbols[id.index()];
                method.parent.as_deref().is_some_and(|owner| {
                    self.declares_trait(method.file_id, owner, symbols)
                        && self.in_scope(method.file_id, owner, symbols)
                })
            })
            .collect()
    }

    fn declares_trait(&self, file: FileId, name: &str, symbols: &[BuildSymbol]) -> bool {
        let key = (file, name.to_owned());
        if let Some(dups) = self.file_export_collisions.get(&key) {
            return dups
                .iter()
                .any(|id| symbols[id.index()].kind == SymbolKind::Trait);
        }
        self.file_exports
            .get(&key)
            .is_some_and(|id| symbols[id.index()].kind == SymbolKind::Trait)
    }

    fn in_scope(&self, declared_in: FileId, name: &str, symbols: &[BuildSymbol]) -> bool {
        let is_it = |id: SymbolId| symbols[id.index()].file_id == declared_in;
        declared_in == self.file_id
            || self.imported.get(name).is_some_and(|&id| is_it(id))
            || self.globs.iter().any(|&glob| {
                self.file_export_collisions
                    .get(&(glob, name.to_owned()))
                    .is_some_and(|dups| dups.iter().copied().any(is_it))
                    || resolve_exported_symbol(glob, name, self.file_exports, self.reexports, 0)
                        .is_some_and(is_it)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_trait_sees_colliding_symbols() {
        let trait_file = FileId::from_index(0);
        let trait_sym = SymbolId::from_index(0);
        let fn_sym = SymbolId::from_index(1);
        let symbols = vec![
            BuildSymbol {
                id: trait_sym,
                file_id: trait_file,
                name: "Ext".to_owned(),
                parent: None,
                kind: SymbolKind::Trait,
                line_start: 1,
                line_end: 3,
                signature: String::new(),
                flags: 0,
            },
            BuildSymbol {
                id: fn_sym,
                file_id: trait_file,
                name: "Ext".to_owned(),
                parent: None,
                kind: SymbolKind::Function,
                line_start: 4,
                line_end: 6,
                signature: String::new(),
                flags: 0,
            },
        ];
        // Even if file_exports kept the Function, collisions must still find the Trait.
        let file_exports = HashMap::from([((trait_file, "Ext".to_owned()), fn_sym)]);
        let collisions = HashMap::from([((trait_file, "Ext".to_owned()), vec![trait_sym, fn_sym])]);
        let scope = TraitScope {
            file_id: FileId::from_index(1),
            imported: &HashMap::new(),
            globs: &[trait_file],
            file_exports: &file_exports,
            file_export_collisions: &collisions,
            reexports: &ReexportMap::new(),
        };
        assert!(scope.declares_trait(trait_file, "Ext", &symbols));
        assert!(scope.in_scope(trait_file, "Ext", &symbols));
    }
}
