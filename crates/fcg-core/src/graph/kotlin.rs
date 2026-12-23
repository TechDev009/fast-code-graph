//! Kotlin imports name a declaration in a package, whatever file it sits in.

use std::collections::HashMap;

use super::inherit::Inheritance;
use super::resolve::CallerScope;
use super::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile, RawCall, SymbolKind};

pub(crate) struct KotlinPackages<'a> {
    parsed_files: &'a [(String, ParsedFile)],
    /// package -> name -> top-level declarations.
    declared: HashMap<&'a str, HashMap<String, Vec<SymbolId>>>,
    methods: &'a HashMap<(String, String), Vec<SymbolId>>,
    /// The receiver of each function's last lambda, empty for a lambda without one.
    takes: HashMap<SymbolId, &'a str>,
}

impl<'a> KotlinPackages<'a> {
    pub(crate) fn new(
        parsed_files: &'a [(String, ParsedFile)],
        symbols: &[BuildSymbol],
        methods: &'a HashMap<(String, String), Vec<SymbolId>>,
        local_to_global: &[Vec<SymbolId>],
    ) -> Self {
        // An alias declared two ways says nothing.
        let mut aliases: HashMap<&str, Option<&str>> = HashMap::new();
        for (_, file) in parsed_files {
            for (name, receiver) in &file.kotlin.aliases {
                let known = aliases.entry(name).or_insert(Some(receiver));
                if *known != Some(receiver.as_str()) {
                    *known = None;
                }
            }
        }
        let mut takes = HashMap::new();
        for ((_, file), ids) in parsed_files.iter().zip(local_to_global) {
            for (local, name, spelled) in &file.kotlin.last_params {
                let receiver = if *spelled {
                    Some(name.as_str())
                } else {
                    aliases.get(name.as_str()).copied().flatten()
                };
                if let (Some(receiver), Some(&id)) = (receiver, ids.get(*local as usize)) {
                    takes.insert(id, receiver);
                }
            }
        }
        let mut declared: HashMap<&str, HashMap<String, Vec<SymbolId>>> = HashMap::new();
        for symbol in symbols {
            let file = &parsed_files[symbol.file_id.index()].1;
            if file.lang == Lang::Kotlin
                && symbol.parent.is_none()
                && !matches!(symbol.kind, SymbolKind::File | SymbolKind::Route)
            {
                declared
                    .entry(file.kotlin.package.as_str())
                    .or_default()
                    .entry(symbol.name.clone())
                    .or_default()
                    .push(symbol.id);
            }
        }
        Self {
            parsed_files,
            declared,
            methods,
            takes,
        }
    }

    fn named(&self, package: &str, name: &str) -> &[SymbolId] {
        self.declared
            .get(package)
            .and_then(|names| names.get(name))
            .map_or(&[], Vec::as_slice)
    }

    /// The files declaring what `import a.b.name` names.
    pub(crate) fn imported_files<'s>(
        &'s self,
        specifier: &str,
        symbols: &'s [BuildSymbol],
    ) -> impl Iterator<Item = FileId> + 's {
        let (package, name) = specifier.rsplit_once('.').unwrap_or(("", specifier));
        self.named(package, name)
            .iter()
            .map(|id| symbols[id.index()].file_id)
    }

    /// The top-level declarations a name means in `file`: what imports it by name, else the file's
    /// own package, else a wildcard import.
    fn visible(&self, file: FileId, name: &str) -> Vec<SymbolId> {
        let parsed = &self.parsed_files[file.index()].1;
        let named_imports: Vec<(&str, &str)> = parsed
            .imports
            .iter()
            .flat_map(|import| {
                let package = import.specifier.rsplit_once('.').map_or("", |(p, _)| p);
                import
                    .names
                    .iter()
                    .filter(|(local, _)| local == name)
                    .map(move |(_, original)| (package, original.as_str()))
            })
            .collect();
        // An import by name hides the package's own, even when it names a library.
        if !named_imports.is_empty() {
            return named_imports
                .into_iter()
                .flat_map(|(package, original)| self.named(package, original))
                .copied()
                .collect();
        }
        let own = self.named(&parsed.kotlin.package, name);
        if !own.is_empty() {
            return own.to_vec();
        }
        parsed
            .imports
            .iter()
            .filter_map(|import| import.specifier.strip_suffix(".*"))
            .flat_map(|package| self.named(package, name))
            .copied()
            .collect()
    }

    /// The receiver `this` has in the innermost of `lambdas`, when every declaration of the
    /// function taking it agrees. A member of an outer receiver, then of the caller's class,
    /// comes before a top-level function.
    fn receiver(&self, file: FileId, class: Option<&str>, lambdas: &[String]) -> Option<&'a str> {
        let (name, outer) = lambdas.split_first()?;
        if name.is_empty() {
            return None;
        }
        let member_of = |owner: &str| self.methods.get(&(owner.to_owned(), name.clone()));
        let declared = self
            .receiver(file, class, outer)
            .and_then(member_of)
            .or_else(|| class.and_then(member_of))
            .cloned()
            .unwrap_or_else(|| self.visible(file, name));
        let mut receivers = declared.iter().filter_map(|id| self.takes.get(id).copied());
        let first = receivers.next()?;
        (!first.is_empty() && receivers.all(|other| other == first)).then_some(first)
    }

    /// What a bare call inside a lambda reaches through the lambda's receiver.
    pub(crate) fn lambda_member(
        &self,
        file: FileId,
        call: &RawCall,
        class: Option<&str>,
        inheritance: &Inheritance<'_>,
        symbols: &[BuildSymbol],
        scope: &CallerScope<'_>,
    ) -> Vec<SymbolId> {
        if call.receiver.is_some() {
            return Vec::new();
        }
        let calls = &self.parsed_files[file.index()].1.kotlin.lambda_calls;
        let from = calls.partition_point(|(line, _, _)| *line < call.line);
        let mut here = calls[from..]
            .iter()
            .take_while(|(line, _, _)| *line == call.line)
            .filter(|(_, callee, _)| *callee == call.callee)
            .map(|(_, _, lambdas)| lambdas);
        let Some(lambdas) = here
            .next()
            .filter(|first| here.all(|other| other == *first))
        else {
            return Vec::new();
        };
        let Some(receiver) = self.receiver(file, class, lambdas) else {
            return Vec::new();
        };
        let kotlin = |id: SymbolId| {
            let owner = symbols[id.index()].file_id;
            self.parsed_files[owner.index()].1.lang == Lang::Kotlin && scope.may_call(owner)
        };
        let near = |owner| scope.is_near(owner);
        inheritance
            .members((receiver, &call.callee), scope, symbols, kotlin, near)
            .unwrap_or_default()
    }

    /// The top-level functions the call's name means here. A dotted call can only mean an extension.
    pub(crate) fn targets(
        &self,
        file: FileId,
        call: &RawCall,
        symbols: &[BuildSymbol],
        scope: &CallerScope<'_>,
    ) -> Vec<SymbolId> {
        let parsed = &self.parsed_files[file.index()].1;
        if parsed.lang != Lang::Kotlin {
            return Vec::new();
        }
        let visible = self.visible(file, &call.callee);
        let targets: Vec<SymbolId> = visible
            .into_iter()
            .filter(|id| {
                let symbol = &symbols[id.index()];
                // `fun Receiver.name(..)` is the only declaration with the name after a dot.
                (call.receiver.is_none()
                    || symbol.signature.contains(&format!(".{}(", symbol.name)))
                    && scope.may_call(symbol.file_id)
            })
            .collect();
        if targets.len() <= MAX_HEURISTIC_TARGETS {
            targets
        } else {
            Vec::new()
        }
    }
}
