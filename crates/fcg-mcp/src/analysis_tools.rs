use fcg_core::Engine;
use serde_json::{json, Value};

use crate::budget::format_list_json_budgeted;
use crate::freshness::FreshnessSnapshot;
use crate::schema::read_only_annotations;

const DEFAULT_ANALYSIS_TOKENS: usize = 1600;
const MIN_MCP_TOKENS: usize = 64;
const MAX_MCP_TOKENS: usize = 32_000;
const MAX_QUERY_PATTERN_BYTES: usize = 2048;

pub(crate) fn opt_in_analysis_tool_definitions() -> [Value; 3] {
    let ro_ann = read_only_annotations();
    [
        json!({
            "name": "fcg_audit",
            "description": "Read-only hybrid AST + CSR graph semantic bug, taint, secret, SQL, and concurrency audit with a hard token budget.",
            "annotations": ro_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                    "includeTests": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 512, "default": 100 },
                    "maxTokens": { "type": "integer", "minimum": 64, "maximum": 32000, "default": DEFAULT_ANALYSIS_TOKENS },
                    "json": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "fcg_clones",
            "description": "Read-only alpha-renamed Tree-sitter AST clone and bug-variant detector with a hard token budget.",
            "annotations": ro_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                    "minNodes": { "type": "integer", "minimum": 5, "maximum": 500, "default": 20 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
                    "maxTokens": { "type": "integer", "minimum": 64, "maximum": 32000, "default": DEFAULT_ANALYSIS_TOKENS },
                    "json": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "fcg_query",
            "description": "Read-only structural AST pattern search using metavariables (`$OBJ.query($SQL)`) or Tree-sitter S-expressions. Never modifies files.",
            "annotations": ro_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Metavariable template or Tree-sitter S-expression pattern." },
                    "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 256, "default": 100 },
                    "maxTokens": { "type": "integer", "minimum": 64, "maximum": 32000, "default": DEFAULT_ANALYSIS_TOKENS },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["pattern"]
            }
        }),
    ]
}

fn require_allow_analysis(allow_analysis: bool, tool: &str) -> Result<(), (i64, String)> {
    if allow_analysis {
        Ok(())
    } else {
        Err((
            -32602,
            format!("{tool} requires `fcg mcp --allow-analysis`"),
        ))
    }
}

fn parse_max_tokens(args: &Value) -> usize {
    args.get("maxTokens")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_ANALYSIS_TOKENS, |v| {
            usize::try_from(v).unwrap_or(MAX_MCP_TOKENS)
        })
        .clamp(MIN_MCP_TOKENS, MAX_MCP_TOKENS)
}

fn is_safe_prefix(p: &str) -> bool {
    if p.starts_with('/')
        || p.contains('\\')
        || p.contains('\0')
        || p.contains('\r')
        || p.contains('\n')
    {
        return false;
    }
    !std::path::Path::new(p).components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    })
}

fn parse_path_prefix(args: &Value) -> Result<Option<String>, (i64, String)> {
    match args.get("pathPrefix").and_then(Value::as_str) {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if !is_safe_prefix(trimmed) {
                return Err((
                    -32602,
                    "Invalid pathPrefix: must be a safe repo-relative path".to_owned(),
                ));
            }
            Ok(Some(trimmed.to_owned()))
        }
    }
}

pub(crate) fn handle_analysis_call(
    name: &str,
    engine: &Engine,
    allow_analysis: bool,
    fresh: &FreshnessSnapshot,
    args: &Value,
    as_json: bool,
    banner_tokens: usize,
) -> Result<(String, Option<usize>), (i64, String)> {
    match name {
        "fcg_audit" => handle_audit(engine, allow_analysis, fresh, args, as_json, banner_tokens),
        "fcg_clones" => handle_clones(engine, allow_analysis, fresh, args, as_json, banner_tokens),
        "fcg_query" => handle_query(engine, allow_analysis, fresh, args, as_json, banner_tokens),
        _ => Err((-32602, format!("Unknown tool: {name}"))),
    }
}

fn handle_audit(
    engine: &Engine,
    allow_analysis: bool,
    fresh: &FreshnessSnapshot,
    args: &Value,
    as_json: bool,
    banner_tokens: usize,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_analysis(allow_analysis, "fcg_audit")?;
    let path_prefix = parse_path_prefix(args)?;
    let include_tests = args
        .get("includeTests")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(100, |v| usize::try_from(v).unwrap_or(512))
        .clamp(1, 512);
    let max_tokens = parse_max_tokens(args);

    let report = fcg_core::analyze::run_audit(
        engine,
        &fcg_core::analyze::AuditOptions {
            path_prefix,
            include_tests,
            limit,
        },
    )
    .map_err(|e| (-32000, format!("audit error: {e}")))?;

    if as_json {
        Ok((
            format_list_json_budgeted(
                "findings",
                &report.findings,
                json!({
                    "files_scanned": report.files_scanned,
                    "truncated": report.truncated,
                }),
                fresh,
                max_tokens,
            ),
            None,
        ))
    } else {
        let body_budget = max_tokens.saturating_sub(banner_tokens);
        Ok((
            fcg_core::analyze::format_audit(&report, body_budget),
            Some(max_tokens),
        ))
    }
}

fn handle_clones(
    engine: &Engine,
    allow_analysis: bool,
    fresh: &FreshnessSnapshot,
    args: &Value,
    as_json: bool,
    banner_tokens: usize,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_analysis(allow_analysis, "fcg_clones")?;
    let path_prefix = parse_path_prefix(args)?;
    let min_nodes = args
        .get("minNodes")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(20)
        .clamp(5, 500);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(50, |v| usize::try_from(v).unwrap_or(200))
        .clamp(1, 200);
    let max_tokens = parse_max_tokens(args);

    let report = fcg_core::clones::find_ast_clones(
        engine,
        &fcg_core::clones::ClonesOptions {
            path_prefix,
            include_tests: false,
            min_nodes,
            limit,
            variant_of: None,
        },
    )
    .map_err(|e| (-32000, format!("clones error: {e}")))?;

    if as_json {
        Ok((
            format_list_json_budgeted(
                "groups",
                &report.groups,
                json!({
                    "files_scanned": report.files_scanned,
                    "truncated": report.truncated,
                }),
                fresh,
                max_tokens,
            ),
            None,
        ))
    } else {
        let body_budget = max_tokens.saturating_sub(banner_tokens);
        Ok((
            fcg_core::clones::format_clones(&report, body_budget),
            Some(max_tokens),
        ))
    }
}

fn handle_query(
    engine: &Engine,
    allow_analysis: bool,
    fresh: &FreshnessSnapshot,
    args: &Value,
    as_json: bool,
    banner_tokens: usize,
) -> Result<(String, Option<usize>), (i64, String)> {
    require_allow_analysis(allow_analysis, "fcg_query")?;
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .ok_or((-32602, "Missing required field: pattern".to_owned()))?;
    if pattern.trim().is_empty() || pattern.len() > MAX_QUERY_PATTERN_BYTES {
        return Err((
            -32602,
            format!("pattern must be 1..={MAX_QUERY_PATTERN_BYTES} bytes"),
        ));
    }
    let path_prefix = parse_path_prefix(args)?;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(100, |v| usize::try_from(v).unwrap_or(256))
        .clamp(1, 256);
    let max_tokens = parse_max_tokens(args);

    let report = fcg_core::struct_query::run_struct_query(
        engine,
        &fcg_core::struct_query::QueryOptions {
            pattern: pattern.to_owned(),
            path_prefix,
            include_tests: false,
            limit,
        },
    )
    .map_err(|e| (-32000, format!("query error: {e}")))?;

    if as_json {
        Ok((
            format_list_json_budgeted(
                "hits",
                &report.hits,
                json!({
                    "pattern": report.pattern,
                    "files_scanned": report.files_scanned,
                    "truncated": report.truncated,
                }),
                fresh,
                max_tokens,
            ),
            None,
        ))
    } else {
        let body_budget = max_tokens.saturating_sub(banner_tokens);
        Ok((
            fcg_core::struct_query::format_query(&report, body_budget),
            Some(max_tokens),
        ))
    }
}
