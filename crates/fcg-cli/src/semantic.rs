use std::collections::HashMap;
use std::path::{Path, PathBuf};

use fcg_core::edit::{SymbolEditOp, SymbolEditRequest};
use fcg_core::sem_cas::{edges_key, SemanticEdgeRecord, NS_LSP_EDGES};
use fcg_core::{Engine, FcgError};
use fcg_lsp::security::{
    canonicalize_root, is_sensitive_rel_path, read_bounded_utf8, resolve_contained_file,
    MAX_DOCUMENT_BYTES,
};
use fcg_lsp::{check_speculative_edits, LspBroker, LspBrokerConfig, VirtualEdit};
use serde_json::json;

use crate::semantic_args::{AuditArgs, ClonesArgs, EnrichArgs, QueryArgs, VerifyEditArgs};

#[derive(Debug)]
struct EnrichSummary {
    candidates_scanned: usize,
    edges_verified: usize,
    files_updated: usize,
    lsp_errors: usize,
    dry_run: bool,
    sites: Vec<EnrichSiteResult>,
}

#[derive(Debug)]
struct EnrichSiteResult {
    file: String,
    line: u32,
    callee: String,
    candidate_count: usize,
    resolved_target: Option<String>,
}

pub(crate) fn run_enrich(args: EnrichArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let cap = args.max_queries.clamp(1, 128);
    let sites = engine.heuristic_call_sites(args.target.as_deref(), cap)?;

    if args.dry_run || sites.is_empty() {
        let summary = EnrichSummary {
            candidates_scanned: sites.len(),
            edges_verified: 0,
            files_updated: 0,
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
                })
                .collect(),
        };
        return emit_enrich(&summary, args.json);
    }

    let root = engine.paths().repo_root.clone();
    let canonical_root =
        canonicalize_root(&root).map_err(|e| FcgError::InvalidInput(e.to_string()))?;
    let broker = LspBroker::with_user_config(LspBrokerConfig::default());
    let sem_cas = engine.sem_cas();
    let file_hashes = engine.indexed_file_hashes()?;

    let mut file_lines_cache: HashMap<String, Vec<String>> = HashMap::new();
    let mut verified_by_file: HashMap<(String, [u8; 32]), Vec<SemanticEdgeRecord>> = HashMap::new();
    let mut results = Vec::with_capacity(sites.len());
    let mut lsp_errors = 0usize;
    let mut edges_verified = 0usize;

    for site in sites {
        if is_sensitive_rel_path(&site.file_path) {
            continue;
        }
        let col = find_callee_col_1based(
            &canonical_root,
            &site.file_path,
            site.line,
            &site.callee_name,
            &mut file_lines_cache,
        );
        let Some(col_1based) = col else {
            results.push(EnrichSiteResult {
                file: site.file_path,
                line: site.line,
                callee: site.callee_name,
                candidate_count: site.candidate_count,
                resolved_target: None,
            });
            continue;
        };

        match broker.definition(&root, Path::new(&site.file_path), site.line, col_1based, 4) {
            Ok(locs) => {
                let internal = locs
                    .into_iter()
                    .find(|l| !l.external && file_hashes.contains_key(&l.path));
                let resolved_target = internal.map(|loc| {
                    edges_verified += 1;
                    let rec = SemanticEdgeRecord {
                        line: site.line,
                        callee: site.callee_name.clone(),
                        target_hash: file_hashes[&loc.path],
                        target_rel_path: loc.path.clone(),
                        target_line: loc.line,
                    };
                    verified_by_file
                        .entry((site.file_path.clone(), site.file_hash))
                        .or_default()
                        .push(rec);
                    format!("{}:{}", loc.path, loc.line)
                });
                results.push(EnrichSiteResult {
                    file: site.file_path,
                    line: site.line,
                    callee: site.callee_name,
                    candidate_count: site.candidate_count,
                    resolved_target,
                });
            }
            Err(_) => {
                lsp_errors += 1;
                results.push(EnrichSiteResult {
                    file: site.file_path,
                    line: site.line,
                    callee: site.callee_name,
                    candidate_count: site.candidate_count,
                    resolved_target: None,
                });
            }
        }
    }

    let mut files_updated = 0usize;
    for ((file_path, file_hash), new_records) in verified_by_file {
        let key = edges_key(&file_path, &file_hash);
        let mut merged: Vec<SemanticEdgeRecord> = sem_cas
            .get::<Vec<SemanticEdgeRecord>>(NS_LSP_EDGES, &key)
            .unwrap_or_default();
        for rec in new_records {
            merged.retain(|r| !(r.line == rec.line && r.callee == rec.callee));
            merged.push(rec);
        }
        sem_cas.put(NS_LSP_EDGES, &key, &merged)?;
        files_updated += 1;
    }

    if files_updated > 0 {
        let _ = engine.force_rebuild_graph()?;
    }

    let summary = EnrichSummary {
        candidates_scanned: results.len(),
        edges_verified,
        files_updated,
        lsp_errors,
        dry_run: false,
        sites: results,
    };
    emit_enrich(&summary, args.json)
}

fn find_callee_col_1based(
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
fn callee_offset(line: &str, callee: &str) -> Option<usize> {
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

fn emit_enrich(summary: &EnrichSummary, as_json: bool) -> Result<(), FcgError> {
    if as_json {
        let sites_json: Vec<serde_json::Value> = summary
            .sites
            .iter()
            .map(|s| {
                json!({
                    "file": s.file,
                    "line": s.line,
                    "callee": s.callee,
                    "candidate_count": s.candidate_count,
                    "resolved_target": s.resolved_target,
                })
            })
            .collect();
        let payload = json!({
            "candidates_scanned": summary.candidates_scanned,
            "edges_verified": summary.edges_verified,
            "files_updated": summary.files_updated,
            "lsp_errors": summary.lsp_errors,
            "dry_run": summary.dry_run,
            "sites": sites_json,
        });
        let out = serde_json::to_string_pretty(&payload)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
        return Ok(());
    }
    println!(
        "# fcg_enrich scanned={} verified={} files_updated={} lsp_errors={} dry_run={}",
        summary.candidates_scanned,
        summary.edges_verified,
        summary.files_updated,
        summary.lsp_errors,
        summary.dry_run
    );
    for site in &summary.sites {
        let target = site.resolved_target.as_deref().unwrap_or("(unresolved)");
        println!(
            "  {}:{} {} (cands={}) -> {}",
            site.file, site.line, site.callee, site.candidate_count, target
        );
    }
    Ok(())
}

pub(crate) fn run_verify_edit(args: VerifyEditArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let op = SymbolEditOp::parse(&args.op)?;
    let body_owned = match (args.body, args.body_file) {
        (Some(b), _) => Some(b),
        (None, Some(path)) => Some(
            read_bounded_utf8(&path, MAX_DOCUMENT_BYTES)
                .map_err(|e| FcgError::InvalidInput(e.to_string()))?,
        ),
        (None, None) => None,
    };
    let req = SymbolEditRequest {
        target: &args.target,
        op,
        body: body_owned.as_deref(),
        expected_hash: None,
        force: false,
        apply: false,
    };
    let preview = engine.preview_edit_buffer(req.clone())?;
    let root = engine.paths().repo_root.clone();
    let broker = LspBroker::with_user_config(LspBrokerConfig::default());
    let edits = vec![VirtualEdit {
        path: PathBuf::from(&preview.rel_path),
        proposed_text: preview.proposed_text,
    }];
    let callers: Vec<PathBuf> = preview.caller_files.iter().map(PathBuf::from).collect();
    let report = check_speculative_edits(&broker, &root, &edits, &callers)
        .map_err(|e| FcgError::InvalidInput(e.to_string()))?;

    let mut applied = false;
    if args.apply && report.passed {
        let mut apply_req = req;
        apply_req.apply = true;
        apply_req.expected_hash = Some(&preview.result.old_hash);
        let _ = engine.edit_symbol(apply_req)?;
        applied = true;
    }

    if args.json {
        let payload = json!({
            "passed": report.passed,
            "applied": applied,
            "baseline_errors": report.baseline_errors,
            "proposed_errors": report.proposed_errors,
            "files_checked": report.files_checked,
            "new_errors": report.new_errors,
        });
        let out = serde_json::to_string_pretty(&payload)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "# fcg_verify_edit passed={} applied={} baseline_errors={} proposed_errors={} new_errors={}",
            report.passed,
            applied,
            report.baseline_errors,
            report.proposed_errors,
            report.new_errors.len()
        );
        for err in &report.new_errors {
            println!("  {}:{}:{} {}", err.path, err.line, err.col, err.message);
        }
    }
    if !report.passed {
        return Err(FcgError::InvalidInput(format!(
            "speculative LSP verification rejected edit: {} new error(s)",
            report.new_errors.len()
        )));
    }
    Ok(())
}

pub(crate) fn run_audit_cmd(args: AuditArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let mut report = fcg_core::analyze::run_audit(
        &engine,
        &fcg_core::analyze::AuditOptions {
            path_prefix: args.path_prefix,
            include_tests: args.include_tests,
            limit: args.limit,
        },
    )?;

    if args.verify_lsp && !report.findings.is_empty() {
        let root = engine.paths().repo_root.clone();
        let broker = LspBroker::with_user_config(LspBrokerConfig::default());
        let cap = args.max_lsp.clamp(1, 64);
        for finding in report.findings.iter_mut().take(cap) {
            if is_sensitive_rel_path(&finding.file_path) {
                continue;
            }
            if let Ok(Some(hover)) = broker.hover(
                &root,
                Path::new(&finding.file_path),
                finding.line,
                finding.col.max(1),
            ) {
                let first_line = hover.contents.lines().next().unwrap_or("").trim();
                if !first_line.is_empty() {
                    finding.lsp_verified = true;
                    finding.lsp_type = Some(first_line.chars().take(120).collect());
                }
            }
        }
    }

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "{}",
            fcg_core::analyze::format_audit(&report, args.max_tokens)
        );
    }

    let threshold = match (args.fail_on_high, args.fail_on.as_deref()) {
        (_, Some("medium")) => Some("medium"),
        (true, _) | (_, Some("high")) => Some("high"),
        _ => None,
    };
    if let Some(level) = threshold {
        // Check pre-truncation `highest_severity` so `--limit N` can never hide a policy violation.
        let highest = report
            .highest_severity
            .or_else(|| report.findings.iter().map(|f| f.severity).min());
        let violated = matches!(
            (level, highest),
            ("high", Some(fcg_core::analyze::AuditSeverity::High))
                | (
                    "medium",
                    Some(
                        fcg_core::analyze::AuditSeverity::High
                            | fcg_core::analyze::AuditSeverity::Medium,
                    ),
                )
        );
        if violated {
            return Err(FcgError::InvalidInput(format!(
                "audit failed: one or more findings meet or exceed `{}` severity",
                level.to_ascii_uppercase()
            )));
        }
    }
    Ok(())
}

pub(crate) fn run_clones_cmd(args: ClonesArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let report = fcg_core::clones::find_ast_clones(
        &engine,
        &fcg_core::clones::ClonesOptions {
            path_prefix: args.path_prefix,
            include_tests: args.include_tests,
            min_nodes: args.min_nodes,
            limit: args.limit,
            variant_of: args.variant_of,
        },
    )?;

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "{}",
            fcg_core::clones::format_clones(&report, args.max_tokens)
        );
    }
    Ok(())
}

pub(crate) fn run_query_cmd(args: QueryArgs, no_sync: bool) -> Result<(), FcgError> {
    let engine = Engine::open(&args.path)?.with_no_sync(no_sync);
    let mut report = fcg_core::struct_query::run_struct_query(
        &engine,
        &fcg_core::struct_query::QueryOptions {
            pattern: args.pattern,
            path_prefix: args.path_prefix,
            include_tests: args.include_tests,
            limit: args.limit,
        },
    )?;

    if let Some(ref where_spec) = args.where_type {
        let (var_raw, expected_type) = where_spec.split_once(':').ok_or_else(|| {
            FcgError::InvalidInput("--where-type must be in `$VAR: TypeSubstring` format".into())
        })?;
        let var_name = var_raw.trim();
        let expected_lower = expected_type.trim().to_ascii_lowercase();
        let root = engine.paths().repo_root.clone();
        let broker = LspBroker::with_user_config(LspBrokerConfig::default());
        let cap = args.max_lsp.clamp(1, 64);

        let mut filtered = Vec::new();
        for mut hit in report.hits.into_iter().take(cap) {
            if is_sensitive_rel_path(&hit.file_path) {
                continue;
            }
            let Some(capture) = hit.captures.iter().find(|c| c.name == var_name) else {
                continue;
            };
            if let Ok(Some(hover)) =
                broker.hover(&root, Path::new(&hit.file_path), capture.line, capture.col)
            {
                if hover
                    .contents
                    .to_ascii_lowercase()
                    .contains(&expected_lower)
                {
                    let first_line = hover.contents.lines().next().unwrap_or("").trim();
                    hit.lsp_type = Some(first_line.chars().take(120).collect());
                    filtered.push(hit);
                }
            }
        }
        report.hits = filtered;
    }

    if let Some(ref template) = args.rewrite {
        let rewrites = fcg_core::struct_query::apply_query_rewrite(
            &engine,
            &report.hits,
            template,
            args.apply,
        )?;
        if args.json {
            let out = serde_json::to_string_pretty(&rewrites)
                .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
            println!("{out}");
        } else {
            println!(
                "# fcg_query_rewrite files={} applied={}",
                rewrites.len(),
                args.apply
            );
            for rw in &rewrites {
                println!("## {} ({} replacement(s))", rw.file_path, rw.replacements);
                println!("{}", rw.preview);
            }
        }
        return Ok(());
    }

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
    } else {
        println!(
            "{}",
            fcg_core::struct_query::format_query(&report, args.max_tokens)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn callee_offset_skips_substrings_and_prefers_calls() {
        let at = |line| super::callee_offset(line, "get");
        assert_eq!(at("widget.get()"), Some(7));
        assert_eq!(at("let get = map.get(k)"), Some(14));
        assert_eq!(at("forget(x)"), None);
    }

    use super::*;

    #[test]
    fn find_callee_col_counts_chars_not_bytes_and_rejects_misses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = canonicalize_root(dir.path()).expect("root");
        std::fs::write(
            root.join("a.ts"),
            "const s = \"é\"; x.run();\nconst e = \"😀\"; y.run();\nother();\n",
        )
        .expect("write");
        let mut cache = HashMap::new();

        // `é` is 2 bytes but 1 UTF-16 unit, so the 1-based column of `run` is 18.
        assert_eq!(
            find_callee_col_1based(&root, "a.ts", 1, "run", &mut cache),
            Some(18)
        );
        // `😀` is 1 char but 2 UTF-16 units: a char count would give 18.
        assert_eq!(
            find_callee_col_1based(&root, "a.ts", 2, "run", &mut cache),
            Some(19)
        );
        assert_eq!(
            find_callee_col_1based(&root, "a.ts", 3, "run", &mut cache),
            None
        );
        assert_eq!(
            find_callee_col_1based(&root, "a.ts", 99, "run", &mut cache),
            None
        );
        assert_eq!(
            find_callee_col_1based(&root, "../escape.ts", 1, "run", &mut cache),
            None
        );
    }
}
