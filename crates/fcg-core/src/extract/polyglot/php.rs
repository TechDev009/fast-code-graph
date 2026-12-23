//! PHP names as written against the ones they stand for.

use tree_sitter::Node;

use super::super::shared::AstCtx;
use super::PolyCtx;
use crate::ir::RawTypeRef;

impl PolyCtx<'_> {
    /// `use A\Base as TestCase` makes `TestCase` mean `Base`, whatever else is named `TestCase`.
    pub(super) fn php_real_name<'n>(&'n self, written: &'n str) -> &'n str {
        self.parsed
            .imports
            .iter()
            .find(|i| i.names.iter().any(|(local, _)| local == written))
            .and_then(|i| i.specifier.rsplit('/').next())
            .unwrap_or(written)
    }

    pub(super) fn push_php_supertype(&mut self, sym_idx: u32, ty: Node<'_>, is_impl: bool) {
        let raw = self.text(ty).trim().trim_start_matches('\\');
        let written = raw.rsplit('\\').next().unwrap_or(raw).trim();
        let leaf = self.php_real_name(written);
        if !leaf.is_empty() && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            self.parsed.type_refs.push(RawTypeRef {
                source_sym_idx: Some(sym_idx),
                target_name: leaf.to_owned(),
                is_implements: is_impl,
                line: Self::line_start(ty),
            });
        }
    }
}
