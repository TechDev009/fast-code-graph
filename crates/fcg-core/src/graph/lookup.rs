//! Looking a name up through barrels, and near a file when too many files define it.

use std::collections::{HashMap, HashSet};

use super::types::{ReexportMap, MAX_HEURISTIC_CANDIDATES};
use crate::ids::{FileId, SymbolId};

/// The module behind a name that a barrel passes on as `export * as name from "./m"`.
///
/// `seen` holds the shallowest depth each `(file, name)` was searched from: without it, barrels
/// that star-export one another are walked exponentially.
pub(super) fn exported_namespace<'a>(
    file: FileId,
    name: &'a str,
    barrels: &'a ReexportMap,
    depth: u8,
    seen: &mut HashMap<(FileId, &'a str), u8>,
) -> Option<FileId> {
    if depth > 8 || seen.get(&(file, name)).is_some_and(|&at| at <= depth) {
        return None;
    }
    seen.insert((file, name), depth);
    for (from, names, wildcard) in barrels.get(&file)? {
        let found = match names.iter().find(|(exported, _)| exported == name) {
            Some((_, original)) if original == "*" => Some(*from),
            Some((_, original)) => exported_namespace(*from, original, barrels, depth + 1, seen),
            None if *wildcard => exported_namespace(*from, name, barrels, depth + 1, seen),
            None => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

pub(super) struct ScopedLookup<'a> {
    pub(super) dir_files: &'a HashMap<&'a str, Vec<FileId>>,
    pub(super) file_exports: &'a HashMap<(FileId, String), SymbolId>,
    pub(super) file_export_collisions: &'a HashMap<(FileId, String), Vec<SymbolId>>,
}

impl ScopedLookup<'_> {
    pub(super) fn candidates(
        &self,
        file_id: FileId,
        rel_path: &str,
        name: &str,
        imported_fids: &HashSet<FileId>,
    ) -> Vec<SymbolId> {
        let parent_dir = rel_path.rsplit_once('/').map_or("", |(d, _)| d);
        let siblings = self
            .dir_files
            .get(parent_dir)
            .map_or(&[][..], Vec::as_slice);
        let mut out = Vec::new();
        let mut key = (file_id, name.to_owned());
        for fid in std::iter::once(file_id)
            .chain(imported_fids.iter().copied())
            .chain(siblings.iter().copied().take(MAX_HEURISTIC_CANDIDATES))
        {
            key.0 = fid;
            if let Some(dups) = self.file_export_collisions.get(&key) {
                out.extend(dups.iter().copied());
            } else if let Some(&sid) = self.file_exports.get(&key) {
                out.push(sid);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}
