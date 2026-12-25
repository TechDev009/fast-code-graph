//! What a function is declared to return, and the mark an extractor leaves on a variable when only
//! the graph build, which sees every file, can look that up.

use crate::extract::{extract_ts_awaited_type_name, extract_ts_type_name, unwrap_rust_type_name};
use crate::ir::Lang;

/// The receiver of `var = producer()` until `producer`'s declaration is found. No language allows
/// `=` in a name, so the mark cannot be mistaken for one.
pub(crate) fn pending(var: &str, producer: &str) -> Option<String> {
    let plain = |s: &str, extra: &[char]| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || c == '_' || extra.contains(&c))
    };
    (plain(var, &[]) && plain(producer, &['.', ':'])).then(|| format!("{var}={producer}"))
}

/// `Optional[T]`, `typing.Optional[T]` or a quoted forward reference is still a `T`.
pub(crate) fn unwrap_optional(raw: &str) -> &str {
    let raw = raw.trim().trim_matches(['"', '\'']);
    match raw.split_once('[') {
        Some((head, rest)) if head.ends_with("Optional") => {
            rest.strip_suffix(']').unwrap_or(rest).trim()
        }
        _ => raw,
    }
}

pub(crate) fn extract_ident_and_type(var: &str, raw_ty: &str) -> Option<(String, String)> {
    let var = var.trim().trim_start_matches('$');
    if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let first_ty = unwrap_optional(raw_ty)
        .split('|')
        .map(str::trim)
        .find(|t| !t.is_empty() && !t.eq_ignore_ascii_case("null"))
        .unwrap_or(raw_ty);
    let cleaned = first_ty
        .trim()
        .trim_start_matches(['?', '\\'])
        .trim_end_matches('?');
    let leaf = cleaned
        .rsplit(['.', '\\'])
        .next()
        .unwrap_or(cleaned)
        .rsplit("::")
        .next()
        .unwrap_or(cleaned)
        .trim();
    (leaf.starts_with(|c: char| c.is_ascii_uppercase())
        && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then(|| (var.to_owned(), leaf.to_owned()))
}

pub(crate) fn declared_return(lang: Lang, sig: &str) -> Option<String> {
    declared_return_awaited(lang, sig, false)
}

pub(crate) fn declared_return_awaited(lang: Lang, sig: &str, awaited: bool) -> Option<String> {
    let raw = match lang {
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::Vue | Lang::Svelte => {
            let after = sig
                .rmatch_indices(')')
                .find_map(|(at, _)| sig[at + 1..].trim_start().strip_prefix(':'))?;
            let head = after.split(['{', '=']).next().unwrap_or(after);
            let ty = if awaited {
                extract_ts_awaited_type_name(head)
            } else {
                extract_ts_type_name(head)
            };
            return (!ty.is_empty()).then_some(ty);
        }
        Lang::Rust => {
            let mut ty = sig.rsplit_once("->")?.1.split(['{', ';']).next()?.trim();
            ty = ty.split(" where ").next().unwrap_or(ty).trim();
            // `?` and `unwrap` leave the success value.
            if let Some(ok) = ty
                .strip_prefix("Result<")
                .and_then(|r| r.split([',', '>']).next())
            {
                ty = ok;
            }
            let leaf = unwrap_rust_type_name(ty);
            return extract_ident_and_type("r", &leaf).map(|(_, ty)| ty);
        }
        Lang::Python | Lang::Swift => sig.rsplit_once("->")?.1,
        Lang::Blood => {
            let after = sig.rsplit_once("->")?.1;
            after
                .split(" needs ")
                .next()
                .unwrap_or(after)
                .split(" fails ")
                .next()
                .unwrap_or(after)
                .split(" where ")
                .next()
                .unwrap_or(after)
                .split(['{', ';'])
                .next()
                .unwrap_or(after)
        }
        // `): T` or `) : T`; an expression body puts later parentheses after it.
        Lang::Kotlin | Lang::Scala | Lang::Php => sig
            .rmatch_indices(')')
            .find_map(|(at, _)| sig[at + 1..].trim_start().strip_prefix(':'))?,
        Lang::Go => match sig.rsplit_once(')')?.1 {
            // `(T, error)`: the value is the first of the pair.
            tail if tail.trim().is_empty() => {
                sig.trim_end()
                    .strip_suffix(')')?
                    .rsplit_once('(')?
                    .1
                    .split_once(',')?
                    .0
            }
            tail => tail,
        },
        Lang::Java | Lang::CSharp | Lang::C | Lang::Cpp => {
            let before_paren = sig.split_once('(')?.0;
            let mut toks = before_paren.split_whitespace().rev();
            let _name = toks.next()?;
            toks.find(|t| {
                !matches!(
                    *t,
                    "public"
                        | "private"
                        | "protected"
                        | "internal"
                        | "static"
                        | "final"
                        | "virtual"
                        | "override"
                        | "abstract"
                        | "async"
                        | "inline"
                        | "constexpr"
                        | "const"
                        | "extern"
                        | "explicit"
                        | "synchronized"
                        | "default"
                )
            })?
            // `Svc*` and `Svc&` are still a `Svc`.
            .trim_end_matches(['*', '&'])
        }
        _ => return None,
    };
    let cleaned = raw.trim().trim_start_matches(['(', '*', '?']).trim();
    let cleaned = unwrap_optional(cleaned);
    let first = cleaned
        .split([',', '[', '|', ' '])
        .next()
        .unwrap_or(cleaned);
    extract_ident_and_type("r", first).map(|(_, ty)| ty)
}
