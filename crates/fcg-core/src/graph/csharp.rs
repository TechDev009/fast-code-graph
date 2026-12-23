//! What a C# call means beyond what its own file shows: inherited and `partial` members, values
//! declared in a base class, extension methods, `using static` and `new T()`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::inherit::Inheritance;
use super::resolve::{names_one_thing, CallerScope};
use super::types::{BuildSymbol, MAX_HEURISTIC_TARGETS};
use crate::ids::{FileId, SymbolId};
use crate::ir::{
    Lang, ParsedFile, RawCall, SymbolKind, CSHARP_GLOBAL_STATIC_USING, CSHARP_NEW,
    CSHARP_STATIC_USING,
};

pub(crate) struct CSharp<'a> {
    parsed_files: &'a [(String, ParsedFile)],
    /// `(class, field or property)` -> its type, empty for a type parameter.
    values: HashMap<(&'a str, &'a str), &'a str>,
    /// `(project folder, type)` of each project-wide `using static`.
    global_static: Vec<(&'a str, &'a str)>,
}

impl<'a> CSharp<'a> {
    pub(crate) fn new(parsed_files: &'a [(String, ParsedFile)]) -> Self {
        let values = parsed_files
            .iter()
            .filter(|(_, file)| file.lang == Lang::CSharp)
            .flat_map(|(_, file)| &file.field_types)
            .map(|(class, name, ty)| ((class.as_str(), name.as_str()), ty.as_str()))
            .collect();
        Self {
            parsed_files,
            values,
            global_static: global_static_usings(parsed_files),
        }
    }

    /// A receiver naming a field or property of the class or a base is a value, never an outside
    /// type. It becomes that member's type when one is written; the flag marks the rest.
    ///
    /// Only a name that no type shares is touched: `IMapper Mapper` beside `class Mapper` already
    /// links through the class, and the interface's many overloads would lose that.
    pub(crate) fn settle<'c>(
        &self,
        file: FileId,
        call: Cow<'c, RawCall>,
        class: Option<&str>,
        inheritance: &Inheritance<'_>,
        scope: &CallerScope<'_>,
        declared: &HashMap<String, Vec<SymbolId>>,
    ) -> (Cow<'c, RawCall>, bool) {
        let (Some(receiver), Some(class)) = (call.receiver.as_deref(), class) else {
            return (call, false);
        };
        let unlinked = receiver.starts_with(|c: char| c.is_ascii_uppercase())
            && !declared.contains_key(receiver);
        if !unlinked || self.parsed_files[file.index()].1.lang != Lang::CSharp {
            return (call, false);
        }
        let Some(ty) = inheritance
            .lineage(class, scope)
            .into_iter()
            .find_map(|owner| self.values.get(&(owner, receiver)).copied())
        else {
            return (call, false);
        };
        if ty.is_empty() {
            return (call, true);
        }
        let mut settled = call.into_owned();
        settled.receiver = Some(ty.to_owned());
        (Cow::Owned(settled), false)
    }

    /// A bare call reaches the class's own or inherited method; a dotted one, an extension
    /// written for exactly the receiver's type.
    pub(crate) fn targets(
        &self,
        call: &RawCall,
        class: Option<&str>,
        inheritance: &Inheritance<'_>,
        named: Option<&Vec<SymbolId>>,
        symbols: &[BuildSymbol],
        scope: &CallerScope<'_>,
    ) -> Vec<SymbolId> {
        let csharp = |id: SymbolId| {
            let file = symbols[id.index()].file_id;
            self.parsed_files[file.index()].1.lang == Lang::CSharp && scope.may_call(file)
        };
        match call.receiver.as_deref() {
            None | Some("this") => {
                let inherited = class
                    .and_then(|class| {
                        let near = |file| scope.is_near(file);
                        let name = (class, call.callee.as_str());
                        inheritance.members(name, scope, symbols, csharp, near)
                    })
                    .unwrap_or_default();
                if !inherited.is_empty() || call.receiver.is_some() {
                    return inherited;
                }
                let types = self.static_types(scope);
                let imported = |symbol: &BuildSymbol| {
                    let owner = symbol.parent.as_deref();
                    owner.is_some_and(|owner| types.contains(owner))
                        && symbol.signature.split_whitespace().any(|w| w == "static")
                };
                let found: Vec<SymbolId> = named
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&id| csharp(id) && imported(&symbols[id.index()]))
                    .collect();
                capped(found)
            }
            Some(receiver) if constructs(call) => {
                let types: Vec<SymbolId> = named
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&id| csharp(id))
                    .collect();
                let qualifier = receiver.split_once(':').map(|(_, outer)| outer);
                constructed(&types, qualifier, class, inheritance, symbols, scope)
            }
            Some(receiver) => {
                let found: Vec<SymbolId> = named
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&id| csharp(id))
                    .filter(|id| extended_type(&symbols[id.index()]) == Some(receiver))
                    .collect();
                capped(found)
            }
        }
    }

    /// The types whose static members the calling file names bare.
    fn static_types(&self, scope: &CallerScope<'_>) -> HashSet<&'a str> {
        let own = self.parsed_files[scope.file_id.index()].1.imports.iter();
        own.filter(|import| import.namespace.as_deref() == Some(CSHARP_STATIC_USING))
            .map(|import| leaf(&import.specifier))
            .chain(
                self.global_static
                    .iter()
                    .filter(|(project, _)| within(scope.rel_path, project))
                    .map(|&(_, ty)| ty),
            )
            .collect()
    }
}

pub(crate) fn constructs(call: &RawCall) -> bool {
    call.receiver.as_deref().is_some_and(|receiver| {
        receiver
            .strip_prefix(CSHARP_NEW)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    })
}

fn capped(found: Vec<SymbolId>) -> Vec<SymbolId> {
    if found.len() <= MAX_HEURISTIC_TARGETS {
        found
    } else {
        Vec::new()
    }
}

/// The one type `new T()` can mean: the caller's file first, then anywhere it is visible from.
fn constructed(
    named: &[SymbolId],
    qualifier: Option<&str>,
    class: Option<&str>,
    inheritance: &Inheritance<'_>,
    symbols: &[BuildSymbol],
    scope: &CallerScope<'_>,
) -> Vec<SymbolId> {
    // Its own class is left out: two namespaces may each have a class of one name.
    let bases = class.map(|class| inheritance.lineage(class, scope).split_off(1));
    let visible: Vec<SymbolId> = named
        .iter()
        .copied()
        .filter(|id| {
            let symbol = &symbols[id.index()];
            if !matches!(symbol.kind, SymbolKind::Class | SymbolKind::Struct) {
                return false;
            }
            match (qualifier, symbol.parent.as_deref()) {
                (Some(outer), parent) => parent == Some(outer),
                (None, None) => true,
                // A nested type is only named bare from inside its outer type.
                (None, Some(outer)) => {
                    symbol.file_id == scope.file_id
                        || bases.as_ref().is_some_and(|all| all.contains(&outer))
                }
            }
        })
        .collect();
    let among = |wanted: &dyn Fn(&BuildSymbol) -> bool| -> Vec<SymbolId> {
        let all = visible.iter().copied();
        all.filter(|id| wanted(&symbols[id.index()])).collect()
    };
    let mut found = among(&|s| s.file_id == scope.file_id && s.parent.as_deref() == class);
    if found.is_empty() {
        found = among(&|s| s.file_id == scope.file_id);
    }
    if found.is_empty() {
        found = visible.clone();
    }
    // `partial` parts are one type; anything else under one name is ambiguous.
    let partial = found.iter().all(|id| {
        let symbol = &symbols[id.index()];
        symbol.signature.split_whitespace().any(|w| w == "partial")
            && symbol.parent == symbols[found[0].index()].parent
    });
    if found.len() == 1 || partial {
        capped(found)
    } else {
        Vec::new()
    }
}

fn global_static_usings(parsed_files: &[(String, ParsedFile)]) -> Vec<(&str, &str)> {
    let projects: Vec<&str> = parsed_files
        .iter()
        .filter(|(rel, _)| rel.ends_with(".csproj"))
        .map(|(rel, _)| folder(rel))
        .collect();
    let mut found = Vec::new();
    for (rel, file) in parsed_files {
        for import in &file.imports {
            if import.namespace.as_deref() != Some(CSHARP_GLOBAL_STATIC_USING) {
                continue;
            }
            // A project file covers its folder; a `.cs` file covers the project it belongs to.
            let project = if rel.ends_with(".cs") {
                let around = projects.iter().copied().filter(|p| within(rel, p));
                around.max_by_key(|p| p.len()).unwrap_or("")
            } else {
                folder(rel)
            };
            found.push((project, leaf(&import.specifier)));
        }
    }
    found
}

fn folder(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn within(rel: &str, dir: &str) -> bool {
    dir.is_empty()
        || rel
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn leaf(specifier: &str) -> &str {
    specifier.rsplit('.').next().unwrap_or(specifier)
}

/// Whether an extension may be guessed for a receiver of an outside type. Its hierarchy is not
/// known, so only a distinctive name will do: never `Select` or `Max`.
pub(crate) fn may_extend(symbol: &BuildSymbol, call: &RawCall) -> bool {
    symbol.signature.contains("(this ")
        && call
            .receiver
            .as_deref()
            .is_some_and(|receiver| names_one_thing(receiver, &call.callee))
}

/// The `T` of `M(this T value)`, without namespace or type arguments. An array is not its element.
fn extended_type(symbol: &BuildSymbol) -> Option<&str> {
    let rest = symbol.signature.split_once("(this ")?.1;
    let end = rest.find(['<', '?', '[', ' ']).unwrap_or(rest.len());
    if rest[end..].starts_with('[') {
        return None;
    }
    rest[..end].rsplit('.').next()
}
