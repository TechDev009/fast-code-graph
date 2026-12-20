use std::fs;
use std::sync::OnceLock;

use fcg_core::budget::estimate_tokens;
use fcg_core::Engine;
use serde_json::{json, Value};

use crate::freshness::FreshnessState;
use crate::server::handle_request_with_options;
use crate::slice_cache::SliceSessionCache;
use crate::McpServeOptions;

#[cfg(test)]
fn make_analysis_repo(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fcg-mcp-analysis-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let src = dir.join("src");
    fs::create_dir_all(&src).expect("create src");
    fs::write(
        src.join("app.ts"),
        "export function alpha(req: any) {\n  const x = req.query.cmd;\n  try { eval(x); } catch (e) {}\n  return x;\n}\n",
    )
    .expect("write app.ts");
    fs::write(
        src.join("dup.ts"),
        "export function one(a: number, b: number) { const s = a + b; if (s > 10) { return s * 2; } return s - 1; }\nexport function two(x: number, y: number) { const t = x + y; if (t > 10) { return t * 2; } return t - 1; }\n",
    )
    .expect("write dup.ts");
    dir
}

#[cfg(test)]
fn call_rpc(engine: &Engine, opts: McpServeOptions, id: u64, method: &str, params: Value) -> Value {
    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();
    let broker = OnceLock::new();
    let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    handle_request_with_options(engine, &freshness, opts, &mut cache, &broker, &req)
        .expect("rpc response")
}

#[test]
fn default_mode_keeps_six_tools_and_rejects_analysis_calls() {
    let dir = make_analysis_repo("default");
    let engine = Engine::open(&dir).expect("open");
    engine.sync().expect("sync");

    let list_resp = call_rpc(
        &engine,
        McpServeOptions::default(),
        1,
        "tools/list",
        json!({}),
    );
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 6, "default tools/list must stay strictly 6");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for hidden in ["fcg_audit", "fcg_clones", "fcg_query"] {
        assert!(
            !names.contains(&hidden),
            "{hidden} leaked into default tools/list"
        );
        let resp = call_rpc(
            &engine,
            McpServeOptions::default(),
            2,
            "tools/call",
            json!({ "name": hidden, "arguments": { "pattern": "eval($X)" } }),
        );
        assert_eq!(
            resp["error"]["code"], -32602,
            "expected -32602 for {hidden}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn allow_analysis_exposes_three_read_only_budgeted_tools_with_freshness() {
    let dir = make_analysis_repo("enabled");
    let engine = Engine::open(&dir).expect("open");
    engine.sync().expect("sync");

    let opts = McpServeOptions {
        explore_only: false,
        allow_edits: false,
        allow_analysis: true,
    };

    let list_resp = call_rpc(&engine, opts, 1, "tools/list", json!({}));
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 9, "6 default + 3 analysis tools");

    // Verify read-only annotations and that fcg_query never exposes rewrite/apply.
    for name in ["fcg_audit", "fcg_clones", "fcg_query"] {
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        if name == "fcg_query" {
            let props = tool["inputSchema"]["properties"]
                .as_object()
                .expect("props");
            assert!(!props.contains_key("rewrite"));
            assert!(!props.contains_key("apply"));
        }
    }

    // Exercise JSON mode + freshness + maxTokens enforcement for all 3 tools.
    for (name, args) in [
        ("fcg_audit", json!({ "json": true, "maxTokens": 1200 })),
        (
            "fcg_clones",
            json!({ "minNodes": 5, "json": true, "maxTokens": 1200 }),
        ),
        (
            "fcg_query",
            json!({ "pattern": "eval($X)", "json": true, "maxTokens": 1200 }),
        ),
    ] {
        let resp = call_rpc(
            &engine,
            opts,
            2,
            "tools/call",
            json!({ "name": name, "arguments": args }),
        );
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{name} missing text: {resp}"));
        let parsed: Value = serde_json::from_str(text).expect("valid json");
        assert!(
            parsed.get("freshness").is_some(),
            "{name} missing freshness: {parsed}"
        );
    }

    // Tight maxTokens cap must stay bounded.
    let tight = call_rpc(
        &engine,
        opts,
        3,
        "tools/call",
        json!({ "name": "fcg_audit", "arguments": { "maxTokens": 64 } }),
    );
    let tight_text = tight["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    assert!(
        estimate_tokens(tight_text) <= 72,
        "budget exceeded: {tight_text}"
    );

    // Path traversal in pathPrefix must be rejected.
    let bad_prefix = call_rpc(
        &engine,
        opts,
        4,
        "tools/call",
        json!({ "name": "fcg_audit", "arguments": { "pathPrefix": "../etc" } }),
    );
    assert_eq!(bad_prefix["error"]["code"], -32602);

    let _ = fs::remove_dir_all(&dir);
}
