//! Plumbing shared by the AST scans (`audit`, `clones`, `query`).

use rayon::prelude::*;
use serde::de::DeserializeOwned;
use serde::Serialize;
use tree_sitter::{Language, Node, Parser, Tree};

use crate::cas::{ManifestData, FLAG_BINARY};
use crate::edit::syntax::ts_language_for_lang;
use crate::ir::Lang;
use crate::threads::on_parse_threads;
use crate::{is_safe_rel_path, read_bounded_bytes, walker, Engine, FcgError};

pub(crate) const MAX_AST_DEPTH: usize = 256;

/// Indexed, readable, AST-capable files with their manifest hashes, honoring prefix and test filters.
pub(crate) fn scan_candidates(
    engine: &Engine,
    manifest: &ManifestData,
    path_prefix: Option<&str>,
    include_tests: bool,
) -> Result<Vec<(String, [u8; 32])>, FcgError> {
    let prefix = path_prefix.map(|p| p.trim().trim_start_matches("./").replace('\\', "/"));
    let candidates: Vec<(String, [u8; 32])> = manifest
        .entries
        .iter()
        .filter(|(rel, e)| {
            if (e.flags & FLAG_BINARY) != 0 || !is_safe_rel_path(rel) {
                return false;
            }
            if !include_tests && crate::is_test_path(rel) {
                return false;
            }
            if let Some(pfx) = prefix.as_deref() {
                if !pfx.is_empty() && !rel.starts_with(pfx) {
                    return false;
                }
            }
            ts_language_for_lang(Lang::from_rel_path(rel)).is_some()
        })
        .map(|(rel, e)| (rel.clone(), e.hash))
        .collect();

    let readable = walker::readable_paths_with_config(
        &engine.paths.repo_root,
        &engine.config,
        candidates.iter().map(|(p, _)| p.as_str()),
    )?;
    Ok(candidates
        .into_iter()
        .filter(|(p, _)| readable.contains(p))
        .collect())
}

/// Parses `bytes` with the Tree-sitter grammar for `lang`; `None` when unsupported or unparsable.
pub(crate) fn parse_tree(lang: Lang, bytes: &[u8]) -> Option<(Language, Tree)> {
    if !crate::isolate::parse_is_safe(lang, bytes) {
        return None;
    }
    parse_tree_in_process(lang, bytes)
}

pub(crate) fn parse_tree_in_process(lang: Lang, bytes: &[u8]) -> Option<(Language, Tree)> {
    let ts_lang = ts_language_for_lang(lang)?;
    let mut parser = Parser::new();
    parser.set_language(&ts_lang).ok()?;
    let tree = parser.parse(bytes, None)?;
    Some((ts_lang, tree))
}

/// Pre-order walk bounded by `MAX_AST_DEPTH`; `visit` returns whether to descend into the node's children.
pub(crate) fn walk_ast<'t>(root: Node<'t>, mut visit: impl FnMut(Node<'t>) -> bool) {
    let mut stack: Vec<(Node<'t>, usize)> = vec![(root, 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_AST_DEPTH || !visit(node) {
            continue;
        }
        let mut cursor = node.walk();
        let mut children: Vec<Node<'t>> = node.children(&mut cursor).collect();
        children.reverse();
        stack.extend(children.into_iter().map(|c| (c, depth + 1)));
    }
}

/// Runs `analyze` over every candidate file in parallel, reusing results cached in `cas-sem` under
/// `namespace` (keyed by file hash). Returns the scanned-file count and the per-file results.
pub(crate) fn scan_cached<T>(
    engine: &Engine,
    path_prefix: Option<&str>,
    include_tests: bool,
    namespace: &str,
    analyze: impl Fn(&str, Lang, &[u8]) -> T + Sync,
) -> Result<(usize, Vec<(String, T)>), FcgError>
where
    T: Serialize + DeserializeOwned + Send,
{
    let _ = engine.ensure_fresh()?;
    let manifest = engine.manifest.load()?;
    let files = scan_candidates(engine, &manifest, path_prefix, include_tests)?;
    let sem_cas = engine.sem_cas();
    let max_bytes = engine.config.index.max_file_size_bytes;
    let repo_root = &engine.paths.repo_root;

    let results = on_parse_threads(|| {
        files
            .par_iter()
            .filter_map(|(rel_path, hash)| {
                if let Some(cached) = sem_cas.get::<T>(namespace, hash) {
                    return Some((rel_path.clone(), cached));
                }
                let bytes = read_bounded_bytes(&repo_root.join(rel_path), max_bytes)?;
                let value = analyze(rel_path, Lang::from_rel_path(rel_path), &bytes);
                let _ = sem_cas.put(namespace, hash, &value);
                Some((rel_path.clone(), value))
            })
            .collect()
    });
    Ok((files.len(), results))
}
