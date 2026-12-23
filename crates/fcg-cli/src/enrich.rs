use std::collections::HashMap;
use std::path::Path;

use fcg_core::graph::{EnrichSiteKind, EnrichSiteOptions, HeuristicCallSite};
use fcg_core::sem_cas::{
    edges_key, SemCasStore, SemanticEdgeRecord, NS_LSP_EDGES, NS_LSP_MISSES, NS_LSP_OVERRIDES,
};
use fcg_core::{Engine, FcgError};
use fcg_lsp::security::{
    canonicalize_root, is_sensitive_rel_path, read_bounded_utf8, resolve_contained_file,
    MAX_DOCUMENT_BYTES,
};
use fcg_lsp::{LspBroker, LspBrokerConfig, LspLanguage};

use crate::semantic_args::EnrichArgs;
use crate::semantic_output::{emit_enrich, EnrichSiteResult, EnrichSummary};

type FileKey = (String, [u8; 32]);
type EdgeMap = HashMap<FileKey, Vec<SemanticEdgeRecord>>;
type MissMap = HashMap<FileKey, Vec<(u32, String)>>;

struct GroupOutcome {
    results: Vec<EnrichSiteResult>,
    verified_edges: EdgeMap,
    verified_overrides: EdgeMap,
    new_misses: MissMap,
    edges_verified: usize,
    lsp_errors: usize,
}

pub(crate) fn run_enrich(args: EnrichArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let cap = args.max_queries.clamp(1, 1024);
    let site_opts = EnrichSiteOptions {
        include_unresolved: args.include_unresolved,
        verify_resolved: args.verify_resolved,
    };
    // Cached misses are dropped before the cap applies, so every site has to be on the table;
    // cutting first would leave later runs with nothing but misses.
    let fetch_cap = if args.dry_run { cap } else { usize::MAX };
    let raw_sites = engine.enrich_call_sites(args.target.as_deref(), fetch_cap, site_opts)?;

    if args.dry_run || raw_sites.is_empty() {
        let sites: Vec<_> = raw_sites.into_iter().take(cap).collect();
        let summary = EnrichSummary {
            candidates_scanned: sites.len(),
            edges_verified: 0,
            files_updated: 0,
            skipped_cached: 0,
            lsp_errors: 0,
            dry_run: args.dry_run,
            sites: sites
                .into_iter()
                .map(|s| EnrichSiteResult {
                    file: s.file_path,
                    line: s.line,
                    callee: s.callee_name,
                    candidate_count: s.candidate_count,
                    resolved_target: None,
                    error: None,
                })
                .collect(),
        };
        return emit_enrich(&summary, args.json);
    }

    let sem_cas = engine.sem_cas();
    let (sites, skipped_cached) = filter_enrich_sites(raw_sites, cap, args.retry_misses, &sem_cas);
    if sites.is_empty() {
        let summary = EnrichSummary {
            candidates_scanned: 0,
            edges_verified: 0,
            files_updated: 0,
            skipped_cached,
            lsp_errors: 0,
            dry_run: false,
            sites: Vec::new(),
        };
        return emit_enrich(&summary, args.json);
    }

    let root = engine.paths().repo_root.clone();
    let canonical_root =
        canonicalize_root(&root).map_err(|e| FcgError::InvalidInput(e.to_string()))?;
    let broker = LspBroker::with_user_config(LspBrokerConfig::default());
    let file_hashes = engine.indexed_file_hashes()?;
    let groups = group_enrich_sites(sites);

    let outcomes: Vec<GroupOutcome> = std::thread::scope(|scope| {
        let handles: Vec<_> = groups
            .into_iter()
            .map(|group| {
                scope.spawn(|| {
                    run_enrich_group(
                        group,
                        &engine,
                        &broker,
                        &root,
                        &canonical_root,
                        &file_hashes,
                    )
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });

    let mut results = Vec::new();
    let mut verified_edges: EdgeMap = HashMap::new();
    let mut verified_overrides: EdgeMap = HashMap::new();
    let mut new_misses_by_file: MissMap = HashMap::new();
    let mut edges_verified = 0usize;
    let mut lsp_errors = 0usize;

    for outcome in outcomes {
        results.extend(outcome.results);
        edges_verified += outcome.edges_verified;
        lsp_errors += outcome.lsp_errors;
        for (k, v) in outcome.verified_edges {
            verified_edges.entry(k).or_default().extend(v);
        }
        for (k, v) in outcome.verified_overrides {
            verified_overrides.entry(k).or_default().extend(v);
        }
        for (k, v) in outcome.new_misses {
            new_misses_by_file.entry(k).or_default().extend(v);
        }
    }

    let mut files_updated = 0usize;
    files_updated +=
        persist_verified_records(&sem_cas, NS_LSP_EDGES, verified_edges, args.retry_misses)?;
    files_updated += persist_verified_records(
        &sem_cas,
        NS_LSP_OVERRIDES,
        verified_overrides,
        args.retry_misses,
    )?;

    for ((file_path, file_hash), new_misses) in new_misses_by_file {
        let key = edges_key(&file_path, &file_hash);
        let mut merged: Vec<(u32, String)> = sem_cas
            .get::<Vec<(u32, String)>>(NS_LSP_MISSES, &key)
            .unwrap_or_default();
        for miss in new_misses {
            if !merged.contains(&miss) {
                merged.push(miss);
            }
        }
        sem_cas.put(NS_LSP_MISSES, &key, &merged)?;
    }

    if files_updated > 0 {
        let _ = engine.force_rebuild_graph()?;
    }

    let summary = EnrichSummary {
        candidates_scanned: results.len(),
        edges_verified,
        files_updated,
        skipped_cached,
        lsp_errors,
        dry_run: false,
        sites: results,
    };
    emit_enrich(&summary, args.json)
}

pub(super) fn filter_enrich_sites(
    raw_sites: Vec<HeuristicCallSite>,
    cap: usize,
    retry_misses: bool,
    sem_cas: &SemCasStore,
) -> (Vec<HeuristicCallSite>, usize) {
    let mut misses_cache: MissMap = HashMap::new();
    let mut kept = Vec::with_capacity(cap.min(raw_sites.len()));
    let mut skipped_cached = 0usize;

    for site in raw_sites {
        if kept.len() >= cap {
            break;
        }
        if is_sensitive_rel_path(&site.file_path) {
            continue;
        }
        if !retry_misses {
            let file_key = (site.file_path.clone(), site.file_hash);
            let cached_misses = misses_cache.entry(file_key.clone()).or_insert_with(|| {
                sem_cas
                    .get::<Vec<(u32, String)>>(NS_LSP_MISSES, &edges_key(&file_key.0, &file_key.1))
                    .unwrap_or_default()
            });
            if cached_misses
                .iter()
                .any(|(l, c)| *l == site.line && c == &site.callee_name)
            {
                skipped_cached += 1;
                continue;
            }
        }
        kept.push(site);
    }
    (kept, skipped_cached)
}

/// Groups sites by LSP server group and sorts each group by `(file_path, line)` so independent
/// language servers run concurrently while same-file queries reuse warm open buffers.
pub(super) fn group_enrich_sites(sites: Vec<HeuristicCallSite>) -> Vec<Vec<HeuristicCallSite>> {
    let mut by_group: HashMap<Option<LspLanguage>, Vec<HeuristicCallSite>> = HashMap::new();
    for site in sites {
        let group =
            LspLanguage::from_path(Path::new(&site.file_path)).map(LspLanguage::server_group);
        by_group.entry(group).or_default().push(site);
    }
    let mut groups: Vec<Vec<HeuristicCallSite>> = by_group
        .into_values()
        .map(|mut list| {
            list.sort_by(|a, b| {
                a.file_path
                    .cmp(&b.file_path)
                    .then_with(|| a.line.cmp(&b.line))
                    .then_with(|| a.callee_name.cmp(&b.callee_name))
            });
            list
        })
        .collect();
    groups.sort_by(|a, b| a[0].file_path.cmp(&b[0].file_path));
    groups
}

fn run_enrich_group(
    sites: Vec<HeuristicCallSite>,
    engine: &Engine,
    broker: &LspBroker,
    root: &Path,
    canonical_root: &Path,
    file_hashes: &HashMap<String, [u8; 32]>,
) -> GroupOutcome {
    let mut file_lines_cache: HashMap<String, Vec<String>> = HashMap::new();
    let mut verified_edges: EdgeMap = HashMap::new();
    let mut verified_overrides: EdgeMap = HashMap::new();
    let mut new_misses: MissMap = HashMap::new();
    let mut results = Vec::with_capacity(sites.len());
    let mut edges_verified = 0usize;
    let mut lsp_errors = 0usize;

    for site in sites {
        let file_key = (site.file_path.clone(), site.file_hash);
        let col = find_callee_col_1based(
            canonical_root,
            &site.file_path,
            site.line,
            &site.callee_name,
            &mut file_lines_cache,
        );
        let Some(col_1based) = col else {
            new_misses
                .entry(file_key)
                .or_default()
                .push((site.line, site.callee_name.clone()));
            results.push(EnrichSiteResult {
                file: site.file_path,
                line: site.line,
                callee: site.callee_name,
                candidate_count: site.candidate_count,
                resolved_target: None,
                error: None,
            });
            continue;
        };

        let def_res = broker.definition(root, Path::new(&site.file_path), site.line, col_1based, 8);
        match def_res {
            Ok(mut locs) => {
                let mut internal: Vec<_> = locs
                    .drain(..)
                    .filter(|l| !l.external && file_hashes.contains_key(&l.path))
                    .collect();
                let wants_impls = internal.is_empty()
                    || internal
                        .iter()
                        .any(|l| engine.is_abstract_symbol_at(&l.path, l.line));
                if wants_impls {
                    if let Ok(impls) = broker.implementations(
                        root,
                        Path::new(&site.file_path),
                        site.line,
                        col_1based,
                        8,
                    ) {
                        let concrete: Vec<_> = impls
                            .into_iter()
                            .filter(|l| !l.external && file_hashes.contains_key(&l.path))
                            .collect();
                        if !concrete.is_empty() {
                            internal = concrete;
                        }
                    }
                }
                let mut targets = Vec::new();
                let bucket = if site.kind == EnrichSiteKind::Resolved {
                    &mut verified_overrides
                } else {
                    &mut verified_edges
                };
                for loc in internal {
                    let label = format!("{}:{}", loc.path, loc.line);
                    if !targets.contains(&label) {
                        targets.push(label);
                        edges_verified += 1;
                        bucket
                            .entry(file_key.clone())
                            .or_default()
                            .push(SemanticEdgeRecord {
                                line: site.line,
                                callee: site.callee_name.clone(),
                                target_hash: file_hashes[&loc.path],
                                target_rel_path: loc.path,
                                target_line: loc.line,
                            });
                    }
                }
                let resolved_target = if targets.is_empty() {
                    new_misses
                        .entry(file_key)
                        .or_default()
                        .push((site.line, site.callee_name.clone()));
                    None
                } else {
                    Some(targets.join(", "))
                };
                results.push(EnrichSiteResult {
                    file: site.file_path,
                    line: site.line,
                    callee: site.callee_name,
                    candidate_count: site.candidate_count,
                    resolved_target,
                    error: None,
                });
            }
            Err(err) => {
                lsp_errors += 1;
                results.push(EnrichSiteResult {
                    file: site.file_path,
                    line: site.line,
                    callee: site.callee_name,
                    candidate_count: site.candidate_count,
                    resolved_target: None,
                    error: Some(err.to_string()),
                });
            }
        }
    }

    GroupOutcome {
        results,
        verified_edges,
        verified_overrides,
        new_misses,
        edges_verified,
        lsp_errors,
    }
}

fn persist_verified_records(
    sem_cas: &SemCasStore,
    namespace: &str,
    verified_by_file: HashMap<(String, [u8; 32]), Vec<SemanticEdgeRecord>>,
    retry_misses: bool,
) -> Result<usize, FcgError> {
    let mut updated = 0usize;
    for ((file_path, file_hash), new_records) in verified_by_file {
        let key = edges_key(&file_path, &file_hash);
        let mut merged: Vec<SemanticEdgeRecord> = sem_cas
            .get::<Vec<SemanticEdgeRecord>>(namespace, &key)
            .unwrap_or_default();
        for rec in &new_records {
            merged.retain(|r| !(r.line == rec.line && r.callee == rec.callee));
        }
        if retry_misses {
            if let Some(mut misses) = sem_cas.get::<Vec<(u32, String)>>(NS_LSP_MISSES, &key) {
                let before = misses.len();
                misses.retain(|(l, c)| !new_records.iter().any(|r| r.line == *l && r.callee == *c));
                if misses.len() != before {
                    sem_cas.put(NS_LSP_MISSES, &key, &misses)?;
                }
            }
        }
        merged.extend(new_records);
        sem_cas.put(namespace, &key, &merged)?;
        updated += 1;
    }
    Ok(updated)
}

pub(super) fn find_callee_col_1based(
    canonical_root: &Path,
    rel_path: &str,
    line_1based: u32,
    callee: &str,
    cache: &mut HashMap<String, Vec<String>>,
) -> Option<u32> {
    if !cache.contains_key(rel_path) {
        let (canonical_file, _) =
            resolve_contained_file(canonical_root, Path::new(rel_path)).ok()?;
        let text = read_bounded_utf8(&canonical_file, MAX_DOCUMENT_BYTES).ok()?;
        cache.insert(
            rel_path.to_owned(),
            text.lines().map(str::to_owned).collect(),
        );
    }
    let lines = cache.get(rel_path)?;
    let line_text = lines.get(line_1based.saturating_sub(1) as usize)?;
    let byte_pos = callee_offset(line_text, callee)?;
    // LSP columns are UTF-16 code units, not chars or bytes.
    let col_utf16 = line_text[..byte_pos].encode_utf16().count();
    u32::try_from(col_utf16.saturating_add(1)).ok()
}

/// Byte offset of `callee` as a whole identifier, preferring a call, so `get` is not resolved
/// inside `widget.get()`'s receiver and recorded as a verified edge.
pub(super) fn callee_offset(line: &str, callee: &str) -> Option<usize> {
    if callee.is_empty() {
        return None;
    }
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let whole: Vec<usize> = line
        .match_indices(callee)
        .map(|(at, _)| at)
        .filter(|&at| {
            !line[..at].chars().next_back().is_some_and(is_ident)
                && !line[at + callee.len()..]
                    .chars()
                    .next()
                    .is_some_and(is_ident)
        })
        .collect();
    whole
        .iter()
        .copied()
        .find(|&at| {
            line[at + callee.len()..]
                .trim_start()
                .starts_with(['(', '<', '!'])
        })
        .or_else(|| whole.first().copied())
}
