//! Calls that reach a definition with no import naming it.

use super::resolve::resolve_import_for_lang;
use super::types::BuildSymbol;
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, ParsedFile};
use crate::resolve::WorkspaceResolver;

/// A Lua plugin often exposes its modules through one global table, so `Kit.util.f()` is `f` of
/// `kit/util`. The capital keeps a local such as `opts.util` out.
pub(crate) fn lua_global_module(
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

/// Whether a bare call reaches `target` with no import naming it: a PHP global, which the
/// language falls back to, or the one Swift top-level or Scala package-object function of a
/// name. One word there could as well be a parameter or a library's function.
pub(crate) fn is_the_one_ambient(
    lang: Lang,
    target: &BuildSymbol,
    cands: &[SymbolId],
    symbols: &[BuildSymbol],
    parsed_files: &[(String, ParsedFile)],
) -> bool {
    let ambient = match lang {
        Lang::Php => target.flags & crate::ir::SYM_FLAG_PHP_GLOBAL != 0,
        Lang::Swift | Lang::Scala => {
            target.parent.is_none()
                && target.flags & crate::ir::SYM_FLAG_EXPORTED != 0
                && several_words(&target.name)
        }
        _ => false,
    };
    ambient
        && cands
            .iter()
            .map(|id| &symbols[id.index()])
            .filter(|s| s.kind == crate::ir::SymbolKind::Function)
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
/// match for a method call on an untyped value in Lua, Ruby or C++.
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
        matches!(lang, Lang::Lua | Lang::Ruby | Lang::Cpp)
            && !matches!(recv, "this" | "self" | "super")
            // A constant names one module or class; the method elsewhere is not it.
            && !recv.starts_with(|c: char| c.is_ascii_uppercase())
    });
    asks && target.parent.is_some()
        && target.name.len() >= 8
        && several_words(&target.name)
        && cands
            .iter()
            .map(|id| &symbols[id.index()])
            .filter(|s| {
                matches!(
                    s.kind,
                    crate::ir::SymbolKind::Function | crate::ir::SymbolKind::Method
                )
            })
            .filter(|s| {
                let other = parsed_files[s.file_id.index()].1.lang;
                super::resolve::langs_compatible_for_heuristic(lang, other)
            })
            .count()
            == 1
}
