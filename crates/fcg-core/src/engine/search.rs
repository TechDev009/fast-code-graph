use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::budget::BudgetedWriter;
use crate::error::FcgError;
use crate::fs_guard::{contains_ascii_ignore_case, read_confined_text, scan_in_order};
use crate::ids::FileId;
use crate::ir::SymbolKind;
use crate::types::{FindHit, FindKind, FindOptions, FIND_TRUNCATED_KIND};
use crate::walker;

use super::Engine;

const MAX_TEXT_CANDIDATE_FILES: usize = 5_000;
const MAX_TEXT_SCAN_BYTES: usize = 64 * 1024 * 1024;
const MAX_TEXT_HITS: usize = 80;
const MAX_ALTERNATIVES: usize = 8;

impl Engine {
    pub fn find(
        &self,
        query: &str,
        kind: FindKind,
        path_prefix: Option<&str>,
    ) -> Result<Vec<FindHit>, FcgError> {
        self.find_with_options(query, kind, path_prefix, FindOptions::default())
    }

    /// The query is literal. Only when that finds nothing are `a|b` and grep's `a\|b` read as
    /// alternatives, so code containing a pipe still matches itself.
    pub fn find_with_options(
        &self,
        query: &str,
        kind: FindKind,
        path_prefix: Option<&str>,
        opts: FindOptions,
    ) -> Result<Vec<FindHit>, FcgError> {
        let mut hits = self.find_literal(query, kind, path_prefix, opts)?;
        let alternatives: Vec<&str> = query
            .split('|')
            .map(|part| part.strip_suffix('\\').unwrap_or(part))
            .filter(|part| !part.trim().is_empty())
            .take(MAX_ALTERNATIVES)
            .collect();
        if alternatives.len() < 2 || hits.iter().any(|h| h.kind != FIND_TRUNCATED_KIND) {
            return Ok(hits);
        }
        let mut seen: HashSet<(String, u32)> = HashSet::new();
        for part in alternatives {
            for hit in self.find_literal(part, kind, path_prefix, opts)? {
                if seen.insert((hit.path.clone(), hit.line)) {
                    hits.push(hit);
                }
            }
        }
        sort_and_limit_find_hits(&mut hits, opts.limit);
        Ok(hits)
    }

    fn find_literal(
        &self,
        query: &str,
        kind: FindKind,
        path_prefix: Option<&str>,
        opts: FindOptions,
    ) -> Result<Vec<FindHit>, FcgError> {
        let graph = self.load_graph()?;
        let q_lower = query.to_ascii_lowercase();
        let q_bytes = q_lower.as_bytes();
        let mut text_incomplete = false;
        let mut hits: Vec<FindHit> = Vec::new();
        let mut seen: HashSet<(String, u32)> = HashSet::new();
        let push_sym = |seen: &mut HashSet<(String, u32)>,
                        hits: &mut Vec<FindHit>,
                        score: f32,
                        sym: &crate::graph::SymbolView<'_>,
                        path: &str| {
            if seen.insert((path.to_owned(), sym.line_start)) {
                hits.push(FindHit {
                    score,
                    kind: sym.kind.as_str().to_owned(),
                    path: path.to_owned(),
                    line: sym.line_start,
                    label: sym.signature.to_owned(),
                });
            }
        };

        // 0. O(log N) exact/case-insensitive symbol fast-path via sorted `name_index`.
        // When an identifier or exact route symbol matches, skip the linear symbol scan and
        // disk text reads (callers needing raw call-site lines can pass `kind=text` or `fcg_impact`).
        if matches!(kind, FindKind::All | FindKind::Symbol) && !query.is_empty() {
            for sym in graph.lookup_symbols_by_name_ci(query) {
                let Some(path) = graph.file_path(sym.file_id) else {
                    continue;
                };
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                if opts.exact && sym.name != query {
                    continue;
                }
                let score = if sym.name == query { 1.0 } else { 0.98 };
                push_sym(&mut seen, &mut hits, score, &sym, path);
            }
            if !hits.is_empty()
                && (opts.exact || is_identifier_like(query) || query.starts_with('/'))
            {
                sort_and_limit_find_hits(&mut hits, opts.limit);
                return Ok(hits);
            }
        }

        // 1. Symbol prefix/substring matches (fallback when O(log N) exact lookup had no hits)
        if !opts.exact && matches!(kind, FindKind::All | FindKind::Symbol) {
            for sym in graph.symbols_iter() {
                if sym.kind == SymbolKind::File {
                    continue;
                }
                let Some(path) = graph.file_path(sym.file_id) else {
                    continue;
                };
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                let score = if sym.name.eq_ignore_ascii_case(query) {
                    1.0
                } else if sym.name.len() >= query.len()
                    && sym.name.as_bytes()[..query.len()].eq_ignore_ascii_case(q_bytes)
                {
                    0.88
                } else if contains_ascii_ignore_case(sym.name.as_bytes(), q_bytes) {
                    0.72
                } else {
                    continue;
                };
                push_sym(&mut seen, &mut hits, score, &sym, path);
            }
        }

        // 2. File path matches
        if matches!(kind, FindKind::All | FindKind::File) {
            for (_, path) in graph.files_iter() {
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                let file_matched = if opts.exact {
                    path == query
                        || Path::new(path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n == query)
                } else {
                    contains_ascii_ignore_case(path.as_bytes(), q_bytes)
                };
                if file_matched {
                    let score = if path.len() >= query.len()
                        && path.as_bytes()[path.len() - query.len()..].eq_ignore_ascii_case(q_bytes)
                    {
                        0.90
                    } else {
                        0.65
                    };
                    if seen.insert((path.to_owned(), 1)) {
                        hits.push(FindHit {
                            score,
                            kind: "file".to_owned(),
                            path: path.to_owned(),
                            line: 1,
                            label: path.to_owned(),
                        });
                    }
                }
            }
        }

        // 3. Trigram-accelerated full-text search across ALL non-binary files (including MD/JSON/TOML/YML)
        if matches!(kind, FindKind::All | FindKind::Text) && !q_bytes.is_empty() {
            let trigram_idx = self.load_trigrams()?;
            let candidates: Vec<FileId> = match trigram_idx.query_candidates(query) {
                Some(cands) => cands,
                None => graph.files_iter().map(|(id, _)| id).collect(),
            };
            let paths: Vec<_> = candidates
                .into_iter()
                .filter_map(|fid| graph.file_path(fid))
                .filter(|path| path_prefix.is_none_or(|pref| path.starts_with(pref)))
                .collect();
            let unscanned = paths.len().saturating_sub(MAX_TEXT_CANDIDATE_FILES);
            let paths: Vec<_> = paths.into_iter().take(MAX_TEXT_CANDIDATE_FILES).collect();
            let readable = walker::readable_paths_with_config(
                &self.paths.repo_root,
                &self.config,
                paths.iter().copied(),
            )?;
            let repo_root = &self.paths.repo_root;
            let max_file_bytes = self.config.index.max_file_size_bytes;
            let exact_mode = opts.exact;

            let (found, capped) =
                scan_in_order(&paths, MAX_TEXT_SCAN_BYTES, MAX_TEXT_HITS, |&path| {
                    let content = read_confined_text(&readable, repo_root, path, max_file_bytes)?;
                    let mut local = Vec::new();
                    for (idx, line) in content.lines().enumerate() {
                        let line_matched = if exact_mode {
                            line.contains(query)
                        } else {
                            contains_ascii_ignore_case(line.as_bytes(), q_bytes)
                        };
                        if line_matched {
                            local.push(FindHit {
                                score: 0.55,
                                kind: "text".to_owned(),
                                path: path.to_owned(),
                                line: u32::try_from(idx + 1).unwrap_or(u32::MAX),
                                label: crate::ir::compact_signature(line, 110),
                            });
                            // One past the cap tells `scan_in_order` the list was cut.
                            if local.len() > MAX_TEXT_HITS {
                                break;
                            }
                        }
                    }
                    Some((content.len(), local))
                });
            text_incomplete = capped || unscanned > 0;
            for h in found {
                if seen.insert((h.path.clone(), h.line)) {
                    hits.push(h);
                }
            }
        }

        // 4. Identifier-split BM25 conceptual + synonym matches
        if !opts.exact
            && kind == FindKind::All
            && (query.contains(char::is_whitespace)
                || (hits.len() < 5
                    && crate::bm25::has_synonym_expansion(
                        query,
                        self.config.search.enable_synonyms,
                        &self.config.search.synonyms,
                    )))
        {
            let bm25_idx = self.load_bm25()?;
            for (sym_id, bm25_score) in bm25_idx.query_with_synonyms(
                query,
                self.config.search.enable_synonyms,
                &self.config.search.synonyms,
                24,
            ) {
                let Some(sym) = graph.symbol(sym_id) else {
                    continue;
                };
                if sym.kind == SymbolKind::File {
                    continue;
                }
                let Some(path) = graph.file_path(sym.file_id) else {
                    continue;
                };
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        continue;
                    }
                }
                if seen.insert((path.to_owned(), sym.line_start)) {
                    hits.push(FindHit {
                        score: bm25_score,
                        kind: sym.kind.as_str().to_owned(),
                        path: path.to_owned(),
                        line: sym.line_start,
                        label: sym.signature.to_owned(),
                    });
                }
            }
        }

        // 5. Opt-in local dense-vector semantic fallback (`--features neural`)
        #[cfg(feature = "neural")]
        if !opts.exact && kind == FindKind::All && query.contains(char::is_whitespace) {
            for (sym_id, sim) in crate::neural::rank_symbols(&graph, query, path_prefix, 16, 0.22) {
                let Some(sym) = graph.symbol(sym_id) else {
                    continue;
                };
                let Some(path) = graph.file_path(sym.file_id) else {
                    continue;
                };
                if seen.insert((path.to_owned(), sym.line_start)) {
                    hits.push(FindHit {
                        score: 0.45 * sim,
                        kind: sym.kind.as_str().to_owned(),
                        path: path.to_owned(),
                        line: sym.line_start,
                        label: sym.signature.to_owned(),
                    });
                }
            }
        }

        sort_and_limit_find_hits(&mut hits, opts.limit);
        if text_incomplete {
            hits.push(FindHit {
                score: 0.0,
                kind: FIND_TRUNCATED_KIND.to_owned(),
                path: String::new(),
                line: 0,
                label: "text scan stopped early; narrow with a path prefix".to_owned(),
            });
        }

        Ok(hits)
    }

    /// For each needle, the alphabetically first indexed file containing it. Reads every
    /// candidate file once however many needles there are.
    pub(crate) fn first_text_matches(
        &self,
        needles: &[String],
    ) -> Result<HashMap<String, String>, FcgError> {
        let graph = self.load_graph()?;
        let trigrams = self.load_trigrams()?;
        let every_file: Vec<FileId> = graph.files_iter().map(|(id, _)| id).collect();
        let mut by_path: std::collections::BTreeMap<&str, Vec<&String>> = Default::default();
        for needle in needles {
            let candidates = trigrams.query_candidates(needle);
            for &fid in candidates.as_deref().unwrap_or(&every_file) {
                if let Some(path) = graph.file_path(fid) {
                    by_path.entry(path).or_default().push(needle);
                }
            }
        }
        let readable = walker::readable_paths_with_config(
            &self.paths.repo_root,
            &self.config,
            by_path.keys().copied(),
        )?;
        let mut found: HashMap<String, String> = HashMap::new();
        for (path, wanted) in by_path {
            if !readable.contains(path) || wanted.iter().all(|n| found.contains_key(*n)) {
                continue;
            }
            let Some(content) = read_confined_text(
                &readable,
                &self.paths.repo_root,
                path,
                self.config.index.max_file_size_bytes,
            ) else {
                continue;
            };
            for needle in wanted {
                if !found.contains_key(needle)
                    && contains_ascii_ignore_case(content.as_bytes(), needle.as_bytes())
                {
                    found.insert(needle.clone(), path.to_owned());
                }
            }
        }
        Ok(found)
    }

    pub fn format_find(&self, query: &str, hits: &[FindHit], max_tokens: usize) -> String {
        self.format_find_with_options(query, hits, max_tokens, false)
    }

    pub fn format_find_with_options(
        &self,
        query: &str,
        hits: &[FindHit],
        max_tokens: usize,
        compact: bool,
    ) -> String {
        let visible: Vec<&FindHit> = hits
            .iter()
            .filter(|h| h.kind != FIND_TRUNCATED_KIND)
            .collect();
        let header = if compact {
            format!("# fcg_find query={query} total={}", visible.len())
        } else {
            format!(
                "# fcg_find query={query} total={}\n# fmt: score | kind | path:line | match",
                visible.len()
            )
        };
        let mut w = BudgetedWriter::new(&header, max_tokens);
        if compact {
            let mut by_file: Vec<(&str, Vec<&FindHit>)> = Vec::new();
            for h in visible {
                if let Some((_, list)) = by_file.iter_mut().find(|(p, _)| *p == h.path.as_str()) {
                    list.push(h);
                } else {
                    by_file.push((h.path.as_str(), vec![h]));
                }
            }
            'outer: for (path, group) in by_file {
                if !w.push_line(&format!("## {path}")) {
                    break;
                }
                for h in group {
                    let row = format!("  :{} {} {}", h.line, h.kind, h.label);
                    if !w.push_line(&row) {
                        break 'outer;
                    }
                }
            }
        } else {
            for h in visible {
                let row = format!(
                    "{:.2} | {} | {}:{} | {}",
                    h.score, h.kind, h.path, h.line, h.label
                );
                if !w.push_line(&row) {
                    break;
                }
            }
        }
        let truncated = hits.iter().find(|h| h.kind == FIND_TRUNCATED_KIND);
        let extra = truncated.map(|h| h.label.as_str()).or_else(|| {
            (w.omitted() > 0)
                .then_some("narrow with pathPrefix, limit, exact, or kind=symbol|file|text|refs")
        });
        w.finish(extra)
    }
}

fn is_identifier_like(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
}

pub(crate) fn query_targets_config(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '.')
        .any(|tok| {
            matches!(
                tok,
                "config"
                    | "configuration"
                    | "manifest"
                    | "package"
                    | "package.json"
                    | "cargo.toml"
                    | "toml"
                    | "json"
                    | "yaml"
                    | "yml"
                    | "version"
                    | "rust-version"
                    | "setting"
                    | "settings"
                    | "extension"
                    | "provider"
                    | "script"
                    | "scripts"
                    | "dependency"
                    | "dependencies"
                    | "workspace"
                    | "workflow"
                    | "env"
                    | "dotenv"
            )
        })
}

pub(crate) fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    lower.contains("/test/")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || lower.starts_with("tests/")
        || lower.starts_with("test/")
        || file_name == "tests.rs"
        || file_name == "test.rs"
        || (file_name.starts_with("tests_") && file_name.ends_with(".rs"))
        || (file_name.starts_with("test_")
            && (file_name.ends_with(".rs") || file_name.ends_with(".py")))
        || file_name.ends_with("_tests.rs")
        || lower.ends_with("_test.rs")
        || lower.ends_with("_test.go")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".test.js")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
        || lower.ends_with(".spec.js")
        || lower.ends_with("_test.py")
}

fn sort_and_limit_find_hits(hits: &mut Vec<FindHit>, limit: Option<usize>) {
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
    });
    if let Some(lim) = limit {
        hits.truncate(lim.clamp(1, 500));
    }
}
