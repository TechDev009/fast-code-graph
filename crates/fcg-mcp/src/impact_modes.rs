use fcg_core::Engine;
use serde_json::{json, Value};

use crate::budget::format_list_json_budgeted;
use crate::freshness::FreshnessSnapshot;

pub(crate) type ImpactModeOutput = Option<(String, Option<usize>)>;

pub(crate) struct ImpactModeCtx<'a> {
    pub(crate) engine: &'a Engine,
    pub(crate) fresh_snap: &'a FreshnessSnapshot,
    pub(crate) as_json: bool,
    pub(crate) max_tokens: usize,
    pub(crate) banner_tokens: usize,
    pub(crate) default_include_tests: bool,
}

/// Handles `trace:<from>-><to>` and `plan:<target>` (or `mode: "plan"`) modes
/// folded into `fcg_impact` without adding new MCP tools.
pub(crate) fn try_handle_trace_or_plan(
    ctx: &ImpactModeCtx<'_>,
    target: &str,
    mode: &str,
    args: &Value,
) -> Result<ImpactModeOutput, (i64, String)> {
    let engine = ctx.engine;
    let as_json = ctx.as_json;
    let max_tokens = ctx.max_tokens;
    let banner_tokens = ctx.banner_tokens;
    let default_include_tests = ctx.default_include_tests;

    if let Some(spec) = target.strip_prefix("trace:") {
        let (from, to) = spec.split_once("->").ok_or((
            -32602,
            "trace target must have the form `trace:<from>-><to>`".to_owned(),
        ))?;
        let from = from.trim();
        let to = to.trim();
        if from.is_empty() || to.is_empty() {
            return Err((
                -32602,
                "trace target requires non-empty `<from>` and `<to>`".to_owned(),
            ));
        }
        let max_hops = u8::try_from(args.get("hops").and_then(Value::as_u64).unwrap_or(8))
            .unwrap_or(8)
            .clamp(1, 12);
        let include_tests = args
            .get("includeTests")
            .and_then(Value::as_bool)
            .unwrap_or(default_include_tests);
        let result = engine
            .trace(from, to, max_hops, 3, include_tests)
            .map_err(|e| (-32000, format!("trace error: {e}")))?;
        let out = if as_json {
            (
                format_list_json_budgeted(
                    "paths",
                    &result.paths,
                    json!({
                        "from": result.from,
                        "to": result.to,
                        "total_paths": result.paths.len(),
                    }),
                    ctx.fresh_snap,
                    max_tokens,
                ),
                None,
            )
        } else {
            let body_budget = max_tokens.saturating_sub(banner_tokens);
            (engine.format_trace(&result, body_budget), Some(max_tokens))
        };
        return Ok(Some(out));
    }

    if target.starts_with("plan:") || mode == "plan" {
        let plan_target = target.strip_prefix("plan:").unwrap_or(target).trim();
        if plan_target.is_empty() {
            return Err((-32602, "plan target cannot be empty".to_owned()));
        }
        let hops = u8::try_from(args.get("hops").and_then(Value::as_u64).unwrap_or(2))
            .unwrap_or(2)
            .clamp(1, 3);
        let include_tests = args
            .get("includeTests")
            .and_then(Value::as_bool)
            .unwrap_or(default_include_tests);
        let plan = engine
            .design_plan(plan_target, hops, include_tests)
            .map_err(|e| (-32000, format!("plan error: {e}")))?;
        let out = if as_json {
            (
                format_list_json_budgeted(
                    "impact",
                    &plan.impact,
                    json!({
                        "target": plan.target,
                        "target_files": plan.target_files,
                        "boundary_rules_checked": plan.boundary_rules_checked,
                        "boundary_violations": plan.boundary_violations,
                        "reuse_signatures": plan.reuse_signatures,
                        "affected_tests": plan.affected_tests,
                        "hidden_tests": plan.hidden_tests,
                    }),
                    ctx.fresh_snap,
                    max_tokens,
                ),
                None,
            )
        } else {
            let body_budget = max_tokens.saturating_sub(banner_tokens);
            (
                fcg_core::design::format_design_plan(&plan, body_budget),
                Some(max_tokens),
            )
        };
        return Ok(Some(out));
    }

    Ok(None)
}
