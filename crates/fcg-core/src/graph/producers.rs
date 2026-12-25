//! Settles `var = producer()` marks: the variable has the type `producer` is declared to return.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::graph::resolve::{langs_compatible_for_heuristic, resolve_exported_symbol, CallerScope};
use crate::graph::types::{BuildSymbol, ReexportMap};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile, RawCall, SymbolKind};
use crate::returns::declared_return_awaited;

pub(crate) struct Producers<'a> {
    pub(crate) scope: &'a CallerScope<'a>,
    pub(crate) lang: Lang,
    pub(crate) imported: &'a HashMap<String, SymbolId>,
    pub(crate) namespaces: &'a HashMap<String, Vec<FileId>>,
    pub(crate) file_exports: &'a HashMap<(FileId, String), SymbolId>,
    pub(crate) reexports: &'a ReexportMap,
    pub(crate) by_name: &'a HashMap<String, Vec<SymbolId>>,
    pub(crate) symbols: &'a [BuildSymbol],
    pub(crate) files: &'a [(String, ParsedFile)],
}

impl Producers<'_> {
    /// `call` with a marked receiver replaced by the returned type, or by the variable's own name
    /// when nothing says what that is.
    pub(crate) fn settle<'c>(&self, call: &'c RawCall) -> Cow<'c, RawCall> {
        let Some((var, producer)) = call.receiver.as_deref().and_then(|r| r.split_once('=')) else {
            return Cow::Borrowed(call);
        };
        let (awaited, producer) = match producer.strip_prefix("await ") {
            Some(rest) => (true, rest),
            None => (false, producer),
        };
        let mut settled = call.clone();
        settled.receiver = Some(
            self.chain_type(producer, awaited)
                .unwrap_or_else(|| var.to_owned()),
        );
        Cow::Owned(settled)
    }

    /// `a.b>c>d`: each step after `>` is a method of what the one before returned.
    fn chain_type(&self, producer: &str, awaited: bool) -> Option<String> {
        let mut steps = producer.split('>');
        let first = self.returned_type(steps.next()?, awaited)?;
        steps.try_fold(first, |owner, name| {
            self.returned_type(&format!("{owner}.{name}"), false)
        })
    }

    fn returned_type(&self, producer: &str, awaited: bool) -> Option<String> {
        if let Some((owner, name)) = producer
            .rsplit_once("::")
            .or_else(|| producer.rsplit_once('.'))
        {
            // A module's function, else a type's static method.
            if let Some(modules) = self.namespaces.get(owner) {
                return self.agreed(
                    modules.iter().filter_map(|&file| {
                        resolve_exported_symbol(file, name, self.file_exports, self.reexports, 0)
                    }),
                    awaited,
                );
            }
            if self.lang == Lang::Blood {
                let ns_files: Vec<FileId> = self
                    .by_name
                    .get(owner)
                    .into_iter()
                    .flatten()
                    .filter_map(|id| {
                        let s = &self.symbols[id.index()];
                        (s.kind == SymbolKind::Module).then_some(s.file_id)
                    })
                    .collect();
                if !ns_files.is_empty() {
                    if let Some(ty) = self.agreed(
                        ns_files.iter().filter_map(|&file| {
                            resolve_exported_symbol(
                                file,
                                name,
                                self.file_exports,
                                self.reexports,
                                0,
                            )
                        }),
                        awaited,
                    ) {
                        return Some(ty);
                    }
                }
            }
            let owner = owner.rsplit(['.', ':']).next().unwrap_or(owner);
            return self.agreed(
                self.named(name)
                    .filter(|&id| self.symbols[id.index()].parent.as_deref() == Some(owner)),
                awaited,
            );
        }
        if let Some(&id) = self.imported.get(producer) {
            return self.agreed(std::iter::once(id), awaited);
        }
        let free = || {
            self.named(producer)
                .filter(|id| self.symbols[id.index()].parent.is_none())
        };
        let near = |id: &SymbolId| self.scope.is_near(self.symbols[id.index()].file_id);
        if free().any(|id| near(&id)) {
            self.agreed(free().filter(near), awaited)
        } else {
            self.agreed(free(), awaited)
        }
    }

    /// The symbols called `name` that this file's language can reach.
    fn named(&self, name: &str) -> impl Iterator<Item = SymbolId> + '_ {
        let found = self.by_name.get(name).map_or(&[][..], Vec::as_slice);
        found.iter().copied().filter(|id| {
            let file = self.symbols[id.index()].file_id;
            langs_compatible_for_heuristic(self.lang, self.files[file.index()].1.lang)
                && self.scope.may_call(file)
        })
    }

    /// The one type every candidate returns; `None` when any differs or does not say.
    fn agreed(&self, candidates: impl Iterator<Item = SymbolId>, awaited: bool) -> Option<String> {
        let mut agreed: Option<String> = None;
        for id in candidates {
            let symbol = &self.symbols[id.index()];
            let ty = if matches!(symbol.kind, SymbolKind::Class | SymbolKind::Struct) {
                symbol.name.clone()
            } else {
                let lang = self.files[symbol.file_id.index()].1.lang;
                let ty = declared_return_awaited(lang, &symbol.signature, awaited)?;
                match &symbol.parent {
                    Some(parent) if ty == "Self" => parent.clone(),
                    _ => ty,
                }
            };
            if agreed.as_ref().is_some_and(|seen| *seen != ty) {
                return None;
            }
            agreed = Some(ty);
        }
        agreed
    }
}
