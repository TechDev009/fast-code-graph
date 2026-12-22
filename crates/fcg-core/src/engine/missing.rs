//! Says why a requested file or symbol produced nothing, so an empty result is never read as
//! "it does not exist".

use std::collections::HashSet;

use crate::fs_guard::is_safe_rel_path;

use super::Engine;

impl Engine {
    /// One line for each of `requested` that is not in `answered`; empty when all were answered.
    /// A target is a path, `path:lines`, `path#symbol`, `path:symbol` or a bare symbol.
    pub fn missing_note<'a>(
        &self,
        requested: &[String],
        answered: impl IntoIterator<Item = &'a str>,
    ) -> String {
        let answered: HashSet<&str> = answered.into_iter().collect();
        let Ok(graph) = self.load_graph() else {
            return String::new();
        };
        let mut note = String::new();
        for target in requested {
            if answered.contains(target.as_str()) {
                continue;
            }
            let path = target.split(['#', ':']).next().unwrap_or(target);
            let why = if graph.file_id_by_path(path).is_some() {
                "file is indexed, but no symbol or line matched"
            } else if !path.contains(['/', '.']) {
                "no symbol by that name"
            } else if is_safe_rel_path(path) && self.paths.repo_root.join(path).exists() {
                "file exists but is not indexed: hidden, ignored, excluded, secret or too large"
            } else {
                "no such file; paths are relative to the repository root"
            };
            note.push_str(&format!("# nothing for {target}: {why}\n"));
        }
        note
    }
}
