//! What a C/C++ file sees through its `#include`s: declared functions, `using namespace` and the
//! field types of classes.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::graph::inherit::Inheritance;
use crate::graph::resolve::{langs_compatible_for_heuristic, resolve_import_for_lang, CallerScope};
use crate::graph::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile, RawCall, SymbolKind};
use crate::resolve::WorkspaceResolver;

/// Bounds the walk through one file's includes.
const MAX_INCLUDED: usize = 512;

pub(crate) struct CppIncludes<'a> {
    parsed_files: &'a [(String, ParsedFile)],
    direct: HashMap<FileId, Vec<FileId>>,
    closures: HashMap<FileId, HashSet<FileId>>,
    /// `(namespace or "", function)` to the files declaring it.
    decls: HashMap<(&'a str, &'a str), Vec<FileId>>,
    /// `(class, field)` to each declaring file and the field's type there.
    fields: HashMap<(&'a str, &'a str), Vec<(FileId, &'a str)>>,
    usings: Vec<(FileId, &'a str)>,
}

fn is_c_family(lang: Lang) -> bool {
    matches!(lang, Lang::C | Lang::Cpp)
}

fn leaf(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

impl<'a> CppIncludes<'a> {
    pub(crate) fn new(
        resolver: &WorkspaceResolver,
        parsed_files: &'a [(String, ParsedFile)],
    ) -> Self {
        let mut found = Self {
            parsed_files,
            direct: HashMap::new(),
            closures: HashMap::new(),
            decls: HashMap::new(),
            fields: HashMap::new(),
            usings: Vec::new(),
        };
        for (index, (path, pf)) in parsed_files.iter().enumerate() {
            if !is_c_family(pf.lang) {
                continue;
            }
            let file = FileId::from_index(index);
            let targets = pf
                .imports
                .iter()
                .filter_map(|import| {
                    resolve_import_for_lang(resolver, pf.lang, path, &import.specifier)
                })
                .collect();
            found.direct.insert(file, targets);
            for (class, field, ty) in &pf.field_types {
                let declared = found.fields.entry((class, field)).or_default();
                declared.push((file, ty));
            }
            for record in pf.reexports.iter().filter(|r| r.specifier.is_empty()) {
                for (name, namespace) in &record.names {
                    if name == "*" {
                        found.usings.push((file, leaf(namespace)));
                    } else {
                        let declared = found.decls.entry((leaf(namespace), name)).or_default();
                        declared.push(file);
                    }
                }
            }
        }
        found
    }

    /// `start` and every file it includes, directly or not.
    fn closure<'c>(
        direct: &HashMap<FileId, Vec<FileId>>,
        closures: &'c mut HashMap<FileId, HashSet<FileId>>,
        start: FileId,
    ) -> &'c HashSet<FileId> {
        closures.entry(start).or_insert_with(|| {
            let mut seen = HashSet::from([start]);
            let mut queue = vec![start];
            while let Some(file) = queue.pop() {
                for &next in direct.get(&file).into_iter().flatten() {
                    if seen.len() < MAX_INCLUDED && seen.insert(next) {
                        queue.push(next);
                    }
                }
            }
            seen
        })
    }

    fn sees(&mut self, from: FileId, declarer: FileId) -> bool {
        Self::closure(&self.direct, &mut self.closures, from).contains(&declarer)
    }

    /// Types a receiver that names a field of the caller's class, declared here or in a header.
    pub(crate) fn settle_field<'c>(
        &mut self,
        file: FileId,
        call: Cow<'c, RawCall>,
        class: Option<&str>,
    ) -> Cow<'c, RawCall> {
        let (Some(receiver), Some(class)) = (call.receiver.as_deref(), class) else {
            return call;
        };
        if !is_c_family(self.parsed_files[file.index()].1.lang) {
            return call;
        }
        let field = receiver
            .strip_prefix("this->")
            .or_else(|| receiver.strip_prefix("this."))
            .unwrap_or(receiver);
        let Some(declared) = self.fields.get(&(class, field)) else {
            return call;
        };
        let visible = Self::closure(&self.direct, &mut self.closures, file);
        let Some(&(_, ty)) = declared.iter().find(|(at, _)| visible.contains(at)) else {
            return call;
        };
        let mut settled = call.into_owned();
        settled.receiver = Some(ty.to_owned());
        Cow::Owned(settled)
    }

    /// Definitions of a C/C++ bare member/inherited call or a free/`ns::` call declared in an
    /// included header (only those whose own file includes that header, so a same-named function
    /// elsewhere is not reached).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn targets(
        &mut self,
        file: FileId,
        call: &RawCall,
        caller_parent: Option<&str>,
        global_by_name: &HashMap<String, Vec<SymbolId>>,
        by_parent_name: &HashMap<(String, String), Vec<SymbolId>>,
        inheritance: &Inheritance<'_>,
        symbols: &[BuildSymbol],
        scope: &CallerScope<'_>,
    ) -> Vec<SymbolId> {
        let callee = call.callee.as_str();
        let lang = self.parsed_files[file.index()].1.lang;
        if !is_c_family(lang) {
            return Vec::new();
        }
        // A bare call inside a C++ method (`void Foo::bar() { baz(); }`) resolves to a sibling
        // method of `Foo` or an inherited method of a base class before free functions.
        if call.receiver.is_none() {
            if let Some(class) = caller_parent {
                if !self.decls.contains_key(&(class, callee)) {
                    if let Some(cands) = by_parent_name.get(&(class.to_owned(), callee.to_owned()))
                    {
                        let mut own: Vec<SymbolId> = cands
                            .iter()
                            .copied()
                            .filter(|&sid| {
                                self.is_callable_target(lang, &symbols[sid.index()], scope)
                            })
                            .collect();
                        let included = Self::closure(&self.direct, &mut self.closures, file);
                        if own.iter().any(|&sid| {
                            let fid = symbols[sid.index()].file_id;
                            included.contains(&fid) || scope.is_near(fid)
                        }) {
                            own.retain(|&sid| {
                                let fid = symbols[sid.index()].file_id;
                                included.contains(&fid) || scope.is_near(fid)
                            });
                        }
                        return if own.len() <= MAX_HEURISTIC_TARGETS {
                            own
                        } else {
                            Vec::new()
                        };
                    }
                    let inherited =
                        inheritance.targets("this", callee, Some(class), scope, symbols);
                    if !inherited.is_empty() {
                        return inherited;
                    }
                }
            }
        }
        let Some((namespace, headers)) = self.visible(file, call, caller_parent) else {
            return Vec::new();
        };
        let cands = global_by_name.get(callee).map_or(&[][..], Vec::as_slice);
        let targets: Vec<SymbolId> = cands
            .iter()
            .copied()
            .filter(|&sid| {
                let symbol = &symbols[sid.index()];
                self.is_callable_target(lang, symbol, scope)
                    && symbol.parent.as_deref().map_or("", leaf) == namespace
                    && headers
                        .iter()
                        .any(|&header| self.sees(symbol.file_id, header))
            })
            .collect();
        if targets.len() <= MAX_HEURISTIC_TARGETS {
            targets
        } else {
            Vec::new()
        }
    }

    fn is_callable_target(
        &self,
        lang: Lang,
        symbol: &BuildSymbol,
        scope: &CallerScope<'_>,
    ) -> bool {
        let defined_in = self.parsed_files[symbol.file_id.index()].1.lang;
        matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
            && langs_compatible_for_heuristic(lang, defined_in)
            && scope.may_call(symbol.file_id)
    }

    /// The namespace the call's name is found in, innermost first, and the files declaring it
    /// that this file includes.
    fn visible<'s>(
        &mut self,
        file: FileId,
        call: &'s RawCall,
        caller_parent: Option<&'s str>,
    ) -> Option<(&'s str, Vec<FileId>)>
    where
        'a: 's,
    {
        let parsed_files = self.parsed_files;
        let included = Self::closure(&self.direct, &mut self.closures, file);
        let decls = &self.decls;
        let find = |namespace: &'s str| {
            let declared = decls.get(&(namespace, call.callee.as_str()))?;
            let headers: Vec<FileId> = declared
                .iter()
                .copied()
                .filter(|at| included.contains(at))
                .collect();
            (!headers.is_empty()).then_some((namespace, headers))
        };
        if let Some(receiver) = call.receiver.as_deref() {
            return find(leaf(receiver));
        }
        let mut enclosing: Vec<_> = parsed_files[file.index()]
            .1
            .symbols
            .iter()
            .filter(|s| {
                s.kind == SymbolKind::Module && (s.line_start..=s.line_end).contains(&call.line)
            })
            .collect();
        enclosing.sort_by_key(|s| s.line_end - s.line_start);
        let usings = self
            .usings
            .iter()
            .filter(|(at, _)| included.contains(at))
            .map(|&(_, namespace)| namespace);
        enclosing
            .into_iter()
            .flat_map(|s| s.name.rsplit("::"))
            .chain(caller_parent)
            .find_map(find)
            .or_else(|| usings.chain([""]).find_map(find))
    }
}
