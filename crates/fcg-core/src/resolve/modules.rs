//! Imports that bind a whole module or package, so `name.f()` means the `f` defined in it.

use std::path::Path;

use super::WorkspaceResolver;
use crate::ids::FileId;
use crate::ir::Lang;

impl WorkspaceResolver {
    /// The file of the module `specifier::leaf`, when `leaf` is a module rather than an item.
    pub fn resolve_module(
        &self,
        lang: Lang,
        from_file: &str,
        specifier: &str,
        leaf: &str,
    ) -> Option<FileId> {
        match lang {
            Lang::Rust => {
                // `mod foo;` names the module itself, whether it is `foo.rs` or `foo/mod.rs`.
                if specifier.starts_with("mod::") {
                    return self.resolve_rust_import(from_file, specifier);
                }
                let full = format!("{specifier}::{leaf}");
                let full = self.resolve_rust_import(from_file, &full)?;
                // Walking stops at the deepest module, so an item leaves the answer at its parent.
                (self.resolve_rust_import(from_file, specifier) != Some(full)).then_some(full)
            }
            Lang::Python => {
                // `from .. import util` must not become `...util`.
                let dot = if specifier.ends_with('.') { "" } else { "." };
                self.resolve_polyglot_import(lang, from_file, &format!("{specifier}{dot}{leaf}"))
            }
            _ => None,
        }
    }

    /// The file a wildcard export such as `"./*": "./src/*.ts"` maps `specifier` to; the longest
    /// matching key wins, as in Node.
    pub(super) fn ts_pattern_target(&self, specifier: &str) -> Option<String> {
        let (_, target, matched) = self
            .ts_package_exports
            .iter()
            .filter_map(|(key, target)| {
                let (prefix, suffix) = key.split_once('*')?;
                let matched = specifier.strip_prefix(prefix)?.strip_suffix(suffix)?;
                Some(((prefix.len(), key), target, matched))
            })
            .max_by_key(|&(rank, ..)| rank)?;
        Some(target.replace('*', matched))
    }

    /// Every non-test file of the Go package an import path names, matching the longest
    /// directory the path ends with.
    pub fn go_package_files(&self, specifier: &str) -> &[FileId] {
        let mut tail = specifier;
        loop {
            if let Some(files) = self.go_dirs.get(tail) {
                return files;
            }
            match tail.split_once('/') {
                Some((_, rest)) => tail = rest,
                None => return &[],
            }
        }
    }

    pub(super) fn index_go_dirs(&mut self, files: &[String]) {
        for (idx, path) in files.iter().enumerate() {
            if !path.ends_with(".go") || path.ends_with("_test.go") {
                continue;
            }
            let dir = Path::new(path).parent().and_then(Path::to_str);
            if let Some(dir) = dir.filter(|d| !d.is_empty()) {
                self.go_dirs
                    .entry(dir.to_owned())
                    .or_default()
                    .push(FileId::from_index(idx));
            }
        }
    }
}
