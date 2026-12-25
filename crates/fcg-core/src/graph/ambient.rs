//! Calls that reach a definition with no import naming it.

use std::collections::HashMap;

use super::inherit::Inheritance;
use super::resolve::{
    names_one_shell_function, resolve_exported_symbol, resolve_import_for_lang, CallerScope,
};
use super::types::{BuildSymbol, ReexportMap};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile, RawCall, SymbolKind, MATCHER_CALL, SYM_FLAG_ON_OBJECT};
use crate::resolve::WorkspaceResolver;

/// A Lua plugin often exposes its modules through one global table, so `Kit.util.f()` is `f` of
/// `kit/util`. The capital keeps a local such as `opts.util` out.
fn lua_global_module(
    resolver: &WorkspaceResolver,
    from_file: &str,
    receiver: &str,
) -> Option<FileId> {
    let (root, rest) = receiver.split_once('.')?;
    if !root.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let module = format!("{}.{rest}", root.to_ascii_lowercase());
    resolve_import_for_lang(resolver, Lang::Lua, from_file, &module)
}

/// Whether a bare call reaches `target` with no import naming it: a shell function, a PHP global,
/// which the language falls back to, or the one Swift top-level or Scala package-object function
/// of a name. One word there could as well be a parameter or a library's function.
pub(crate) fn is_the_one_ambient(
    lang: Lang,
    target: &BuildSymbol,
    cands: &[SymbolId],
    symbols: &[BuildSymbol],
    parsed_files: &[(String, ParsedFile)],
) -> bool {
    let ambient = match lang {
        Lang::Bash => return names_one_shell_function(&target.name, cands, symbols, parsed_files),
        Lang::Php => target.flags & crate::ir::SYM_FLAG_PHP_GLOBAL != 0,
        Lang::Swift | Lang::Scala => {
            target.parent.is_none()
                && target.flags & crate::ir::SYM_FLAG_EXPORTED != 0
                && several_words(&target.name)
        }
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            target.flags & crate::ir::SYM_FLAG_SCRIPT_GLOBAL != 0 && several_words(&target.name)
        }
        _ => false,
    };
    ambient
        && cands
            .iter()
            .map(|id| &symbols[id.index()])
            .filter(|s| s.kind == SymbolKind::Function)
            .filter(|s| parsed_files[s.file_id.index()].1.lang == lang)
            .count()
            == 1
}

/// `read_all` or `readAll`, not `read`.
pub(crate) fn several_words(name: &str) -> bool {
    let words = name.trim_matches('_');
    words.contains('_')
        || words
            .as_bytes()
            .windows(2)
            .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
}

/// Whether the repository's only function of a long, several-word name is worth naming as a weak
/// match for a method call on an untyped value in Lua, Ruby, C++ or Scala.
pub(crate) fn is_a_lone_name(
    lang: Lang,
    receiver: Option<&str>,
    target: &BuildSymbol,
    cands: &[SymbolId],
    symbols: &[BuildSymbol],
    parsed_files: &[(String, ParsedFile)],
) -> bool {
    // A bare call is never guessed: nothing tells a module mixed in at run time from one the
    // class does not include.
    let asks = receiver.is_some_and(|recv| {
        matches!(
            lang,
            Lang::Lua | Lang::Ruby | Lang::Cpp | Lang::Scala | Lang::Kotlin
        )
            && !matches!(recv, "this" | "self" | "super")
            // A constant names one module or class; the method elsewhere is not it.
            // `Config.default` is a value read from a constant.
            && !(starts_upper(recv) && starts_upper(recv.rsplit('.').next().unwrap_or(recv)))
    });
    asks && target.parent.is_some()
        && target.name.len() >= 8
        && several_words(&target.name)
        && cands
            .iter()
            .map(|id| &symbols[id.index()])
            .filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
            .filter(|s| {
                let other = parsed_files[s.file_id.index()].1.lang;
                super::resolve::langs_compatible_for_heuristic(lang, other)
            })
            .count()
            == 1
}

/// What the repository declares, as seen from one calling file.
pub(crate) struct Declarations<'d, 'i> {
    pub(crate) named: &'d HashMap<String, Vec<SymbolId>>,
    pub(crate) members: &'d HashMap<(String, String), Vec<SymbolId>>,
    pub(crate) inheritance: &'d Inheritance<'i>,
    pub(crate) symbols: &'d [BuildSymbol],
    pub(crate) parsed: &'d [(String, ParsedFile)],
    pub(crate) scope: &'d CallerScope<'d>,
}

impl Declarations<'_, '_> {
    /// The methods reached through a receiver named after its class, as `control._map.translate()`
    /// or `popup.setContent()` in a language that leaves the variable untyped: the class's own,
    /// else its nearest ancestor's.
    pub(crate) fn named_after_its_class(&self, lang: Lang, call: &RawCall) -> Vec<SymbolId> {
        let Some(receiver) = call.receiver.as_deref() else {
            return Vec::new();
        };
        let callee = call.callee.as_str();
        let untyped = matches!(
            lang,
            Lang::JavaScript
                | Lang::TypeScript
                | Lang::Tsx
                | Lang::Vue
                | Lang::Svelte
                | Lang::Python
                | Lang::Ruby
                | Lang::Php
        );
        let variable = receiver
            .rsplit(['.', '>'])
            .next()
            .unwrap_or_default()
            .trim_start_matches(['_', '$', '@']);
        let mut letters = variable.chars();
        let Some(first) = letters.next().filter(|c| c.is_ascii_lowercase()) else {
            return Vec::new();
        };
        if !untyped || variable.len() < 3 || matches!(variable, "this" | "self" | "super" | "cls") {
            return Vec::new();
        }
        let class = format!("{}{}", first.to_ascii_uppercase(), letters.as_str());
        let declarations = self.named.get(&class).into_iter().flatten();
        let one_class = declarations
            .filter(|id| self.symbols[id.index()].kind == SymbolKind::Class)
            .count()
            == 1;
        if !one_class {
            return Vec::new();
        }
        let lineage = self.inheritance.lineage(&class, self.scope);
        lineage
            .into_iter()
            .find_map(|owner| self.members.get(&(owner.to_owned(), callee.to_owned())))
            .cloned()
            .unwrap_or_default()
    }

    /// Members a declaration settles on its own: in Swift, Scala and Java, `self.f()` or a bare
    /// `f()` for a member of the caller's type, split across extensions or inherited;
    /// `Outer.Inner.f()` for an object nested in one the repository declares; and a Scala import.
    pub(crate) fn settled(
        &self,
        file: &ParsedFile,
        caller: &BuildSymbol,
        call: &RawCall,
    ) -> Vec<SymbolId> {
        let found = self.of_callers_type(file.lang, caller, call);
        if !found.is_empty() {
            return found;
        }
        let objects = self.of_javascript_object(file.lang, caller, call);
        if !objects.is_empty() {
            return objects;
        }
        let imported = self.imported_by_scala(file, call);
        if !imported.is_empty() {
            return imported;
        }
        let dotted = self.dot_member(file.lang, call);
        if !dotted.is_empty() {
            return dotted;
        }
        let packaged = self.of_package_object(file.lang, call);
        if !packaged.is_empty() {
            return packaged;
        }
        let blood_ns = self.of_blood_namespace(file, call);
        if !blood_ns.is_empty() {
            return blood_ns;
        }
        self.written_on(file.lang, call)
    }

    /// `this.f()` in an object literal's method is its sibling `f`, and `ctx.f()` is the `f` that
    /// a `context` module delegates to the module beside it.
    fn of_javascript_object(
        &self,
        lang: Lang,
        caller: &BuildSymbol,
        call: &RawCall,
    ) -> Vec<SymbolId> {
        let script = matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx);
        let (true, Some(receiver)) = (script, call.receiver.as_deref()) else {
            return Vec::new();
        };
        let loose = |s: &BuildSymbol| s.kind == SymbolKind::Method && s.parent.is_none();
        let declared = || self.named.get(&call.callee).into_iter().flatten().copied();
        if receiver == "this" {
            let found: Vec<SymbolId> = declared()
                .filter(|id| {
                    let symbol = &self.symbols[id.index()];
                    loose(caller) && loose(symbol) && symbol.file_id == caller.file_id
                })
                .collect();
            return if found.len() == 1 { found } else { Vec::new() };
        }
        let context = matches!(receiver.rsplit('.').next(), Some("ctx" | "context"));
        if !context || declared().next().is_none() {
            return Vec::new();
        }
        let modules: Vec<String> = self
            .parsed
            .iter()
            .filter_map(|(path, file)| {
                let (stem, extension) = path.rsplit_once('.')?;
                let folder = stem.strip_suffix("context")?;
                let to = file
                    .delegates
                    .iter()
                    .filter(|(_, name)| *name == call.callee);
                Some(to.map(move |(property, _)| format!("{folder}{property}.{extension}")))
            })
            .flatten()
            .collect();
        declared()
            .filter(|id| {
                let symbol = &self.symbols[id.index()];
                modules.contains(&self.parsed[symbol.file_id.index()].0)
                    && self.scope.may_call(symbol.file_id)
            })
            .collect()
    }

    /// Swift's `.name()` calls a static member of the type expected there: the one type that has
    /// such a member. A short name could as well be the standard library's `.zero` or `.seconds`.
    fn dot_member(&self, lang: Lang, call: &RawCall) -> Vec<SymbolId> {
        let implicit =
            lang == Lang::Swift && call.receiver.as_deref() == Some(crate::ir::IMPLICIT_MEMBER);
        if !implicit || call.callee.len() < 8 {
            return Vec::new();
        }
        let declared = self.named.get(&call.callee).into_iter().flatten();
        let found: Vec<SymbolId> = declared
            .copied()
            .filter(|id| {
                let symbol = &self.symbols[id.index()];
                symbol.flags & crate::ir::SYM_FLAG_STATIC != 0
                    && self.scope.may_call(symbol.file_id)
            })
            .collect();
        let owner = |id: &SymbolId| self.symbols[id.index()].parent.as_deref();
        match found.first() {
            Some(first) if found.iter().all(|id| owner(id) == owner(first)) => found,
            _ => Vec::new(),
        }
    }

    /// `Lib.parse()` in a script that imports no `Lib`: the one `Lib.parse` there is. Of several,
    /// the caller's own file wins, then the only one outside tests, where copies are kept.
    /// A capital marks a namespace or constructor, not a local such as `data`.
    fn written_on(&self, lang: Lang, call: &RawCall) -> Vec<SymbolId> {
        let script = matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx);
        let Some(receiver) = call.receiver.as_deref().filter(|_| script) else {
            return Vec::new();
        };
        let object = receiver.rsplit('.').next().unwrap_or(receiver);
        if !object.contains(|c: char| c.is_ascii_uppercase()) {
            return Vec::new();
        }
        let key = (object.to_owned(), call.callee.clone());
        let file = |id: SymbolId| self.symbols[id.index()].file_id;
        let mut found: Vec<SymbolId> = self
            .members
            .get(&key)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        found.retain(|&id| self.scope.may_call(file(id)));
        let own = |id: SymbolId| file(id) == self.scope.file_id;
        let shipped = |id: SymbolId| !Lang::is_test_path(&self.parsed[file(id).index()].0);
        if found.iter().any(|&id| own(id)) {
            found.retain(|&id| own(id));
        } else if found.iter().any(|&id| shipped(id)) {
            found.retain(|&id| shipped(id));
        }
        if found.len() == 1 {
            found
        } else {
            Vec::new()
        }
    }

    /// `kit.f()` for an `f` at the top of `kit/package.scala`, the package object of `kit`.
    fn of_package_object(&self, lang: Lang, call: &RawCall) -> Vec<SymbolId> {
        let Some(package) = call.receiver.as_deref().filter(|_| lang == Lang::Scala) else {
            return Vec::new();
        };
        // A package object lives in `kit/package.scala` or, by another habit, `kit.scala`.
        let paths = [
            format!("{package}/package.scala"),
            format!("{package}.scala"),
        ];
        let declared = self.named.get(&call.callee).into_iter().flatten();
        declared
            .copied()
            .filter(|id| {
                let symbol = &self.symbols[id.index()];
                let file = &self.parsed[symbol.file_id.index()].0;
                let held = |path: &String| {
                    file.strip_suffix(path)
                        .is_some_and(|head| head.is_empty() || head.ends_with('/'))
                };
                symbol.parent.is_none() && paths.iter().any(held)
            })
            .collect()
    }

    /// Blood namespace resolution: same-namespace bare calls across files, cross-namespace
    /// `pkg.fn()` calls, and namespace-qualified static calls like `btorrent.tls.Club.new()`.
    fn of_blood_namespace(&self, file: &ParsedFile, call: &RawCall) -> Vec<SymbolId> {
        if file.lang != Lang::Blood {
            return Vec::new();
        }
        let ns_files = |ns: &str| -> Vec<FileId> {
            self.named
                .get(ns)
                .into_iter()
                .flatten()
                .filter_map(|id| {
                    let sym = &self.symbols[id.index()];
                    (sym.kind == SymbolKind::Module).then_some(sym.file_id)
                })
                .collect()
        };
        let top_level = |files: &[FileId]| -> Vec<SymbolId> {
            self.named
                .get(&call.callee)
                .into_iter()
                .flatten()
                .copied()
                .filter(|id| {
                    let sym = &self.symbols[id.index()];
                    sym.parent.is_none()
                        && sym.flags & crate::ir::SYM_FLAG_EXPORTED != 0
                        && files.contains(&sym.file_id)
                        && self.scope.may_call(sym.file_id)
                })
                .collect()
        };
        let Some(recv) = call.receiver.as_deref() else {
            let Some(own_ns) = file
                .symbols
                .iter()
                .find(|s| s.kind == SymbolKind::Module)
                .map(|s| s.name.as_str())
            else {
                return Vec::new();
            };
            return top_level(&ns_files(own_ns));
        };
        let files = ns_files(recv);
        if !files.is_empty() {
            return top_level(&files);
        }
        if let Some((ns, ty)) = recv.rsplit_once('.').filter(|(_, t)| starts_upper(t)) {
            let files = ns_files(ns);
            if !files.is_empty() {
                return self
                    .members
                    .get(&(ty.to_owned(), call.callee.clone()))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|id| {
                        let sym = &self.symbols[id.index()];
                        sym.flags & crate::ir::SYM_FLAG_EXPORTED != 0
                            && files.contains(&sym.file_id)
                            && self.scope.may_call(sym.file_id)
                    })
                    .collect();
            }
        }
        Vec::new()
    }

    fn of_callers_type(&self, lang: Lang, caller: &BuildSymbol, call: &RawCall) -> Vec<SymbolId> {
        let (receiver, callee) = (call.receiver.as_deref(), call.callee.as_str());
        let callable = |id: &SymbolId| self.scope.may_call(self.symbols[id.index()].file_id);
        if let Some((outer, inner)) = receiver.and_then(|r| r.rsplit_once('.')) {
            let jvm = matches!(lang, Lang::Java | Lang::Kotlin | Lang::Scala | Lang::Swift);
            let types = |name: &str| name.starts_with(|c: char| c.is_ascii_uppercase());
            if !jvm || !outer.split('.').chain([inner]).all(types) {
                return Vec::new();
            }
            let holder = outer.rsplit('.').next().unwrap_or(outer);
            let nested = self.named.get(inner).is_some_and(|ids| {
                ids.iter()
                    .any(|id| self.symbols[id.index()].parent.as_deref() == Some(holder))
            });
            let found = self.members.get(&(inner.to_owned(), callee.to_owned()));
            return match found.filter(|_| nested) {
                Some(ids) => ids.iter().copied().filter(callable).collect(),
                None => Vec::new(),
            };
        }
        let own = matches!(receiver, None | Some("self" | "this" | "Self"));
        let is_type = matches!(
            caller.kind,
            SymbolKind::Class | SymbolKind::Struct | SymbolKind::Trait | SymbolKind::Module
        );
        // A call in a type's own body belongs to that type, not to the one around it.
        let class = if is_type {
            Some(caller.name.as_str())
        } else {
            caller.parent.as_deref()
        };
        let typed = matches!(lang, Lang::Swift | Lang::Scala | Lang::Java | Lang::Kotlin);
        match class.filter(|_| own && typed) {
            Some(class) => self
                .inheritance
                .members(
                    (class, callee),
                    self.scope,
                    self.symbols,
                    |id| callable(&id),
                    |file| self.scope.is_near(file),
                )
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// `import a.b.Hex.toHexString` or `.{toHexString, ..}`: a bare call of that name is `Hex`'s.
    fn imported_by_scala(&self, file: &ParsedFile, call: &RawCall) -> Vec<SymbolId> {
        if file.lang != Lang::Scala || call.receiver.is_some() {
            return Vec::new();
        }
        let callee = call.callee.as_str();
        let owner = file.imports.iter().find_map(|import| {
            let (owner, names) = match import.specifier.split_once(".{") {
                Some((owner, names)) => (owner, names.trim_end_matches('}')),
                None => import.specifier.rsplit_once('.')?,
            };
            let named = names.split(',').any(|name| name.trim() == callee);
            named.then(|| owner.rsplit('.').next().unwrap_or(owner))
        });
        owner
            .and_then(|owner| self.members.get(&(owner.to_owned(), callee.to_owned())))
            .cloned()
            .unwrap_or_default()
    }
}

/// Whether `recv.name()` is worth naming as a weak match for the one function of a several-word
/// name, which its own file lists in an object; `expect(x).name()` can only be a matcher of that name.
pub(crate) fn is_on_an_object(
    receiver: Option<&str>,
    target: &BuildSymbol,
    cands: &[SymbolId],
    symbols: &[BuildSymbol],
) -> bool {
    let count = |kinds: &[SymbolKind]| {
        let declared = cands.iter().map(|id| &symbols[id.index()]);
        declared.filter(|s| kinds.contains(&s.kind)).count()
    };
    if receiver == Some(MATCHER_CALL) {
        return count(&[SymbolKind::Function, SymbolKind::Method]) == 1;
    }
    receiver.is_some_and(|recv| !matches!(recv, "this" | "self" | "super"))
        && target.flags & SYM_FLAG_ON_OBJECT != 0
        && target.name.len() >= 8
        && several_words(&target.name)
        && count(&[SymbolKind::Function]) == 1
}

fn starts_upper(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
}

/// The export a `Root.a.b` receiver's module gives `callee`.
pub(crate) fn lua_module_export(
    resolver: &WorkspaceResolver,
    from_file: &str,
    receiver: &str,
    callee: &str,
    (exports, reexports): (&HashMap<(FileId, String), SymbolId>, &ReexportMap),
) -> Option<SymbolId> {
    let file = lua_global_module(resolver, from_file, receiver)?;
    resolve_exported_symbol(file, callee, exports, reexports, 0)
}
