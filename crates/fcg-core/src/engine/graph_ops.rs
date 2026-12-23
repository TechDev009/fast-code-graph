use std::collections::{HashMap, HashSet};

use crate::budget::{estimate_tokens, BudgetedWriter};
use crate::error::FcgError;
use crate::fs_guard::is_safe_rel_path;
use crate::git::git_changed_files;
use crate::graph::{AffectedTestsResult, GraphExport, ImpactDirection, ImpactHit, TraceResult};
use crate::ids::{FileId, SymbolId};
use crate::seeds::{file_seeds, resolve_graph_seeds, resolve_graph_seeds_filtered};

use super::mentions::{write_mentions, Mention};
use super::Engine;

impl Engine {
    /// Computes ranked impact blast radius for a symbol name, repo-relative file path, or `git:<ref>`.
    pub fn impact(
        &self,
        target: &str,
        direction: ImpactDirection,
        hops: u8,
        include_tests: bool,
    ) -> Result<(Vec<ImpactHit>, usize), FcgError> {
        let graph = self.load_graph()?;
        let mut seeds: Vec<SymbolId> = Vec::new();

        if let Some(git_ref) = target.strip_prefix("git:") {
            let changed_files = git_changed_files(&self.paths.repo_root, git_ref)?;
            let orphaned = self.dependents_of_deleted(&graph, &changed_files)?;
            for (fid, path) in graph.files_iter() {
                if changed_files.contains(path) || orphaned.contains(path) {
                    seeds.extend(file_seeds(&graph, fid, include_tests));
                }
            }
        } else {
            seeds.extend(resolve_graph_seeds_filtered(
                &graph,
                target.trim(),
                include_tests,
            ));
        }

        if seeds.is_empty() {
            return Ok((Vec::new(), 0));
        }
        Ok(graph.impact(&seeds, direction, hops.clamp(1, 4), include_tests))
    }

    /// Exports a bounded visual subgraph (`fcg ui`) centered on an optional target symbol or file,
    /// or the highest-degree symbols in the repository when `target` is `None`.
    pub fn export_graph(
        &self,
        target: Option<&str>,
        hops: u8,
        max_nodes: usize,
    ) -> Result<GraphExport, FcgError> {
        let graph = self.load_graph()?;
        let seeds: Vec<SymbolId> = target
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|t| resolve_graph_seeds(&graph, t))
            .unwrap_or_default();
        Ok(graph.export_subgraph(&seeds, hops.clamp(1, 4), max_nodes))
    }

    /// Traces shortest and alternative execution paths between two symbols, files, or `path#Symbol`
    /// targets across files, languages, and framework bridges (HTTP, gRPC, Tauri, GraphQL, nav).
    pub fn trace(
        &self,
        from: &str,
        to: &str,
        max_hops: u8,
        max_paths: usize,
        include_tests: bool,
    ) -> Result<TraceResult, FcgError> {
        let graph = self.load_graph()?;
        let from_trimmed = from.trim();
        let to_trimmed = to.trim();
        let from_ids = resolve_graph_seeds_filtered(&graph, from_trimmed, include_tests);
        let to_ids = resolve_graph_seeds_filtered(&graph, to_trimmed, include_tests);
        let paths = graph.trace_paths(&from_ids, &to_ids, max_hops, max_paths, include_tests);
        Ok(TraceResult {
            from: from_trimmed.to_owned(),
            to: to_trimmed.to_owned(),
            paths,
        })
    }

    pub fn format_trace(&self, result: &TraceResult, max_tokens: usize) -> String {
        let header = format!(
            "# fcg_trace from={} to={} paths={}",
            result.from,
            result.to,
            result.paths.len()
        );
        if result.paths.is_empty() {
            return format!(
                "{header}\n# no execution path found (check symbol names or raise --max-hops)\n"
            );
        }
        let mut w = BudgetedWriter::new(&header, max_tokens);
        for (idx, path) in result.paths.iter().enumerate() {
            let path_hdr = format!(
                "\n# path {} ({} hops, cost={})",
                idx + 1,
                path.hops,
                path.cost
            );
            if !w.push_line(&path_hdr) {
                break;
            }
            for step in &path.steps {
                let row = if let Some(edge) = &step.edge_kind {
                    let conf = step.confidence.as_deref().unwrap_or("exact");
                    let line_info = step
                        .call_line
                        .map(|l| format!(", L{l}"))
                        .unwrap_or_default();
                    format!(
                        "  -> {edge} ({conf}{line_info}) {} [{}] {}:{}-{}",
                        step.symbol, step.kind, step.file_path, step.line_start, step.line_end
                    )
                } else {
                    format!(
                        "{} [{}] {}:{}-{}",
                        step.symbol, step.kind, step.file_path, step.line_start, step.line_end
                    )
                };
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        let extra = (w.omitted() > 0).then_some("raise --max-tokens or lower --max-paths");
        w.finish(extra)
    }

    /// Transitive affected test selection for one or more repo-relative file paths or `git:<ref>`
    /// specs, walking reverse edges beyond `impact`'s 4-hop cap (up to 16 hops) and grouping
    /// results into `direct` vs `transitive` test files.
    pub fn affected(
        &self,
        targets: &[String],
        max_hops: u8,
    ) -> Result<AffectedTestsResult, FcgError> {
        const MAX_AFFECTED_TARGETS: usize = 4_096;
        const MAX_GIT_REFS: usize = 8;

        let graph = self.load_graph()?;
        let mut changed_paths: HashSet<String> = HashSet::new();
        let mut seen_git_refs: HashSet<String> = HashSet::new();
        let mut input_reasons: Vec<String> = Vec::new();
        let mut dropped_git_refs = 0usize;

        if targets.len() > MAX_AFFECTED_TARGETS {
            input_reasons.push(format!(
                "input target limit exceeded ({} > {MAX_AFFECTED_TARGETS}; {} targets ignored)",
                targets.len(),
                targets.len() - MAX_AFFECTED_TARGETS
            ));
        }

        for raw in targets.iter().take(MAX_AFFECTED_TARGETS) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(git_ref) = trimmed.strip_prefix("git:") {
                if seen_git_refs.contains(git_ref) {
                    continue;
                }
                if seen_git_refs.len() >= MAX_GIT_REFS {
                    dropped_git_refs += 1;
                    continue;
                }
                seen_git_refs.insert(git_ref.to_owned());
                for p in git_changed_files(&self.paths.repo_root, git_ref)? {
                    changed_paths.insert(p);
                }
            } else {
                let replaced = trimmed.replace('\\', "/");
                let norm = replaced.trim_start_matches("./");
                if is_safe_rel_path(norm) {
                    changed_paths.insert(norm.to_owned());
                }
            }
        }

        if dropped_git_refs > 0 {
            input_reasons.push(format!(
                "git ref limit exceeded ({dropped_git_refs} additional ref(s) ignored; max {MAX_GIT_REFS})"
            ));
        }

        let orphaned = self.dependents_of_deleted(&graph, &changed_paths)?;
        let mut changed_fids: Vec<FileId> = Vec::new();
        let mut reported: Vec<String> = Vec::new();
        for (fid, path) in graph.files_iter() {
            let changed = changed_paths.contains(path);
            if changed || orphaned.contains(path) {
                changed_fids.push(fid);
            }
            if changed {
                reported.push(path.to_owned());
            }
        }
        let mut result = graph.affected_tests(&changed_fids, max_hops);
        for test in &mut result.direct {
            if orphaned.contains(&test.file_path) && !changed_paths.contains(&test.file_path) {
                test.edge_kind = "IMPORTS_DELETED".to_owned();
            }
        }
        reported.extend(
            changed_paths
                .iter()
                .filter(|p| !self.paths.repo_root.join(p).exists())
                .cloned(),
        );
        reported.sort();
        result.changed_files = reported;
        if !input_reasons.is_empty() {
            result.input_truncated = true;
            result.truncated = true;
            let joined = input_reasons.join("; ");
            result.truncation_reason = Some(match result.truncation_reason.take() {
                Some(existing) => format!("{joined}; {existing}"),
                None => joined,
            });
        }
        Ok(result)
    }

    pub fn format_affected(&self, result: &AffectedTestsResult, max_tokens: usize) -> String {
        let total_affected = result.direct.len() + result.transitive.len();
        let header = if result.truncated || result.input_truncated {
            let reason = result
                .truncation_reason
                .as_deref()
                .unwrap_or("partial result");
            format!(
                "# fcg_affected changed={} affected={} (direct={}, transitive={}, max_hops={}, truncated=true)
# warning: INCOMPLETE RESULT ({reason}); do not treat as exhaustive",
                result.changed_files.len(),
                total_affected,
                result.direct.len(),
                result.transitive.len(),
                result.max_hops
            )
        } else {
            format!(
                "# fcg_affected changed={} affected={} (direct={}, transitive={}, max_hops={})",
                result.changed_files.len(),
                total_affected,
                result.direct.len(),
                result.transitive.len(),
                result.max_hops
            )
        };
        let mut w = BudgetedWriter::new(&header, max_tokens);
        if !result.direct.is_empty() {
            let _ = w.push_line("# direct: file | hop | edge | test_symbol (via) | line");
            for t in &result.direct {
                let row = format!(
                    "{} | hop={} | {} | {} (via {}) | L{}",
                    t.file_path, t.hop, t.edge_kind, t.test_symbol, t.via_symbol, t.line_start
                );
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        if !result.transitive.is_empty() {
            let _ = w.push_line("# transitive: file | hop | edge | test_symbol (via) | line");
            for t in &result.transitive {
                let row = format!(
                    "{} | hop={} | {} | {} (via {}) | L{}",
                    t.file_path, t.hop, t.edge_kind, t.test_symbol, t.via_symbol, t.line_start
                );
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        let footer_owned: Option<String> = if result.truncated || result.input_truncated {
            Some(
                result
                    .truncation_reason
                    .clone()
                    .unwrap_or_else(|| "result truncated; do not treat as exhaustive".to_owned()),
            )
        } else if w.omitted() > 0 {
            Some("raise --max-tokens or pass --json for complete list".to_owned())
        } else {
            None
        };
        w.finish(footer_owned.as_deref())
    }

    pub fn format_impact(
        &self,
        target: &str,
        hops: u8,
        hits: &[ImpactHit],
        hidden_tests: usize,
        max_tokens: usize,
        limit: Option<usize>,
    ) -> String {
        self.format_impact_with_mentions(target, hops, hits, hidden_tests, max_tokens, limit, &[])
    }

    /// `format_impact`, followed by the calls of the name that are tied to no definition.
    // fcg-allow(unjustifiedAllow): mirrors format_impact with one more section
    #[allow(clippy::too_many_arguments)]
    pub fn format_impact_with_mentions(
        &self,
        target: &str,
        hops: u8,
        hits: &[ImpactHit],
        hidden_tests: usize,
        max_tokens: usize,
        limit: Option<usize>,
        mentions: &[Mention],
    ) -> String {
        let mut header = format!(
            "# fcg_impact target={target} hops={hops} hits={}",
            hits.len()
        );
        // `path: symbol:line` reads by itself; the legend is paid for only when a mark appears.
        if hits.iter().any(|h| h.hop > 1 || h.score <= WEAK_SCORE) {
            header.push_str("\n# @N = hops away, ? = weak match");
        }
        let mut w = BudgetedWriter::new(&header, max_tokens);
        let rows = impact_rows(hits);
        let asked = rows.len().min(limit.unwrap_or(usize::MAX));
        write_rows(&mut w, &rows[..asked], max_tokens);
        w.omit(rows.len() - asked);
        write_mentions(&mut w, mentions);
        let mut notes = Vec::new();
        if asked < rows.len() {
            notes.push("raise limit for the rest".to_owned());
        }
        if hidden_tests > 0 {
            notes.push(format!(
                "{hidden_tests} test callers hidden; pass includeTests=true"
            ));
        }
        let footer = (!notes.is_empty()).then(|| notes.join("; "));
        w.finish(footer.as_deref())
    }
}

/// Writes the callers within the budget. When they do not all fit with their symbols, the
/// top-ranked quarter keeps them and the rest are named by file, which still says where to look.
fn write_rows(w: &mut BudgetedWriter, rows: &[String], max_tokens: usize) {
    let wanted: usize = rows.iter().map(|row| estimate_tokens(row)).sum();
    let detail = if wanted < max_tokens {
        max_tokens
    } else {
        max_tokens / 4
    };
    let (mut spent, mut detailed) = (0, 0);
    for row in rows {
        spent += estimate_tokens(row);
        if spent > detail || (detailed > 0 && spent >= max_tokens) || !w.push_line(row) {
            break;
        }
        detailed += 1;
    }
    let mut seen: HashSet<&str> = rows[..detailed].iter().map(|row| row_file(row)).collect();
    let rest: Vec<&str> = rows[detailed..]
        .iter()
        .map(|row| row_file(row))
        .filter(|file| seen.insert(file))
        .collect();
    if rest.is_empty() {
        return;
    }
    let before = w.omitted();
    let mut listed = 0;
    if w.push_line("# more caller files, names only:") {
        for (line, files) in by_folder(&rest) {
            if !w.push_line(&line) {
                break;
            }
            listed += files;
        }
    }
    // The writer counts the line that did not fit; what matters is the files left out.
    w.omit((rest.len() - listed).saturating_sub(w.omitted() - before));
}

/// `dir/: a.ts, b.ts`, so a folder of callers states its path once; with how many files each
/// line names.
fn by_folder(files: &[&str]) -> Vec<(String, usize)> {
    let mut slot: HashMap<&str, usize> = HashMap::new();
    let mut folders: Vec<(&str, Vec<&str>)> = Vec::new();
    for &file in files {
        let (folder, name) = file.split_at(file.rfind('/').map_or(0, |at| at + 1));
        let at = *slot.entry(folder).or_insert_with(|| {
            folders.push((folder, Vec::new()));
            folders.len() - 1
        });
        folders[at].1.push(name);
    }
    let mut lines = Vec::new();
    for (folder, names) in folders {
        for chunk in names.chunks(NAMES_PER_LINE) {
            let line = match chunk {
                [name] => format!("{folder}{name}"),
                _ if folder.is_empty() => chunk.join(", "),
                _ => format!("{folder}: {}", chunk.join(", ")),
            };
            lines.push((line, chunk.len()));
        }
    }
    lines
}

/// A line over budget is dropped whole, so none holds a large share of a folder.
const NAMES_PER_LINE: usize = 12;

fn row_file(row: &str) -> &str {
    let file = row.split_once(": ").map_or(row, |(file, _)| file);
    file.split_once(" @").map_or(file, |(file, _)| file)
}

/// Short enough that one busy file cannot lose all its callers to the token budget at once.
const HITS_PER_ROW: usize = 8;

/// At or below this a direct hit is a name-only guess rather than a resolved edge.
const WEAK_SCORE: f32 = 0.35;

/// One row per file and hop, in the order `hits` ranks them, so no path or signature repeats.
pub(super) fn impact_rows(hits: &[ImpactHit]) -> Vec<String> {
    let mut slot: HashMap<(u8, &str), usize> = HashMap::new();
    let mut groups: Vec<(u8, &str, Vec<String>)> = Vec::new();
    for hit in hits {
        let file = hit.file_path.as_str();
        let at = *slot.entry((hit.hop, file)).or_insert_with(|| {
            groups.push((hit.hop, file, Vec::new()));
            groups.len() - 1
        });
        groups[at].2.push(impact_entry(hit));
    }
    let mut rows = Vec::with_capacity(groups.len());
    for (hop, file, entries) in groups {
        let depth = if hop > 1 {
            format!(" @{hop}")
        } else {
            String::new()
        };
        for chunk in entries.chunks(HITS_PER_ROW) {
            rows.push(format!("{file}{depth}: {}", chunk.join(", ")));
        }
    }
    rows
}

fn impact_entry(hit: &ImpactHit) -> String {
    let weak = if hit.score <= WEAK_SCORE { "?" } else { "" };
    let calls = hit.edge_kind == "CALLS";
    if hit.symbol == hit.file_path {
        // The file itself: an import statement or a call outside any function.
        let what = if calls {
            "top-level".to_owned()
        } else {
            hit.edge_kind.to_ascii_lowercase()
        };
        return format!("{what}{weak}");
    }
    let tag = if calls {
        String::new()
    } else {
        format!(" [{}]", hit.edge_kind)
    };
    format!("{}:{}{weak}{tag}", hit.symbol, hit.line_start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(hop: u8, score: f32, edge: &str, file: &str, symbol: &str, line: u32) -> ImpactHit {
        ImpactHit {
            hop,
            score,
            edge_kind: edge.to_owned(),
            file_path: file.to_owned(),
            line_start: line,
            line_end: line + 3,
            symbol: symbol.to_owned(),
            signature: format!("fn {symbol}()"),
            is_test: false,
        }
    }

    #[test]
    fn groups_by_file_and_marks_what_is_not_a_plain_direct_call() {
        let hits = [
            hit(1, 0.9, "IMPORTS", "a.rs", "a.rs", 1),
            hit(1, 0.9, "CALLS", "a.rs", "one", 10),
            hit(1, 0.9, "IMPLEMENTS", "b.rs", "Two", 4),
            hit(1, 0.9, "CALLS", "a.rs", "three", 30),
            hit(2, 0.2, "CALLS", "a.rs", "far", 50),
            hit(2, 0.6, "CALLS", "c.rs", "c.rs", 1),
        ];
        assert_eq!(
            impact_rows(&hits),
            [
                "a.rs: imports, one:10, three:30",
                "b.rs: Two:4 [IMPLEMENTS]",
                "a.rs @2: far:50?",
                "c.rs @2: top-level",
            ]
        );
    }

    #[test]
    fn splits_a_busy_file_into_several_rows() {
        let hits: Vec<ImpactHit> = (0..10)
            .map(|i| hit(1, 0.9, "CALLS", "a.rs", "f", i))
            .collect();
        let rows = impact_rows(&hits);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.starts_with("a.rs: ")));
    }
}
