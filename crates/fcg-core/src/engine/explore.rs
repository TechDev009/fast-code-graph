use std::collections::{HashMap, HashSet};

use super::graph_ops::impact_rows;
use super::search::{is_test_path, query_targets_config};
use crate::budget::{enforce_token_budget, estimate_tokens, BudgetedWriter};
use crate::error::FcgError;
use crate::graph::ImpactDirection;
use crate::ids::SymbolId;
use crate::ir::{SymbolKind, SYM_FLAG_EXPORTED};
use crate::types::{ExploreEntry, ExploreResult, FindKind, SliceEntry};

use super::Engine;

impl Engine {
    /// Single-call intelligent code exploration: decomposes a natural-language question or
    /// symbol query into ranked entry points (via exact/CI symbol lookup, identifier-split BM25,
    /// and trigram full-text fallback), slices the top definitions, and expands callers/callees
    /// across the CSR call graph within a single token budget.
    pub fn explore(
        &self,
        query: &str,
        path_prefix: Option<&str>,
        max_entry_points: usize,
        hops: u8,
        include_tests: bool,
    ) -> Result<ExploreResult, FcgError> {
        let graph = self.load_graph()?;
        let bm25_idx = self.load_bm25()?;
        let limit = max_entry_points.clamp(1, 8);
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(ExploreResult {
                query: String::new(),
                entries: Vec::new(),
                slices: Vec::new(),
                related: Vec::new(),
                callees: Vec::new(),
                hidden_tests: 0,
            });
        }

        let mut cand_scores: HashMap<SymbolId, f32> = HashMap::new();
        let mut record_sym = |sym_id: SymbolId, score: f32| {
            cand_scores
                .entry(sym_id)
                .and_modify(|s| {
                    if score > *s {
                        *s = score;
                    }
                })
                .or_insert(score);
        };

        // 1. Exact / case-insensitive lookup on the full query string.
        for sym in graph.lookup_symbols_by_name_ci(trimmed) {
            if sym.kind == SymbolKind::File {
                continue;
            }
            let base = if sym.name == trimmed { 1.0 } else { 0.96 };
            record_sym(sym.id, base);
        }

        // 2. Per-token exact/CI symbol lookup for multi-word queries mentioning specific code
        // identifiers (snake_case, kebab-case, camelCase/PascalCase with internal uppercase,
        // dotted keys, or route paths). Plain English words and capitalized proper nouns
        // (e.g. "Vite", "React", "Server") are left to BM25 so they don't hijack results by
        // matching `package.json` keys or single-word symbols.
        let config_intent = query_targets_config(trimmed);
        for raw_tok in trimmed.split(|c: char| {
            !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '/' | '-' | '.'))
        }) {
            let tok = raw_tok.trim_matches(|c: char| matches!(c, '/' | '-' | '.'));
            let has_internal_upper = tok.len() >= 3
                && tok.as_bytes()[1..].iter().any(|b| b.is_ascii_uppercase())
                && tok.bytes().any(|b| b.is_ascii_lowercase());
            let looks_like_code_ident = tok.contains('_')
                || tok.contains('-')
                || tok.contains('/')
                || tok.contains('.')
                || has_internal_upper;
            if tok.len() < 3
                || !looks_like_code_ident
                || crate::bm25::is_query_stopword(&tok.to_ascii_lowercase())
            {
                continue;
            }
            for sym in graph.lookup_symbols_by_name_ci(tok) {
                if matches!(sym.kind, SymbolKind::File | SymbolKind::Heading) {
                    continue;
                }
                if sym.kind == SymbolKind::ConfigKey
                    && !config_intent
                    && !tok.contains('.')
                    && !tok.contains('-')
                {
                    continue;
                }
                let base = if sym.name == tok { 0.94 } else { 0.88 };
                record_sym(sym.id, base);
            }
        }

        // 3. Identifier-split BM25 conceptual + synonym ranking across symbol names, paths, and signatures.
        for (sym_id, bm25_score) in bm25_idx.query_with_synonyms(
            trimmed,
            self.config.search.enable_synonyms,
            &self.config.search.synonyms,
            32,
        ) {
            let Some(sym) = graph.symbol(sym_id) else {
                continue;
            };
            if sym.kind == SymbolKind::File {
                continue;
            }
            record_sym(sym_id, bm25_score);
        }

        // Filter by path_prefix, boost exported symbols, prefer code definitions over incidental
        // doc headings/data keys when BM25 scores are close (unless the query explicitly targets
        // config/manifest files), and downrank tests when !include_tests.
        let mut scored: Vec<(SymbolId, f32)> = cand_scores
            .into_iter()
            .filter_map(|(sym_id, mut score)| {
                let sym = graph.symbol(sym_id)?;
                let path = graph.file_path(sym.file_id)?;
                if let Some(pref) = path_prefix {
                    if !path.starts_with(pref) {
                        return None;
                    }
                }
                if (sym.flags & SYM_FLAG_EXPORTED) != 0 {
                    score += 0.04;
                }
                if score < 0.85 {
                    match sym.kind {
                        SymbolKind::Heading => score *= 0.55,
                        SymbolKind::ConfigKey if !config_intent => {
                            let is_fixture_or_bench = path.starts_with("bench/")
                                || path.contains("/bench/")
                                || path.contains("/fixtures/");
                            score *= if is_fixture_or_bench { 0.45 } else { 0.85 };
                        }
                        _ => {}
                    }
                }
                if !include_tests && is_test_path(path) {
                    score *= 0.50;
                }
                Some((sym_id, score.min(1.0)))
            })
            .collect();

        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut entries: Vec<ExploreEntry> = Vec::new();
        let mut seed_candidates: Vec<(SymbolId, f32)> = Vec::new();
        let mut slice_candidates: Vec<(String, f32)> = Vec::new();
        let mut seen_loc: HashSet<(String, u32)> = HashSet::new();

        for (sym_id, score) in scored {
            if entries.len() >= limit {
                break;
            }
            let Some(sym) = graph.symbol(sym_id) else {
                continue;
            };
            let Some(path) = graph.file_path(sym.file_id) else {
                continue;
            };
            if !seen_loc.insert((path.to_owned(), sym.line_start)) {
                continue;
            }
            seed_candidates.push((sym_id, score));
            slice_candidates.push((format!("{path}:{}-{}", sym.line_start, sym.line_end), score));
            entries.push(ExploreEntry {
                score,
                kind: sym.kind.as_str().to_owned(),
                path: path.to_owned(),
                line_start: sym.line_start,
                line_end: sym.line_end,
                symbol: sym.name.to_owned(),
                signature: sym.signature.to_owned(),
            });
        }

        // Focus graph expansion and source slicing on high-confidence hits when an exact/near-exact
        // symbol match exists so weak BM25 fallbacks don't drown out true callers or waste tokens.
        let top_score = entries.first().map_or(0.0, |e| e.score);
        let seed_ids: Vec<SymbolId> = if top_score >= 0.85 {
            seed_candidates
                .iter()
                .filter(|(_, s)| *s >= 0.85)
                .map(|(id, _)| *id)
                .collect()
        } else {
            seed_candidates
                .iter()
                .filter(|(_, s)| *s >= top_score * 0.70)
                .take(2)
                .map(|(id, _)| *id)
                .collect()
        };
        let mut slice_spans: Vec<String> = if top_score >= 0.85 {
            slice_candidates
                .into_iter()
                .filter(|(_, s)| *s >= 0.85)
                .map(|(span, _)| span)
                .collect()
        } else {
            slice_candidates.into_iter().map(|(span, _)| span).collect()
        };

        // 4. Fallback to hybrid trigram/file search for non-code files (TOML/JSON/MD/YAML) or literals.
        let has_only_single_line = !entries.is_empty()
            && entries
                .iter()
                .all(|e| e.line_end <= e.line_start.saturating_add(1));
        let mut context_lines = if has_only_single_line { 2u32 } else { 1u32 };
        if entries.is_empty() {
            let fallback_hits = self.find(trimmed, FindKind::All, path_prefix)?;
            for h in fallback_hits.into_iter().take(limit) {
                if !seen_loc.insert((h.path.clone(), h.line)) {
                    continue;
                }
                slice_spans.push(format!("{}:{}", h.path, h.line));
                entries.push(ExploreEntry {
                    score: h.score,
                    kind: h.kind,
                    path: h.path,
                    line_start: h.line,
                    line_end: h.line,
                    symbol: h.label.clone(),
                    signature: h.label,
                });
            }
            context_lines = 4;
        }

        // 5. Graph-aware expansion (callers + callees + cross-boundary bridges).
        let expand = |direction| {
            if seed_ids.is_empty() {
                (Vec::new(), 0)
            } else {
                graph.impact(&seed_ids, direction, hops.clamp(1, 3), include_tests)
            }
        };
        let (related, hidden_callers) = expand(ImpactDirection::Callers);
        let (callees, hidden_callees) = expand(ImpactDirection::Callees);
        let hidden_tests = hidden_callers + hidden_callees;

        // 6. Exact confined source slices for entry points.
        let slices = if slice_spans.is_empty() {
            Vec::new()
        } else {
            self.slice(&slice_spans, context_lines).unwrap_or_default()
        };

        Ok(ExploreResult {
            query: trimmed.to_owned(),
            entries,
            slices,
            related,
            callees,
            hidden_tests,
        })
    }

    /// Formats an `ExploreResult` within a hard token budget, allowing callers (such as `fcg-mcp`)
    /// to supply a custom slice formatter (e.g. session-deduplicated slicing).
    pub fn format_explore_with_slices<F>(
        &self,
        result: &ExploreResult,
        max_tokens: usize,
        format_slices: F,
    ) -> String
    where
        F: FnOnce(&[SliceEntry], usize) -> String,
    {
        let entry_budget = (max_tokens * 24 / 100).max(48).min(max_tokens);
        let header = format!(
            "# fcg_explore query={} entries={} callers={} callees={}\n# entries: score | kind | path:lines | sig",
            result.query,
            result.entries.len(),
            result.related.len(),
            result.callees.len()
        );
        let mut w_entries = BudgetedWriter::new(&header, entry_budget);
        for e in &result.entries {
            let sig = if e.signature.contains(&e.symbol) {
                e.signature.as_str()
            } else {
                e.symbol.as_str()
            };
            let row = format!(
                "{:.2} | {} | {}:{}-{} | {}",
                e.score, e.kind, e.path, e.line_start, e.line_end, sig
            );
            if !w_entries.push_line(&row) {
                break;
            }
        }
        let entries_txt = w_entries.finish(None);
        let mut out = entries_txt;

        let used = estimate_tokens(&out);
        let remaining = max_tokens.saturating_sub(used);
        let has_related =
            !result.related.is_empty() || !result.callees.is_empty() || result.hidden_tests > 0;
        let reserved_rel = if has_related {
            (max_tokens * 22 / 100).clamp(80, remaining.saturating_sub(96).max(80))
        } else {
            0
        };

        if !result.slices.is_empty() && remaining > 32 {
            let slice_budget = if has_related {
                remaining
                    .saturating_sub(reserved_rel)
                    .max(remaining / 2)
                    .min(remaining.saturating_sub(4))
            } else {
                remaining.saturating_sub(4)
            };
            let slices_txt = format_slices(&result.slices, slice_budget);
            if !slices_txt.is_empty() {
                out.push_str("\n# code\n");
                out.push_str(&slices_txt);
            }
        }

        let used_after_slices = estimate_tokens(&out);
        let rel_budget = max_tokens.saturating_sub(used_after_slices);
        if has_related && rel_budget > 48 {
            let mut w_rel = BudgetedWriter::new("# @N = hops away, ? = weak match", rel_budget);
            let rows = [
                ("# callers:", &result.related),
                ("# callees:", &result.callees),
            ]
            .into_iter()
            .filter(|(_, hits)| !hits.is_empty())
            .flat_map(|(title, hits)| std::iter::once(title.to_owned()).chain(impact_rows(hits)));
            for row in rows {
                if !w_rel.push_line(&row) {
                    break;
                }
            }
            let footer = if result.hidden_tests > 0 {
                Some(format!(
                    "{} test callers hidden; pass includeTests=true",
                    result.hidden_tests
                ))
            } else {
                None
            };
            out.push('\n');
            out.push_str(&w_rel.finish(footer.as_deref()));
        }

        enforce_token_budget(&out, max_tokens)
    }

    pub fn format_explore(&self, result: &ExploreResult, max_tokens: usize) -> String {
        self.format_explore_with_slices(result, max_tokens, |slices, budget| {
            self.format_slice(slices, budget)
        })
    }
}
