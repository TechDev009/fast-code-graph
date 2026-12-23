use std::fs;
use std::sync::OnceLock;

use fcg_core::budget::{enforce_token_budget, estimate_tokens};
use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FindKind};
use serde_json::{json, Value};

use crate::budget::{
    format_explore_json_budgeted, format_impact_bundle_json_budgeted, format_list_json_budgeted,
    format_slices_json_budgeted,
};
use crate::freshness::FreshnessState;
use crate::lsp_tools;
use crate::slice_cache::{format_slice_deduped, SliceSessionCache};

const MIN_MCP_TOKENS: usize = 64;
const MAX_MCP_TOKENS: usize = 32_000;
const FAST_SYNC_MAX_PENDING: usize = 4;

fn parse_max_tokens(args: &Value, default_val: usize) -> usize {
    args.get("maxTokens")
        .and_then(Value::as_u64)
        .map_or(default_val, |v| {
            usize::try_from(v).unwrap_or(MAX_MCP_TOKENS)
        })
        .clamp(MIN_MCP_TOKENS, MAX_MCP_TOKENS)
}

/// When 1..=FAST_SYNC_MAX_PENDING files are pending from the watcher and at least one
/// actually exists on disk with an mtime newer than `manifest.bin`, trigger an immediate
/// lightweight sync so post-edit MCP queries return fresh results without waiting for debounce.
fn maybe_fast_sync(engine: &Engine, freshness: &FreshnessState) {
    let snap = freshness.snapshot();
    if snap.initial_indexing
        || snap.syncing
        || !(1..=FAST_SYNC_MAX_PENDING).contains(&snap.pending_count)
    {
        return;
    }
    let Ok(manifest_mtime) = fs::metadata(&engine.paths().manifest_path).and_then(|m| m.modified())
    else {
        return;
    };
    let root = &engine.paths().repo_root;
    let any_newer = snap.pending_files.iter().any(|rel| {
        fs::metadata(root.join(rel))
            .and_then(|m| m.modified())
            .is_ok_and(|mt| mt > manifest_mtime)
    });
    if !any_newer {
        return;
    }
    let seq = freshness.mark_sync_started();
    match engine.sync() {
        Ok(stats) => freshness.mark_sync_succeeded(seq, stats.elapsed_ms),
        Err(err) => freshness.mark_sync_failed(err.to_string()),
    }
}

pub(crate) fn handle_tool_call(
    engine: &Engine,
    freshness: &FreshnessState,
    opts: crate::McpServeOptions,
    seen_slices: &mut SliceSessionCache,
    lsp_broker: &OnceLock<fcg_lsp::LspBroker>,
    params: Option<&Value>,
) -> Result<Value, (i64, String)> {
    let allow_edits = opts.allow_edits;
    let allow_analysis = opts.allow_analysis;
    let params = params.ok_or((-32602, "Missing params".to_owned()))?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing tool name".to_owned()))?;
    let args = params.get("arguments").unwrap_or(&Value::Null);
    let as_json = args.get("json").and_then(Value::as_bool).unwrap_or(false);
    let mcp_cfg = &engine.config().mcp;
    maybe_fast_sync(engine, freshness);
    let fresh_snap = freshness.snapshot();
    let banner = if !as_json { freshness.banner() } else { None };
    let banner_tokens = banner.as_deref().map_or(0, estimate_tokens);

    let (body, enforced_text_budget): (String, Option<usize>) = match name {
        "fcg_explore" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: query".to_owned()))?;
            let path_prefix = args.get("pathPrefix").and_then(Value::as_str);
            let max_entries =
                usize::try_from(args.get("maxEntries").and_then(Value::as_u64).unwrap_or(4))
                    .unwrap_or(4);
            let hops =
                u8::try_from(args.get("hops").and_then(Value::as_u64).unwrap_or(1)).unwrap_or(1);
            let include_tests = args
                .get("includeTests")
                .and_then(Value::as_bool)
                .unwrap_or(mcp_cfg.include_tests_by_default);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_explore_tokens);
            let result = engine
                .explore(query, path_prefix, max_entries, hops, include_tests)
                .map_err(|e| (-32000, format!("explore error: {e}")))?;
            if as_json {
                (
                    format_explore_json_budgeted(&result, &fresh_snap, max_tokens),
                    None,
                )
            } else {
                let body_budget = max_tokens.saturating_sub(banner_tokens);
                (
                    engine.format_explore_with_slices(&result, body_budget, |slices, budget| {
                        format_slice_deduped(slices, budget, seen_slices)
                    }),
                    Some(max_tokens),
                )
            }
        }
        "fcg_find" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: query".to_owned()))?;
            let kind_str = args.get("kind").and_then(Value::as_str).unwrap_or("all");
            let path_prefix = args.get("pathPrefix").and_then(Value::as_str);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .map(|v| v.clamp(1, 500));
            let exact = args.get("exact").and_then(Value::as_bool).unwrap_or(false);
            let compact = args.get("compact").and_then(Value::as_bool).unwrap_or(true);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_find_tokens);
            if kind_str == "refs" {
                let report = engine
                    .references(
                        query,
                        path_prefix,
                        fcg_core::refs::RefAccessFilter::All,
                        limit.unwrap_or(50),
                    )
                    .map_err(|e| (-32000, format!("refs error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "hits",
                            &report.hits,
                            json!({
                                "target": report.target,
                                "total": report.total,
                                "writes": report.writes,
                                "reads": report.reads,
                                "decls": report.decls,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        fcg_core::refs::format_references(&report, body_budget),
                        Some(max_tokens),
                    )
                }
            } else {
                let kind = match kind_str {
                    "symbol" => FindKind::Symbol,
                    "file" => FindKind::File,
                    "text" => FindKind::Text,
                    _ => FindKind::All,
                };
                let opts = fcg_core::FindOptions { exact, limit };
                let hits = engine
                    .find_with_options(query, kind, path_prefix, opts)
                    .map_err(|e| (-32000, format!("find error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "hits",
                            &hits,
                            json!({ "query": query, "total": hits.len() }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        engine.format_find_with_options(query, &hits, body_budget, compact),
                        Some(max_tokens),
                    )
                }
            }
        }
        "fcg_impact" => {
            let target = args
                .get("target")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing required field: target".to_owned()))?;
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_impact_tokens);
            let mode = args.get("mode").and_then(Value::as_str).unwrap_or("impact");
            let mode_ctx = crate::impact_modes::ImpactModeCtx {
                engine,
                fresh_snap: &fresh_snap,
                as_json,
                max_tokens,
                banner_tokens,
                default_include_tests: mcp_cfg.include_tests_by_default,
            };
            if let Some(out) =
                crate::impact_modes::try_handle_trace_or_plan(&mode_ctx, target, mode, args)?
            {
                out
            } else if target == "overlap"
                || target.starts_with("overlap:")
                || target.starts_with("worktree:")
            {
                let raw_peer = target
                    .strip_prefix("overlap:")
                    .or_else(|| target.strip_prefix("worktree:"))
                    .unwrap_or("all");
                let peer_filter = if raw_peer.is_empty() || raw_peer.eq_ignore_ascii_case("all") {
                    None
                } else {
                    Some(raw_peer)
                };
                let include_tests = args
                    .get("includeTests")
                    .and_then(Value::as_bool)
                    .unwrap_or(mcp_cfg.include_tests_by_default);
                let report = engine
                    .overlap(peer_filter, include_tests)
                    .map_err(|e| (-32000, format!("overlap error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "peers",
                            &report.peers,
                            json!({
                                "current_worktree_id": report.current_worktree_id,
                                "peers_checked": report.peers_checked,
                                "total_collisions": report.total_collisions,
                                "semantic_collisions": report.semantic_collisions,
                                "signature_collisions": report.signature_collisions,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        fcg_core::overlap::format_overlap(&report, body_budget),
                        Some(max_tokens),
                    )
                }
            } else {
                let direction = match args
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("callers")
                {
                    "callees" => ImpactDirection::Callees,
                    "both" => ImpactDirection::Both,
                    _ => ImpactDirection::Callers,
                };
                let hops = u8::try_from(args.get("hops").and_then(Value::as_u64).unwrap_or(2))
                    .unwrap_or(2);
                let include_tests = args
                    .get("includeTests")
                    .and_then(Value::as_bool)
                    .unwrap_or(mcp_cfg.include_tests_by_default);
                let bundle = args.get("bundle").and_then(Value::as_bool).unwrap_or(false);
                let (hits, hidden_tests) = engine
                    .impact(target, direction, hops, include_tests)
                    .map_err(|e| (-32000, format!("impact error: {e}")))?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok());
                let json_hits = &hits[..hits.len().min(limit.unwrap_or(usize::MAX))];
                if bundle {
                    let slices = if target.starts_with("git:") {
                        Vec::new()
                    } else {
                        engine.slice(&[target.to_owned()], 2).unwrap_or_default()
                    };
                    if as_json {
                        (
                            format_impact_bundle_json_budgeted(
                                target,
                                &slices,
                                json_hits,
                                hidden_tests,
                                &fresh_snap,
                                max_tokens,
                            ),
                            None,
                        )
                    } else {
                        let body_budget = max_tokens.saturating_sub(banner_tokens);
                        let formatted = if slices.is_empty() {
                            engine.format_impact(
                                target,
                                hops,
                                &hits,
                                hidden_tests,
                                body_budget,
                                limit,
                            )
                        } else {
                            let slice_budget = (body_budget * 55 / 100).min(body_budget);
                            let slice_txt =
                                format_slice_deduped(&slices, slice_budget, seen_slices);
                            let impact_budget =
                                body_budget.saturating_sub(estimate_tokens(&slice_txt));
                            if impact_budget > 24 {
                                let impact_txt = engine.format_impact(
                                    target,
                                    hops,
                                    &hits,
                                    hidden_tests,
                                    impact_budget,
                                    limit,
                                );
                                format!("{slice_txt}\n{impact_txt}")
                            } else {
                                slice_txt
                            }
                        };
                        (formatted, Some(max_tokens))
                    }
                } else if as_json {
                    (
                        format_list_json_budgeted(
                            "hits",
                            json_hits,
                            json!({
                                "target": target,
                                "total": hits.len(),
                                "hidden_tests": hidden_tests,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    let mentions = match direction {
                        ImpactDirection::Callees => Vec::new(),
                        _ => engine
                            .mentions(target, include_tests)
                            .map_err(|e| (-32000, format!("impact error: {e}")))?,
                    };
                    let text = engine.format_impact_with_mentions(
                        target,
                        hops,
                        &hits,
                        hidden_tests,
                        body_budget,
                        limit,
                        &mentions,
                    );
                    (text, Some(max_tokens))
                }
            }
        }
        "fcg_slice" => {
            let spans: Vec<String> = args
                .get("spans")
                .and_then(Value::as_array)
                .ok_or((-32602, "Missing required array: spans".to_owned()))?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .take(8)
                .collect();
            let context_lines = u32::try_from(
                args.get("contextLines")
                    .and_then(Value::as_u64)
                    .unwrap_or(2),
            )
            .unwrap_or(2)
            .min(10);
            let max_tokens = parse_max_tokens(args, mcp_cfg.default_slice_tokens);
            let all_outlines = !spans.is_empty() && spans.iter().all(|s| s.starts_with("outline:"));
            let all_conflicts = !spans.is_empty()
                && spans
                    .iter()
                    .all(|s| s == "conflicts" || s.starts_with("conflicts:"));
            if all_outlines {
                let mut depth: u8 = 1;
                let mut outline_paths: Vec<String> = Vec::new();
                for s in &spans {
                    if let Some(rest) = s.strip_prefix("outline:") {
                        let path = if let Some(p) = rest.strip_prefix("2:") {
                            depth = 2;
                            p
                        } else if let Some(p) = rest.strip_prefix("1:") {
                            p
                        } else {
                            rest
                        };
                        if !path.is_empty() {
                            outline_paths.push(path.to_owned());
                        }
                    }
                }
                let entries = engine
                    .outline(&outline_paths, depth)
                    .map_err(|e| (-32000, format!("outline error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "entries",
                            &entries,
                            json!({ "total": entries.len() }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    let mut text = engine.format_outline_with_options(&entries, body_budget, true);
                    text.push_str(
                        &engine
                            .missing_note(&outline_paths, entries.iter().map(|e| e.path.as_str())),
                    );
                    (text, Some(max_tokens))
                }
            } else if all_conflicts {
                let conflict_paths: Vec<String> = spans
                    .iter()
                    .filter_map(|s| s.strip_prefix("conflicts:"))
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect();
                let report = engine
                    .conflicts(&conflict_paths, context_lines)
                    .map_err(|e| (-32000, format!("conflicts error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "files",
                            &report.files,
                            json!({
                                "total_files": report.total_files,
                                "total_hunks": report.total_hunks,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    (
                        fcg_core::conflicts::format_conflicts(&report, body_budget),
                        Some(max_tokens),
                    )
                }
            } else if !spans.is_empty()
                && spans.iter().all(|s| s == "diff" || s.starts_with("diff:"))
            {
                let mut git_ref: Option<String> = None;
                let mut diff_paths: Vec<String> = Vec::new();
                let mut summary_mode = false;
                for s in &spans {
                    if let Some(rest) = s.strip_prefix("diff:") {
                        let rest = if rest == "summary" {
                            summary_mode = true;
                            ""
                        } else if let Some(after) = rest.strip_prefix("summary:") {
                            summary_mode = true;
                            after
                        } else {
                            rest
                        };
                        if rest.is_empty() {
                            continue;
                        }
                        if let Some((r, p)) = rest.split_once(':') {
                            if !r.is_empty() {
                                git_ref = Some(r.to_owned());
                            }
                            if !p.is_empty() {
                                diff_paths.push(p.to_owned());
                            }
                        } else if rest.contains('/')
                            || (rest.contains('.') && !rest.contains(".."))
                            || engine.paths().repo_root.join(rest).exists()
                        {
                            diff_paths.push(rest.to_owned());
                        } else {
                            git_ref = Some(rest.to_owned());
                        }
                    }
                }
                let report = engine
                    .diff_hunks(git_ref.as_deref(), &diff_paths, context_lines)
                    .map_err(|e| (-32000, format!("diff error: {e}")))?;
                if as_json {
                    (
                        format_list_json_budgeted(
                            "files",
                            &report.files,
                            json!({
                                "git_ref": report.git_ref,
                                "summary": summary_mode,
                                "total_files": report.total_files,
                                "total_hunks": report.total_hunks,
                            }),
                            &fresh_snap,
                            max_tokens,
                        ),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    let formatted = if summary_mode {
                        fcg_core::diff_slice::format_diff_summary(&report, body_budget)
                    } else {
                        fcg_core::diff_slice::format_diff_hunks(&report, body_budget)
                    };
                    (formatted, Some(max_tokens))
                }
            } else {
                let slices = engine
                    .slice(&spans, context_lines)
                    .map_err(|e| (-32000, format!("slice error: {e}")))?;
                if as_json {
                    (
                        format_slices_json_budgeted(&slices, &fresh_snap, max_tokens),
                        None,
                    )
                } else {
                    let body_budget = max_tokens.saturating_sub(banner_tokens);
                    let mut text = format_slice_deduped(&slices, body_budget, seen_slices);
                    text.push_str(
                        &engine.missing_note(&spans, slices.iter().map(|s| s.span.as_str())),
                    );
                    (text, Some(max_tokens))
                }
            }
        }
        "fcg_edit_symbol" => lsp_tools::handle_edit_symbol(
            engine,
            allow_edits,
            seen_slices,
            lsp_broker,
            args,
            as_json,
        )?,
        "fcg_lsp_rename" => lsp_tools::handle_lsp_rename(
            engine,
            allow_edits,
            seen_slices,
            lsp_broker,
            args,
            as_json,
        )?,
        "fcg_lsp_definition" => {
            lsp_tools::handle_lsp_definition(engine, allow_edits, lsp_broker, args, as_json)?
        }
        "fcg_lsp_diagnostics" => {
            lsp_tools::handle_lsp_diagnostics(engine, allow_edits, lsp_broker, args, as_json)?
        }
        "fcg_audit" | "fcg_clones" | "fcg_query" => crate::analysis_tools::handle_analysis_call(
            name,
            engine,
            allow_analysis,
            &fresh_snap,
            args,
            as_json,
            banner_tokens,
        )?,
        _ => return Err((-32602, format!("Unknown tool: {name}"))),
    };

    let combined = if let Some(b) = banner {
        format!("{b}{body}")
    } else {
        body
    };
    let text = match enforced_text_budget {
        Some(budget) => enforce_token_budget(&combined, budget),
        None => combined,
    };

    Ok(json!({
        "content": [{ "type": "text", "text": text }]
    }))
}
