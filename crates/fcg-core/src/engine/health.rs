use std::collections::{HashMap, HashSet};

use crate::cas::FLAG_BINARY;
use crate::error::FcgError;
use crate::fs_guard::read_bounded_bytes;
use crate::git::git_changed_files;
use crate::graph::{self, CodeGraph};
use crate::ir::{Lang, ParsedFile};

use super::Engine;

impl Engine {
    /// Detects unused non-test symbols with zero incoming graph references.
    pub fn dead(
        &self,
        ignore_patterns: &[String],
        exported_only: bool,
        limit: usize,
    ) -> Result<crate::health::DeadCodeResult, FcgError> {
        let graph = self.load_graph()?;
        let mut result =
            crate::health::find_dead_symbols(&graph, ignore_patterns, exported_only, usize::MAX)?;
        self.drop_mentioned(&graph, &mut result.symbols);
        result.total_dead = result.symbols.len();
        result.truncated = result.total_dead > limit.max(1);
        result.symbols.truncate(limit.max(1));
        Ok(result)
    }

    /// The graph has no edge for a value reference (a constant read, a callback passed by name),
    /// so anything named outside its own definition is not reported as dead.
    fn drop_mentioned(&self, graph: &CodeGraph, symbols: &mut Vec<crate::health::DeadSymbol>) {
        let mut mentions: HashMap<&str, Vec<(&str, u32)>> = symbols
            .iter()
            .map(|s| (s.name.as_str(), Vec::new()))
            .collect();
        for (_, path) in graph.files_iter() {
            if matches!(Lang::from_rel_path(path), Lang::Markdown | Lang::Text) {
                continue;
            }
            let Some(bytes) = read_bounded_bytes(
                &self.paths.repo_root.join(path),
                self.config.index.max_file_size_bytes,
            ) else {
                continue;
            };
            for (line, text) in (1u32..).zip(String::from_utf8_lossy(&bytes).lines()) {
                for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')) {
                    if let Some(seen) = mentions.get_mut(word) {
                        seen.push((path, line));
                    }
                }
            }
        }
        let keep: Vec<bool> = symbols
            .iter()
            .map(|s| {
                mentions.get(s.name.as_str()).is_none_or(|seen| {
                    seen.iter().all(|&(path, line)| {
                        path == s.path && (s.line_start..=s.line_end).contains(&line)
                    })
                })
            })
            .collect();
        let mut keep = keep.into_iter();
        symbols.retain(|_| keep.next().unwrap_or(true));
    }

    /// Detects file-level circular import dependencies.
    pub fn cycles(&self, max_cycles: usize) -> Result<crate::health::CyclesResult, FcgError> {
        let graph = self.load_graph()?;
        Ok(crate::health::find_import_cycles(&graph, max_cycles))
    }

    /// Evaluates configured `[[boundaries]]` rules in `.fcg.toml` against graph edges.
    pub fn boundaries(&self) -> Result<crate::health::BoundaryCheckResult, FcgError> {
        let graph = self.load_graph()?;
        crate::health::check_boundaries(&graph, &self.config.boundaries, None)
    }

    /// Pre-flight checks proposed `from -> to` file edges against `[[boundaries]]` rules
    /// and optionally detects newly introduced circular import cycles.
    pub fn check_planned_edges(
        &self,
        planned: &[(String, String)],
        check_cycles: bool,
    ) -> Result<crate::health::EdgeCheckResult, FcgError> {
        let graph = self.load_graph()?;
        crate::health::check_planned_edges(&graph, &self.config.boundaries, planned, check_cycles)
    }

    /// Builds a compact, token-budgeted pre-edit design brief (`fcg plan`).
    pub fn design_plan(
        &self,
        target: &str,
        hops: u8,
        include_tests: bool,
    ) -> Result<crate::design::DesignPlan, FcgError> {
        let graph = self.load_graph()?;
        crate::design::build_design_plan(
            &graph,
            &self.config.boundaries,
            target,
            hops,
            include_tests,
        )
    }

    /// Ranks files by git churn x graph fan-in (`fcg hotspots`).
    pub fn hotspots(
        &self,
        max_commits: usize,
        limit: usize,
    ) -> Result<crate::hotspots::HotspotsResult, FcgError> {
        let graph = self.load_graph()?;
        crate::hotspots::compute_hotspots(&self.paths.repo_root, &graph, max_commits, limit)
    }

    /// Clusters files into architectural communities via deterministic label propagation.
    pub fn communities(
        &self,
        min_size: usize,
        max_communities: usize,
    ) -> Result<crate::health::CommunitiesResult, FcgError> {
        let graph = self.load_graph()?;
        Ok(crate::health::find_communities(
            &graph,
            min_size,
            max_communities,
        ))
    }

    /// Computes bounded git blame author/commit summary for a single file.
    pub fn blame_summary(
        &self,
        rel_path: &str,
        limit: usize,
    ) -> Result<crate::hotspots::BlameSummaryResult, FcgError> {
        crate::hotspots::compute_blame_summary(&self.paths.repo_root, rel_path, limit)
    }

    /// Computes exported/public signature drift relative to `git_ref` (`fcg api-diff`).
    pub fn api_diff(&self, git_ref: &str) -> Result<crate::api_diff::ApiDiffResult, FcgError> {
        let graph = self.load_graph()?;
        crate::api_diff::compute_api_diff(&self.paths.repo_root, &graph, git_ref)
    }

    /// Builds a PR / diff risk briefing for a git ref or range (e.g. `HEAD`, `main..HEAD`).
    pub fn review(
        &self,
        git_ref_or_prefixed: &str,
        hops: u8,
    ) -> Result<crate::review::ReviewResult, FcgError> {
        let graph = self.load_graph()?;
        let git_ref = git_ref_or_prefixed
            .strip_prefix("git:")
            .unwrap_or(git_ref_or_prefixed);
        let changed_files = git_changed_files(&self.paths.repo_root, git_ref)?;
        let orphaned = self.dependents_of_deleted(&graph, &changed_files)?;
        crate::review::build_review_briefing(
            &graph,
            git_ref,
            &changed_files,
            &orphaned,
            &self.config.boundaries,
            hops,
        )
    }

    /// Indexed files that import something in `changed` which no longer exists.
    pub(super) fn dependents_of_deleted(
        &self,
        graph: &CodeGraph,
        changed: &HashSet<String>,
    ) -> Result<HashSet<String>, FcgError> {
        let indexed: HashSet<&str> = graph.files_iter().map(|(_, p)| p).collect();
        let deleted: Vec<String> = changed
            .iter()
            .filter(|p| !indexed.contains(p.as_str()) && !self.paths.repo_root.join(p).exists())
            .cloned()
            .collect();
        if deleted.is_empty() {
            return Ok(HashSet::new());
        }
        let entries = self.manifest.load()?.entries;
        let hashes: Vec<[u8; 32]> = entries.iter().map(|(_, e)| e.hash).collect();
        let mut blobs = self.cas.load_blobs(&hashes)?;
        let parsed: Vec<(String, ParsedFile)> = entries
            .into_iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .filter_map(|(path, e)| Some((path, blobs.remove(&e.hash)?.0)))
            .collect();
        Ok(graph::importers_of_missing(
            &self.paths.repo_root,
            &parsed,
            &deleted,
        ))
    }
}
