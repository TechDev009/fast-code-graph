use fcg_core::Engine;
use serde_json::{json, Value};

use crate::McpServeOptions;

pub(crate) fn read_only_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn edit_annotations() -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": true,
        "idempotentHint": false,
        "openWorldHint": false
    })
}

fn opt_in_edit_tool_definitions() -> [Value; 4] {
    let edit_ann = edit_annotations();
    let ro_ann = read_only_annotations();
    [
        json!({
            "name": "fcg_edit_symbol",
            "description": "AST-bounded symbolic edit (replace, insert_before, insert_after, delete) for `path#Symbol` or atomic multi-file `ops` batch with tree-sitter syntax gate, blake3 stale-hash guard, and optional speculative LSP pre-flight (`verifyLsp`). Defaults to read-only diff preview (`apply: false`).",
            "annotations": edit_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target symbol (`path#Symbol` or unique `Symbol`) for single edit." },
                    "op": { "type": "string", "enum": ["replace", "insert_before", "insert_after", "delete"] },
                    "body": { "type": "string", "description": "Replacement or inserted source text (required except for delete)." },
                    "expectedHash": { "type": "string", "description": "Optional blake3 file hash guard." },
                    "ops": {
                        "type": "array",
                        "maxItems": 32,
                        "description": "Atomic multi-file batch of `{target, op, body?, expectedHash?, force?}` operations (alternative to single target/op).",
                        "items": {
                            "type": "object",
                            "properties": {
                                "target": { "type": "string" },
                                "op": { "type": "string", "enum": ["replace", "insert_before", "insert_after", "delete"] },
                                "body": { "type": "string" },
                                "expectedHash": { "type": "string" },
                                "force": { "type": "boolean", "default": false }
                            },
                            "required": ["target", "op"]
                        }
                    },
                    "verifyLsp": { "type": "boolean", "default": false, "description": "Run in-memory speculative LSP typechecking before writing; blocks apply on new compiler errors unless forceVerify=true." },
                    "forceVerify": { "type": "boolean", "default": false, "description": "Apply even when verifyLsp reports new errors. Independent of `force`." },
                    "force": { "type": "boolean", "default": false, "description": "Allow delete even when incoming graph references exist (does not override verifyLsp)." },
                    "apply": { "type": "boolean", "default": false, "description": "Write atomically to disk when true; preview diff only when false." },
                    "json": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "fcg_lsp_rename",
            "description": "Semantic cross-file LSP rename at 1-indexed (line, col) with all-or-nothing in-memory preflight and canonical root jail. Defaults to read-only diff preview (`apply: false`).",
            "annotations": edit_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "line": { "type": "integer", "minimum": 1 },
                    "col": { "type": "integer", "minimum": 1, "default": 1 },
                    "newName": { "type": "string", "description": "New identifier name." },
                    "apply": { "type": "boolean", "default": false, "description": "Commit all preflighted file edits atomically when true; preview only when false." },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["path", "line", "newName"]
            }
        }),
        json!({
            "name": "fcg_lsp_definition",
            "description": "Semantic LSP go-to-definition at 1-indexed (line, col) using the user-configured language server.",
            "annotations": ro_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "line": { "type": "integer", "minimum": 1 },
                    "col": { "type": "integer", "minimum": 1, "default": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 25 },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["path", "line"]
            }
        }),
        json!({
            "name": "fcg_lsp_diagnostics",
            "description": "Semantic LSP diagnostics (errors/warnings/info/hints) for a workspace-relative file using the user-configured language server.",
            "annotations": ro_ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "severity": { "type": "string", "enum": ["all", "error", "warning", "info", "hint"], "default": "all" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["path"]
            }
        }),
    ]
}

pub(crate) fn tool_definitions(engine: &Engine, opts: McpServeOptions) -> Value {
    let ann = read_only_annotations();
    let mcp = &engine.config().mcp;
    let explore_tool = json!({
        "name": "fcg_explore",
        "description": "Single-call code exploration: takes a natural-language question, concept, or symbol name and returns ranked entry points, session-deduped code snippets, and related callers/callees in one token-budgeted response. maxTokens is a ceiling (unused budget costs 0 tokens); raise maxTokens (up to 32000) if any span is truncated or omitted.",
        "annotations": ann,
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Natural-language question, concept, or symbol name to explore." },
                "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                "maxEntries": { "type": "integer", "default": 4, "minimum": 1, "maximum": 8 },
                "hops": { "type": "integer", "default": 2, "minimum": 1, "maximum": 3 },
                "includeTests": { "type": "boolean", "default": mcp.include_tests_by_default },
                "maxTokens": { "type": "integer", "default": mcp.default_explore_tokens, "minimum": 64, "maximum": 32000, "description": "Upper token ceiling (only used as needed; raise up to 32000 for larger function bodies or more spans)." },
                "json": { "type": "boolean", "default": false }
            },
            "required": ["query"]
        }
    });

    if opts.explore_only {
        let mut tools = vec![explore_tool];
        if opts.allow_edits {
            tools.extend(opt_in_edit_tool_definitions());
        }
        if opts.allow_analysis {
            tools.extend(crate::analysis_tools::opt_in_analysis_tool_definitions());
        }
        return Value::Array(tools);
    }

    let mut tools = json!([
        explore_tool,
        {
            "name": "fcg_find",
            "description": "Hybrid symbol + trigram full-text search across all indexed text files with a hard token budget.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Symbol name, path fragment, or literal text to search." },
                    "kind": { "type": "string", "enum": ["all", "symbol", "file", "text", "refs"], "default": "all" },
                    "pathPrefix": { "type": "string", "description": "Optional repo-relative directory prefix filter." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
                    "exact": { "type": "boolean", "default": false },
                    "compact": { "type": "boolean", "default": true },
                    "maxTokens": { "type": "integer", "default": mcp.default_find_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["query"]
            }
        },
        {
            "name": "fcg_outline",
            "description": "Return compact file skeletons (signatures and line ranges only, no bodies) for 1-10 files.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 10 },
                    "depth": { "type": "integer", "enum": [1, 2], "default": 1 },
                    "compact": { "type": "boolean", "default": true },
                    "maxTokens": { "type": "integer", "default": mcp.default_outline_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["paths"]
            }
        },
        {
            "name": "fcg_impact",
            "description": "Ranked blast radius (callers/callees/importers) for a symbol, file, git diff ref, or sibling worktree overlap (`overlap:all`, `overlap:<id>`, `worktree:<id>`). Pass bundle=true to include the target definition body in one call.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Symbol name, repo-relative path, git:<ref>, or overlap:all / overlap:<worktree_id>." },
                    "direction": { "type": "string", "enum": ["callers", "callees", "both"], "default": "callers" },
                    "hops": { "type": "integer", "default": 2, "minimum": 1, "maximum": 4 },
                    "includeTests": { "type": "boolean", "default": mcp.include_tests_by_default },
                    "bundle": { "type": "boolean", "default": false, "description": "Include target symbol definition body alongside impact graph." },
                    "maxTokens": { "type": "integer", "default": mcp.default_impact_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["target"]
            }
        },
        {
            "name": "fcg_slice",
            "description": "Read exact line spans (path:start-end, path:line, path#SymbolName, bare SymbolName, conflicts:<path>, diff[:<ref>]:<path>, or diff:summary[:<ref>]) for 1-8 locations instead of full files.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "spans": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 8 },
                    "contextLines": { "type": "integer", "default": 2, "minimum": 0, "maximum": 10 },
                    "maxTokens": { "type": "integer", "default": mcp.default_slice_tokens },
                    "json": { "type": "boolean", "default": false }
                },
                "required": ["spans"]
            }
        },
        {
            "name": "fcg_status",
            "description": "Show worktree ID, shared CAS path, indexed file count, freshness state, and index size on disk.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "json": { "type": "boolean", "default": false }
                }
            }
        }
    ]);
    if opts.allow_edits {
        if let Some(arr) = tools.as_array_mut() {
            arr.extend(opt_in_edit_tool_definitions());
        }
    }
    if opts.allow_analysis {
        if let Some(arr) = tools.as_array_mut() {
            arr.extend(crate::analysis_tools::opt_in_analysis_tool_definitions());
        }
    }
    tools
}
