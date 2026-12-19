use std::collections::HashSet;

use crate::budget::BudgetedWriter;
use crate::error::FcgError;
use crate::ir::SymbolKind;
use crate::types::OutlineEntry;

use super::Engine;

impl Engine {
    pub fn outline(&self, paths: &[String], depth: u8) -> Result<Vec<OutlineEntry>, FcgError> {
        let graph = self.load_graph()?;
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let mut entries = Vec::new();
        for (fid, path) in graph.files_iter() {
            if !wanted.contains(path) {
                continue;
            }
            for sid in graph.file_symbol_ids(fid) {
                let Some(sym) = graph.symbol(sid) else {
                    continue;
                };
                if sym.kind == SymbolKind::File {
                    continue;
                }
                if depth <= 1 && sym.parent.is_some() {
                    continue;
                }
                entries.push(OutlineEntry {
                    path: path.to_owned(),
                    kind: sym.kind.as_str().to_owned(),
                    name: sym.name.to_owned(),
                    line_start: sym.line_start,
                    line_end: sym.line_end,
                    signature: sym.signature.to_owned(),
                });
            }
        }
        entries.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line_start.cmp(&b.line_start))
        });
        Ok(entries)
    }

    pub fn format_outline(&self, entries: &[OutlineEntry], max_tokens: usize) -> String {
        self.format_outline_with_options(entries, max_tokens, false)
    }

    pub fn format_outline_with_options(
        &self,
        entries: &[OutlineEntry],
        max_tokens: usize,
        compact: bool,
    ) -> String {
        let header = format!("# fcg_outline symbols={}", entries.len());
        let mut w = BudgetedWriter::new(&header, max_tokens);
        if compact {
            type KindGroup<'a> = (&'a str, Vec<&'a str>);
            let mut by_file: Vec<(&str, Vec<KindGroup<'_>>)> = Vec::new();
            for e in entries {
                let label = if e.name.is_empty() {
                    e.signature.as_str()
                } else {
                    e.name.as_str()
                };
                let file_groups = if let Some((_, groups)) =
                    by_file.iter_mut().find(|(p, _)| *p == e.path.as_str())
                {
                    groups
                } else {
                    by_file.push((e.path.as_str(), Vec::new()));
                    match by_file.last_mut() {
                        Some((_, groups)) => groups,
                        None => continue,
                    }
                };
                if let Some((_, names)) =
                    file_groups.iter_mut().find(|(k, _)| *k == e.kind.as_str())
                {
                    names.push(label);
                } else {
                    file_groups.push((e.kind.as_str(), vec![label]));
                }
            }
            'outer: for (path, groups) in by_file {
                if !w.push_line(&format!("## {path}")) {
                    break;
                }
                for (kind, names) in groups {
                    if !w.push_line(&format!("  {kind}: {}", names.join(", "))) {
                        break 'outer;
                    }
                }
            }
        } else {
            let mut current_path: Option<&str> = None;
            for e in entries {
                if current_path != Some(e.path.as_str()) {
                    if !w.push_line(&format!("## {}", e.path)) {
                        break;
                    }
                    current_path = Some(e.path.as_str());
                }
                let row = format!(
                    "  :{}-{} {} {}",
                    e.line_start, e.line_end, e.kind, e.signature
                );
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        let extra = (w.omitted() > 0).then_some("pass fewer paths or depth=1");
        w.finish(extra)
    }
}
