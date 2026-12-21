use crate::freshness::FreshnessState;
use crate::server::{handle_request, handle_request_with_options, parse_frame};
use crate::slice_cache::{format_slice_deduped, SliceSessionCache};
use crate::watcher::{poll_leader_pending, publish_pending, try_acquire_watcher_lock};
use crate::McpServeOptions;
use fcg_core::budget::estimate_tokens;
use fcg_core::{Engine, SliceEntry};
use serde_json::{json, Value};
use std::sync::OnceLock;

fn make_temp_repo(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fcg-mcp-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let src_dir = dir.join("src");
    std::fs::create_dir_all(&src_dir).expect("create temp repo");
    std::fs::write(
            src_dir.join("lib.rs"),
            "pub fn target_fn() -> i32 {\n    42\n}\n\npub fn caller_fn() -> i32 {\n    target_fn()\n}\n\npub fn validate_session_token(tok: &str) -> bool {\n    !tok.is_empty()\n}\n\npub fn authenticate_request(tok: &str) -> bool {\n    validate_session_token(tok)\n}\n",
        )
        .expect("write lib.rs");
    dir
}

#[test]
fn slice_session_dedup_detects_unchanged_and_edited_spans() {
    let mut cache = SliceSessionCache::new();
    let entry_v1 = vec![SliceEntry {
        span: "src/lib.rs:1-3".to_owned(),
        path: "src/lib.rs".to_owned(),
        line_start: 1,
        line_end: 3,
        content: "   1 | pub fn hello() {}\n".to_owned(),
    }];
    let first = format_slice_deduped(&entry_v1, 1200, &mut cache);
    assert!(first.contains("pub fn hello()"));

    let second = format_slice_deduped(&entry_v1, 1200, &mut cache);
    assert!(second.contains("unchanged; already shown earlier in session"));
    assert!(!second.contains("pub fn hello()"));

    let entry_v2 = vec![SliceEntry {
        span: "src/lib.rs:1-3".to_owned(),
        path: "src/lib.rs".to_owned(),
        line_start: 1,
        line_end: 3,
        content: "   1 | pub fn hello_v2() {}\n".to_owned(),
    }];
    let third = format_slice_deduped(&entry_v2, 1200, &mut cache);
    assert!(third.contains("pub fn hello_v2()"));
}

#[test]
fn slice_session_dedup_handles_subsets_and_overlaps() {
    let mut cache = SliceSessionCache::new();
    let wide = vec![SliceEntry {
            span: "src/app.rs:1-6".to_owned(),
            path: "src/app.rs".to_owned(),
            line_start: 1,
            line_end: 6,
            content: "   1 |         fn a() {}\n   2 |         fn b() {}\n   3 |         fn c() {}\n   4 |         fn d() {}\n   5 |         fn e() {}\n   6 |         fn f() {}\n".to_owned(),
        }];
    let first = format_slice_deduped(&wide, 1200, &mut cache);
    // Common 8-space indent is stripped while keeping line numbers.
    assert!(first.contains("   1 | fn a() {}"), "first={first}");

    // Strict subset 2-4 is fully deduplicated.
    let subset = vec![SliceEntry {
        span: "src/app.rs:2-4".to_owned(),
        path: "src/app.rs".to_owned(),
        line_start: 2,
        line_end: 4,
        content: "   2 |         fn b() {}\n   3 |         fn c() {}\n   4 |         fn d() {}\n"
            .to_owned(),
    }];
    let sub_out = format_slice_deduped(&subset, 1200, &mut cache);
    assert!(
        sub_out.contains("unchanged; already shown earlier in session"),
        "sub_out={sub_out}"
    );

    // Partial overlap 4-8 collapses 4-6 and emits only 7-8.
    let overlap = vec![SliceEntry {
            span: "src/app.rs:4-8".to_owned(),
            path: "src/app.rs".to_owned(),
            line_start: 4,
            line_end: 8,
            content: "   4 |         fn d() {}\n   5 |         fn e() {}\n   6 |         fn f() {}\n   7 |         fn g() {}\n   8 |         fn h() {}\n".to_owned(),
        }];
    let ov_out = format_slice_deduped(&overlap, 1200, &mut cache);
    assert!(
        ov_out.contains("lines 4-6 unchanged (already shown)"),
        "ov_out={ov_out}"
    );
    assert!(ov_out.contains("fn g() {}"), "ov_out={ov_out}");
    assert!(ov_out.contains("fn h() {}"), "ov_out={ov_out}");
    assert!(!ov_out.contains("fn d() {}"), "ov_out={ov_out}");
}

#[test]
fn impact_bundle_returns_definition_and_callers_with_session_dedup() {
    let dir = make_temp_repo("bundle");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "fcg_impact",
            "arguments": {
                "target": "target_fn",
                "direction": "both",
                "bundle": true
            }
        }
    });

    let resp1 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp1");
    let text1 = resp1["result"]["content"][0]["text"]
        .as_str()
        .expect("text1");
    assert!(text1.contains("pub fn target_fn()"), "text1={text1}");
    assert!(text1.contains("# fcg_impact"), "text1={text1}");
    assert!(text1.contains("caller_fn"), "text1={text1}");

    let resp2 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp2");
    let text2 = resp2["result"]["content"][0]["text"]
        .as_str()
        .expect("text2");
    assert!(
        text2.contains("unchanged; already shown earlier in session"),
        "text2={text2}"
    );
    assert!(text2.contains("caller_fn"), "text2={text2}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn freshness_banner_warns_on_pending_files_and_clears_after_sync() {
    let dir = make_temp_repo("freshness");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    assert!(freshness.banner().is_none());

    freshness.record_pending(&["src/auth.ts".to_owned(), "src/session.ts".to_owned()]);
    let banner = freshness.banner().expect("banner expected");
    assert!(banner.contains("2 pending file(s)"), "banner={banner}");
    assert!(banner.contains("src/auth.ts"), "banner={banner}");
    assert!(banner.contains("src/session.ts"), "banner={banner}");

    let mut cache = SliceSessionCache::new();
    let req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "fcg_find",
            "arguments": { "query": "target_fn" }
        }
    });
    let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
    let text = resp["result"]["content"][0]["text"].as_str().expect("text");
    assert!(text.starts_with("⚠️ Index freshness:"), "text={text}");

    let seq = freshness.mark_sync_started();
    freshness.mark_sync_succeeded(seq, 12);
    assert!(freshness.banner().is_none());
    assert_eq!(freshness.snapshot().generation, 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn standby_mirrors_the_leaders_pending_files() {
    let dir = std::env::temp_dir().join(format!(
        "fcg_pending_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    let leader = FreshnessState::default();
    let standby = FreshnessState::default();
    let mut seen = None;

    poll_leader_pending(&dir, &standby, &mut seen);
    assert!(standby.banner().is_none());

    leader.record_pending(&["src/auth.ts".to_owned(), "src/db.ts".to_owned()]);
    publish_pending(&dir, &leader.export_pending());
    poll_leader_pending(&dir, &standby, &mut seen);
    let banner = standby.banner().expect("banner");
    assert!(banner.contains("2 pending file(s)"), "banner={banner}");
    assert!(banner.contains("src/auth.ts"), "banner={banner}");

    let seq = leader.mark_sync_started();
    leader.mark_sync_succeeded(seq, 5);
    publish_pending(&dir, &leader.export_pending());
    poll_leader_pending(&dir, &standby, &mut seen);
    assert!(standby.banner().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explore_handles_natural_language_queries_with_dedup_and_explore_only_mode() {
    let dir = make_temp_repo("explore");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();

    // explore_only=true exposes only 1 tool (`fcg_explore`)
    let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let list_resp = handle_request(&engine, &freshness, true, &mut cache, &list_req).expect("list");
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "fcg_explore");

    // Natural-language question finds session token validation + caller in one call
    let req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "fcg_explore",
            "arguments": {
                "query": "how does session token validation work?"
            }
        }
    });
    let resp1 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp1");
    let text1 = resp1["result"]["content"][0]["text"]
        .as_str()
        .expect("text1");
    assert!(text1.contains("# fcg_explore"), "text1={text1}");
    assert!(text1.contains("validate_session_token"), "text1={text1}");
    assert!(text1.contains("authenticate_request"), "text1={text1}");

    // Second identical call deduplicates already-shown code spans
    let resp2 = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp2");
    let text2 = resp2["result"]["content"][0]["text"]
        .as_str()
        .expect("text2");
    assert!(
        text2.contains("unchanged; already shown earlier in session"),
        "text2={text2}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mcp_strictly_enforces_token_budget_on_long_single_line_and_banner() {
    let dir = make_temp_repo("longline");
    let long_line = format!("export const BIG_PAYLOAD = \"{}\";\n", "x".repeat(8_000));
    std::fs::write(dir.join("src/minified.js"), &long_line).expect("write minified.js");

    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    freshness.record_pending(&["src/minified.js".to_owned()]);
    let mut cache = SliceSessionCache::new();

    // 1. Text mode with freshness banner + 8KB single-line file under 128-token budget
    let slice_req = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "fcg_slice",
            "arguments": {
                "spans": ["src/minified.js:1"],
                "maxTokens": 128
            }
        }
    });
    let resp =
        handle_request(&engine, &freshness, false, &mut cache, &slice_req).expect("slice resp");
    let text = resp["result"]["content"][0]["text"].as_str().expect("text");
    assert!(
        estimate_tokens(text) <= 128,
        "expected <= 128 tokens, got {} tokens:\n{text}",
        estimate_tokens(text)
    );
    assert!(text.starts_with("⚠️ Index freshness:"), "expected banner");

    // 2. JSON mode with 8KB single-line file under 128-token budget: valid JSON, includes freshness, <= 128 tokens
    let json_slice_req = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": {
            "name": "fcg_slice",
            "arguments": {
                "spans": ["src/minified.js:1"],
                "maxTokens": 128,
                "json": true
            }
        }
    });
    let jresp = handle_request(&engine, &freshness, false, &mut cache, &json_slice_req)
        .expect("json slice resp");
    let jtext = jresp["result"]["content"][0]["text"]
        .as_str()
        .expect("jtext");
    assert!(
        estimate_tokens(jtext) <= 128,
        "expected JSON <= 128 tokens, got {} tokens: {jtext}",
        estimate_tokens(jtext)
    );
    let parsed: Value = serde_json::from_str(jtext).expect("valid JSON");
    assert_eq!(parsed["truncated"], Value::Bool(true));
    assert_eq!(parsed["freshness"]["state"], "syncing");
    assert_eq!(parsed["freshness"]["pending_count"], 1);

    // 3. fcg_find / fcg_explore JSON responses also carry structured freshness and obey maxTokens
    for (tool, args) in [
        (
            "fcg_find",
            json!({ "query": "target_fn", "maxTokens": 128, "json": true }),
        ),
        (
            "fcg_explore",
            json!({ "query": "validate_session_token", "maxTokens": 256, "json": true }),
        ),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        });
        let r = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
        let t = r["result"]["content"][0]["text"].as_str().expect("text");
        let budget = args["maxTokens"].as_u64().unwrap() as usize;
        assert!(
            estimate_tokens(t) <= budget,
            "{tool} JSON exceeded {budget} tokens (got {}): {t}",
            estimate_tokens(t)
        );
        let v: Value = serde_json::from_str(t).expect("valid JSON");
        assert_eq!(v["freshness"]["state"], "syncing");
        assert_eq!(v["freshness"]["pending_count"], 1);
        assert!(v.get("truncated").is_some());
        assert!(v.get("omitted").is_some());
    }

    // 4. Tight 64-token budget and 128-token long-query budget in fcg_explore / fcg_find JSON mode
    let long_query = format!("validate_session_token {}", "context ".repeat(120));
    for (tool, args) in [
        (
            "fcg_explore",
            json!({ "query": "validate_session_token", "maxTokens": 64, "json": true }),
        ),
        (
            "fcg_explore",
            json!({ "query": long_query, "maxTokens": 128, "json": true }),
        ),
        (
            "fcg_find",
            json!({ "query": long_query, "maxTokens": 64, "json": true }),
        ),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        });
        let r = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
        let t = r["result"]["content"][0]["text"].as_str().expect("text");
        let budget = args["maxTokens"].as_u64().unwrap() as usize;
        assert!(
            estimate_tokens(t) <= budget,
            "{tool} JSON exceeded {budget} tokens (got {} tokens, {} bytes): {t}",
            estimate_tokens(t),
            t.len()
        );
        let v: Value = serde_json::from_str(t).expect("valid JSON");
        assert_eq!(v["freshness"]["state"], "syncing");
        assert_eq!(v["freshness"]["pending_count"], 1);
        assert_eq!(v["truncated"], Value::Bool(true));
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_one_watcher_lock_holder_per_worktree() {
    let dir = std::env::temp_dir().join(format!(
        "fcg_watcher_lock_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir(&dir).expect("create temp dir");
    let first = try_acquire_watcher_lock(&dir);
    assert!(first.is_some(), "first watcher should acquire lock");
    let second = try_acquire_watcher_lock(&dir);
    assert!(
        second.is_none(),
        "second watcher on same worktree must stay on standby"
    );
    drop(first);
    let promotion_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let promoted = loop {
        if let Some(lock) = try_acquire_watcher_lock(&dir) {
            break Some(lock);
        }
        if std::time::Instant::now() >= promotion_deadline {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert!(
        promoted.is_some(),
        "standby watcher should promote once leader drops"
    );
    drop(promoted);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn allow_edits_is_opt_in_and_defaults_to_preview() {
    let dir = make_temp_repo("allow_edits");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();

    // Default mode: strictly 4 read-only tools and rejects opt-in edit/LSP tools
    let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let default_list =
        handle_request(&engine, &freshness, false, &mut cache, &list_req).expect("list");
    let default_tools = default_list["result"]["tools"].as_array().expect("tools");
    assert_eq!(default_tools.len(), 4);

    let edit_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "fcg_edit_symbol",
            "arguments": {
                "target": "src/lib.rs#target_fn",
                "op": "replace",
                "body": "pub fn target_fn() -> i32 {\n    99\n}"
            }
        }
    });
    for blocked_req in [
        edit_req.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "fcg_lsp_definition",
                "arguments": { "path": "src/lib.rs", "line": 1 }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "fcg_lsp_diagnostics",
                "arguments": { "path": "src/lib.rs" }
            }
        }),
    ] {
        let blocked =
            handle_request(&engine, &freshness, false, &mut cache, &blocked_req).expect("blocked");
        assert!(blocked.get("error").is_some(), "expected error: {blocked}");
    }

    // Opt-in mode: 8 tools (4 default + 4 edit/LSP), preview does not modify disk, apply=true commits atomically
    let opts = McpServeOptions {
        explore_only: false,
        allow_edits: true,
        allow_analysis: false,
    };
    let lsp_broker = OnceLock::new();
    let opt_list = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &list_req,
    )
    .expect("opt list");
    let opt_tools = opt_list["result"]["tools"].as_array().expect("opt tools");
    assert_eq!(opt_tools.len(), 8);

    let preview = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &edit_req,
    )
    .expect("preview");
    let preview_txt = preview["result"]["content"][0]["text"]
        .as_str()
        .expect("preview text");
    assert!(preview_txt.contains("(preview)"), "preview={preview_txt}");
    assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
        .unwrap()
        .contains("42"));

    let apply_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "fcg_edit_symbol",
            "arguments": {
                "target": "src/lib.rs#target_fn",
                "op": "replace",
                "body": "pub fn target_fn() -> i32 {\n    99\n}",
                "apply": true
            }
        }
    });
    let applied = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &apply_req,
    )
    .expect("applied");
    let applied_txt = applied["result"]["content"][0]["text"]
        .as_str()
        .expect("applied text");
    assert!(applied_txt.contains("(applied)"), "applied={applied_txt}");
    assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
        .unwrap()
        .contains("99"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mcp_overlap_and_diff_summary_preserve_6_tool_schema_and_budgeted_json() {
    let dir = make_temp_repo("overlap_diff_mcp");
    let git_cmd = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .current_dir(&dir)
            .args(args)
            .status()
            .expect("git");
        assert!(st.success(), "git {args:?} failed");
    };
    git_cmd(&["init", "-b", "main"]);
    git_cmd(&["config", "user.email", "test@fcg.local"]);
    git_cmd(&["config", "user.name", "FCG Test"]);
    git_cmd(&["add", "."]);
    git_cmd(&["commit", "-m", "init"]);

    // Edit src/lib.rs so diff:summary has a modified symbol.
    std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn target_fn() -> i32 {\n    100\n}\n\npub fn caller_fn() -> i32 {\n    target_fn()\n}\n",
        )
        .expect("edit lib.rs");

    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();

    // 1. Default schema stays strictly 4 tools.
    let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let list_resp =
        handle_request(&engine, &freshness, false, &mut cache, &list_req).expect("list");
    assert_eq!(list_resp["result"]["tools"].as_array().unwrap().len(), 4);

    // 2. fcg_impact target="overlap:all" works in both text and budgeted JSON modes.
    for as_json in [false, true] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "fcg_impact",
                "arguments": { "target": "overlap:all", "maxTokens": 256, "json": as_json }
            }
        });
        let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
        let text = resp["result"]["content"][0]["text"].as_str().expect("text");
        assert!(estimate_tokens(text) <= 256, "exceeded budget: {text}");
        if as_json {
            let v: Value = serde_json::from_str(text).expect("valid overlap JSON");
            assert_eq!(v["peers_checked"], 0);
            assert!(v.get("freshness").is_some());
        } else {
            assert!(text.contains("# fcg_overlap"), "text={text}");
        }
    }

    // 3. fcg_slice spans=["diff:summary:HEAD"] returns compact symbol summary + valid JSON.
    for as_json in [false, true] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "fcg_slice",
                "arguments": { "spans": ["diff:summary:HEAD"], "maxTokens": 256, "json": as_json }
            }
        });
        let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
        let text = resp["result"]["content"][0]["text"].as_str().expect("text");
        assert!(estimate_tokens(text) <= 256, "exceeded budget: {text}");
        if as_json {
            let v: Value = serde_json::from_str(text).expect("valid diff summary JSON");
            assert_eq!(v["summary"], Value::Bool(true));
            assert_eq!(v["total_files"], 1);
        } else {
            assert!(text.contains("# fcg_diff_summary"), "text={text}");
            assert!(text.contains("target_fn"), "text={text}");
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice_outline_prefix_returns_compact_skeleton_and_rejects_removed_tools() {
    let dir = make_temp_repo("outline_compact");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();

    let outline_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "fcg_slice",
            "arguments": { "spans": ["outline:src/lib.rs"] }
        }
    });
    let outline_resp =
        handle_request(&engine, &freshness, false, &mut cache, &outline_req).expect("outline");
    let outline_txt = outline_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("outline text");
    assert!(
        outline_txt.contains("fn: target_fn, caller_fn"),
        "outline={outline_txt}"
    );
    assert!(!outline_txt.contains("-> i32"), "outline={outline_txt}");

    let json_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "fcg_slice",
            "arguments": { "spans": ["outline:2:src/lib.rs"], "json": true }
        }
    });
    let json_resp =
        handle_request(&engine, &freshness, false, &mut cache, &json_req).expect("json");
    let parsed: Value = serde_json::from_str(
        json_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("valid json");
    assert!(parsed.get("entries").is_some());
    assert!(parsed.get("freshness").is_some());

    for removed in ["fcg_outline", "fcg_status"] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": removed, "arguments": {} }
        });
        let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("resp");
        assert_eq!(
            resp["error"]["code"], -32602,
            "expected -32602 for {removed}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_schema_gates_edit_tool_on_allow_edits_flag() {
    let dir = make_temp_repo("schema_gate");
    let engine = Engine::open(&dir).expect("open");

    let ro = crate::schema::tool_definitions(&engine, McpServeOptions::default());
    let ro_tools = ro.as_array().expect("tools array");
    let ro_names: Vec<&str> = ro_tools
        .iter()
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
        .collect();
    assert!(!ro_names.contains(&"fcg_edit_symbol"));
    assert!(ro_names.contains(&"fcg_explore"));

    let rw_opts = McpServeOptions {
        allow_edits: true,
        ..McpServeOptions::default()
    };
    let rw = crate::schema::tool_definitions(&engine, rw_opts);
    let rw_tools = rw.as_array().expect("tools array");
    let rw_names: Vec<&str> = rw_tools
        .iter()
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
        .collect();
    assert!(rw_names.contains(&"fcg_edit_symbol"));

    for tool in rw_tools {
        let schema = tool.get("inputSchema").expect("inputSchema");
        assert_eq!(schema.get("type").and_then(|t| t.as_str()), Some("object"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_frames_get_a_json_rpc_parse_error_instead_of_silence() {
    assert!(matches!(parse_frame(b"  \n"), Ok(None)));
    let ok = parse_frame(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .expect("valid")
        .expect("request");
    assert_eq!(ok["method"], "ping");

    for bad in [&b"{not json"[..], &[0xff, 0xfe][..]] {
        let err = parse_frame(bad).expect_err("must be rejected");
        assert_eq!(err["error"]["code"], -32700);
        assert!(err["id"].is_null());
    }
}

#[test]
fn impact_supports_trace_and_plan_without_adding_tools() {
    let dir = make_temp_repo("trace_plan");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();

    // 1. trace:caller_fn->target_fn in text and JSON modes
    for as_json in [false, true] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "fcg_impact",
                "arguments": { "target": "trace:caller_fn->target_fn", "json": as_json }
            }
        });
        let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("trace");
        let text = resp["result"]["content"][0]["text"].as_str().expect("text");
        if as_json {
            let v: Value = serde_json::from_str(text).expect("valid trace json");
            assert!(v.get("paths").is_some());
            assert!(v.get("freshness").is_some());
        } else {
            assert!(text.contains("# fcg_trace"), "text={text}");
            assert!(text.contains("target_fn"), "text={text}");
        }
    }

    // 2. Malformed trace target rejected with -32602
    let bad_trace = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "fcg_impact",
            "arguments": { "target": "trace:only_one" }
        }
    });
    let bad_resp = handle_request(&engine, &freshness, false, &mut cache, &bad_trace).expect("bad");
    assert_eq!(bad_resp["error"]["code"], -32602);

    // 3. plan:target_fn and mode="plan" both return design plan + freshness in JSON mode
    for args in [
        json!({ "target": "plan:target_fn", "json": false }),
        json!({ "target": "target_fn", "mode": "plan", "json": true }),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "fcg_impact", "arguments": args }
        });
        let resp = handle_request(&engine, &freshness, false, &mut cache, &req).expect("plan");
        let text = resp["result"]["content"][0]["text"].as_str().expect("text");
        if args["json"] == true {
            let v: Value = serde_json::from_str(text).expect("valid plan json");
            assert!(v.get("reuse_signatures").is_some());
            assert!(v.get("freshness").is_some());
        } else {
            assert!(text.starts_with("PLAN: target_fn"), "text={text}");
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}
