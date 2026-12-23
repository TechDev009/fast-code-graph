//! `self.m()` and `obj.m()` where `m` comes from a base class, trait or mixin.

use std::collections::{HashMap, HashSet};

use super::resolve::{names_one_thing, CallerScope};
use super::ruby::declared_in;
use super::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile, SymbolKind};

const MAX_DEPTH: usize = 8;

type BaseImplementors = HashMap<String, Vec<String>>;
type FileBases = HashMap<(FileId, String), Vec<String>>;

pub(crate) struct Inheritance<'a> {
    methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    bases: HashMap<&'a str, Vec<&'a str>>,
    file_bases: &'a HashMap<(FileId, String), Vec<String>>,
    implementors: &'a HashMap<String, Vec<String>>,
    traits: HashSet<String>,
}

impl<'a> Inheritance<'a> {
    pub(crate) fn new(
        implementors: &'a HashMap<String, Vec<String>>,
        methods: &'a HashMap<(String, String), Vec<SymbolId>>,
        file_bases: &'a HashMap<(FileId, String), Vec<String>>,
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
        Self {
            methods,
            bases,
            file_bases,
            implementors,
            traits: HashSet::new(),
        }
    }

    /// A PHP trait's `$this` is whichever class uses it, so its calls are looked up there too.
    pub(crate) fn with_php_traits(mut self, symbols: &[BuildSymbol], files: &[String]) -> Self {
        self.traits = symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Trait && files[s.file_id.index()].ends_with(".php"))
            .map(|s| s.name.clone())
            .collect();
        self
    }

    fn first_level(&self, ty: &str, own: bool, scope: &CallerScope<'_>) -> Vec<&'a str> {
        if own {
            if let Some(local) = self.file_bases.get(&(scope.file_id, ty.to_owned())) {
                return local.iter().map(String::as_str).collect();
            }
        }
        let mut near: Vec<&'a str> = Vec::new();
        for fid in std::iter::once(scope.file_id).chain(scope.imported.iter().copied()) {
            if let Some(list) = self.file_bases.get(&(fid, ty.to_owned())) {
                near.extend(list.iter().map(String::as_str));
            }
        }
        // `class X(mod.X)` names itself here; only the other `X` says what it inherits.
        near.retain(|&base| base != ty);
        if !near.is_empty() {
            near.sort_unstable();
            near.dedup();
            return near;
        }
        self.bases.get(ty).cloned().unwrap_or_default()
    }

    /// The methods a `recv.callee()` of unknown type may be guessed to reach: one method with a
    /// distinctive name, or one that an interface declares and every other candidate implements.
    /// Where `new` builds a type, a class that merely shares the name cannot be what is called.
    pub(crate) fn one_method(
        &self,
        recv: &str,
        (callee, lang): (&str, Lang),
        symbols: &[BuildSymbol],
        named: &HashMap<String, Vec<SymbolId>>,
        scope: &CallerScope<'_>,
    ) -> Vec<SymbolId> {
        if !names_one_thing(recv, callee) {
            return Vec::new();
        }
        // Python or TypeScript builds a type by calling its name, so there it stays a candidate.
        let types_called = !matches!(lang, Lang::CSharp | Lang::Java);
        let methods: Vec<SymbolId> = named
            .get(callee)
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| {
                let kind = symbols[id.index()].kind;
                types_called || matches!(kind, SymbolKind::Function | SymbolKind::Method)
            })
            .collect();
        let owners: Option<Vec<&str>> = methods
            .iter()
            .map(|id| symbols[id.index()].parent.as_deref())
            .collect();
        let Some(owners) = owners.filter(|_| methods.len() <= MAX_HEURISTIC_TARGETS) else {
            return Vec::new();
        };
        let is_interface = |name: &str| {
            named.get(name).into_iter().flatten().any(|id| {
                matches!(
                    symbols[id.index()].kind,
                    SymbolKind::Interface | SymbolKind::Trait
                )
            })
        };
        let family = methods.len() == 1
            || owners.iter().any(|&root| {
                is_interface(root)
                    && owners
                        .iter()
                        .all(|&owner| owner == root || self.lineage(owner, scope).contains(&root))
            });
        if family {
            methods
        } else {
            Vec::new()
        }
    }

    /// `ty` and its ancestors, nearest first.
    pub(crate) fn lineage<'s>(&self, ty: &'s str, scope: &CallerScope<'_>) -> Vec<&'s str>
    where
        'a: 's,
    {
        let mut seen: Vec<&'s str> = vec![ty];
        let mut next = 0;
        while next < seen.len() && seen.len() <= MAX_DEPTH {
            for base in self.first_level(seen[next], next == 0, scope) {
                if !seen.contains(&base) {
                    seen.push(base);
                }
            }
            next += 1;
        }
        seen
    }

    /// The methods a bare call inside `class` names: its own, those `near` the caller first, else
    /// an ancestor's. `None` when neither has one.
    pub(crate) fn members(
        &self,
        (class, callee): (&str, &str),
        scope: &CallerScope<'_>,
        symbols: &[BuildSymbol],
        callable: impl Fn(SymbolId) -> bool,
        near: impl Fn(FileId) -> bool,
    ) -> Option<Vec<SymbolId>> {
        if let Some(own) = self.methods.get(&(class.to_owned(), callee.to_owned())) {
            let mut own: Vec<SymbolId> = own.iter().copied().filter(|&t| callable(t)).collect();
            if own.iter().any(|t| near(symbols[t.index()].file_id)) {
                own.retain(|t| near(symbols[t.index()].file_id));
            }
            return Some(capped(own));
        }
        let inherited = self.targets("this", callee, Some(class), scope, symbols);
        (!inherited.is_empty()).then_some(inherited)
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
        let found = self.nearest(ty, own, callee, scope, symbols);
        if !found.is_empty() || !(own || caller_type == Some(receiver)) || !self.traits.contains(ty)
        {
            return capped(found);
        }
        // Not in the trait or what it uses: ask each class that uses it.
        let mut found: Vec<SymbolId> = Vec::new();
        for host in self.implementors.get(ty).into_iter().flatten() {
            match defines(host) {
                Some(own) => found.extend(
                    own.iter()
                        .copied()
                        .filter(|t| scope.may_call(symbols[t.index()].file_id)),
                ),
                None => found.extend(self.nearest(host, false, callee, scope, symbols)),
            }
        }
        found.sort_unstable();
        found.dedup();
        capped(found)
    }

    /// `callee` on the closest ancestors of `ty` that define it.
    fn nearest(
        &self,
        ty: &str,
        own: bool,
        callee: &str,
        scope: &CallerScope<'_>,
        symbols: &[BuildSymbol],
    ) -> Vec<SymbolId> {
        let mut seen: HashSet<&str> = HashSet::from([ty]);
        let mut level: Vec<&str> = self.first_level(ty, own, scope);
        for _ in 0..MAX_DEPTH {
            let mut found: Vec<SymbolId> = level
                .iter()
                .filter_map(|base| self.methods.get(&((*base).to_owned(), callee.to_owned())))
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
                return found;
            }
            level = level
                .iter()
                .flat_map(|base| self.first_level(base, false, scope))
                .filter(|base| seen.insert(base))
                .collect();
            if level.is_empty() {
                break;
            }
        }
        Vec::new()
    }
}

/// Each base's implementors, and each file's types' bases.
pub(super) fn base_names(
    parsed_files: &[(String, ParsedFile)],
    symbols: &[BuildSymbol],
    named: &HashMap<String, Vec<SymbolId>>,
    local_to_global: &[Vec<SymbolId>],
) -> (BaseImplementors, FileBases) {
    // Index trait/interface -> concrete implementor type names for static polymorphic dispatch.
    let mut implementors_by_base: HashMap<String, Vec<String>> = HashMap::new();
    let mut file_bases: HashMap<(FileId, String), Vec<String>> = HashMap::new();
    for (fidx, (_, pf)) in parsed_files.iter().enumerate() {
        let file_id = FileId::from_index(fidx);
        for tref in &pf.type_refs {
            if let Some((impl_ty, trait_ty)) = tref.target_name.split_once("::") {
                if !impl_ty.is_empty() && !trait_ty.is_empty() {
                    implementors_by_base
                        .entry(trait_ty.to_owned())
                        .or_default()
                        .push(impl_ty.to_owned());
                    file_bases
                        .entry((file_id, impl_ty.to_owned()))
                        .or_default()
                        .push(trait_ty.to_owned());
                }
            } else if let Some(src_idx) = tref.source_sym_idx {
                if let Some(&global_id) = local_to_global[fidx].get(src_idx as usize) {
                    let impl_name = symbols[global_id.index()].name.clone();
                    let base = tref.target_name.rsplit('.').next().unwrap_or_default();
                    // `< Gem::Base` is not whichever `Base` the repository happens to have.
                    let elsewhere = tref.target_name.rsplit_once('.').is_some_and(|(outer, _)| {
                        let outer = outer.rsplit('.').next().unwrap_or(outer);
                        pf.lang == Lang::Ruby
                            && declared_in(base, outer, named, symbols).next().is_none()
                    });
                    if elsewhere {
                        continue;
                    }
                    implementors_by_base
                        .entry(base.to_owned())
                        .or_default()
                        .push(impl_name.clone());
                    if !base.is_empty() {
                        file_bases
                            .entry((file_id, impl_name))
                            .or_default()
                            .push(base.to_owned());
                    }
                }
            }
        }
    }

    for list in implementors_by_base.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    for list in file_bases.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    (implementors_by_base, file_bases)
}

/// Past the cap the name says too little about which one is meant.
fn capped(found: Vec<SymbolId>) -> Vec<SymbolId> {
    if found.len() <= MAX_HEURISTIC_TARGETS {
        found
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_named_subclasses_do_not_merge_bases_across_files() {
        let right_fid = FileId::from_index(0);
        let wrong_fid = FileId::from_index(1);
        let a_fid = FileId::from_index(2);
        let b_fid = FileId::from_index(3);
        let right_m = SymbolId::from_index(0);
        let wrong_m = SymbolId::from_index(1);
        let symbols = vec![
            BuildSymbol {
                id: right_m,
                file_id: right_fid,
                name: "run".to_owned(),
                parent: Some("RightBase".to_owned()),
                kind: SymbolKind::Method,
                line_start: 1,
                line_end: 2,
                signature: String::new(),
                flags: 0,
            },
            BuildSymbol {
                id: wrong_m,
                file_id: wrong_fid,
                name: "run".to_owned(),
                parent: Some("WrongBase".to_owned()),
                kind: SymbolKind::Method,
                line_start: 1,
                line_end: 2,
                signature: String::new(),
                flags: 0,
            },
        ];
        let implementors = HashMap::from([
            ("RightBase".to_owned(), vec!["Child".to_owned()]),
            ("WrongBase".to_owned(), vec!["Child".to_owned()]),
        ]);
        let file_bases = HashMap::from([
            ((a_fid, "Child".to_owned()), vec!["RightBase".to_owned()]),
            ((b_fid, "Child".to_owned()), vec!["WrongBase".to_owned()]),
        ]);
        let methods = HashMap::from([
            (("RightBase".to_owned(), "run".to_owned()), vec![right_m]),
            (("WrongBase".to_owned(), "run".to_owned()), vec![wrong_m]),
        ]);
        let files = vec![
            "right/base.py".to_owned(),
            "wrong/base.py".to_owned(),
            "a/child.py".to_owned(),
            "b/child.py".to_owned(),
        ];
        let imported = HashSet::from([right_fid, wrong_fid]);
        let scope = CallerScope {
            file_id: a_fid,
            rel_path: "a/child.py",
            is_test: false,
            imported: &imported,
            files: &files,
        };
        let inh = Inheritance::new(&implementors, &methods, &file_bases);
        assert_eq!(
            inh.targets("self", "run", Some("Child"), &scope, &symbols),
            vec![right_m]
        );
    }
}
