use std::sync::OnceLock;

use fcg_core::Engine;
use serde_json::json;

use crate::freshness::FreshnessState;
use crate::server::{handle_request, handle_request_with_options};
use crate::slice_cache::SliceSessionCache;
use crate::McpServeOptions;

fn make_two_file_repo(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fcg-mcp-edit-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let src = dir.join("src");
    std::fs::create_dir_all(&src).expect("create temp repo");
    std::fs::write(
        src.join("lib.rs"),
        "pub fn alpha() -> i32 {\n    1\n}\n\npub fn beta() -> i32 {\n    alpha()\n}\n",
    )
    .expect("write lib.rs");
    std::fs::write(src.join("extra.rs"), "pub fn gamma() -> i32 {\n    2\n}\n")
        .expect("write extra.rs");
    dir
}

#[test]
fn fcg_edit_symbol_batch_ops_are_atomic_and_invalidate_slice_cache() {
    let dir = make_two_file_repo("batch_atomic");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();
    let lsp_broker = OnceLock::new();
    let opts = McpServeOptions {
        explore_only: false,
        allow_edits: true,
        allow_analysis: false,
    };

    // Prime SliceSessionCache for both files.
    let slice_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "fcg_slice",
            "arguments": { "spans": ["src/lib.rs:1-3", "src/extra.rs:1-3"] }
        }
    });
    let s1 = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &slice_req,
    )
    .expect("slice 1");
    let s1_txt = s1["result"]["content"][0]["text"].as_str().expect("s1 txt");
    assert!(s1_txt.contains("pub fn alpha()"), "s1={s1_txt}");
    assert!(s1_txt.contains("pub fn gamma()"), "s1={s1_txt}");

    // 1. Atomic failure: second op introduces a syntax error -> neither file is modified.
    let bad_batch = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "fcg_edit_symbol",
            "arguments": {
                "apply": true,
                "ops": [
                    {
                        "target": "src/lib.rs#alpha",
                        "op": "replace",
                        "body": "pub fn alpha() -> i32 {\n    10\n}"
                    },
                    {
                        "target": "src/extra.rs#gamma",
                        "op": "replace",
                        "body": "pub fn gamma( -> {{{ broken"
                    }
                ]
            }
        }
    });
    let bad_resp = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &bad_batch,
    )
    .expect("bad batch");
    assert!(
        bad_resp.get("error").is_some(),
        "syntax-broken batch must fail closed: {bad_resp}"
    );
    assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
        .unwrap()
        .contains("    1\n"));
    assert!(std::fs::read_to_string(dir.join("src/extra.rs"))
        .unwrap()
        .contains("    2\n"));

    // 2. Valid 2-file atomic batch apply succeeds and invalidates cached slices for both files.
    let good_batch = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "fcg_edit_symbol",
            "arguments": {
                "apply": true,
                "ops": [
                    {
                        "target": "src/lib.rs#alpha",
                        "op": "replace",
                        "body": "pub fn alpha() -> i32 {\n    10\n}"
                    },
                    {
                        "target": "src/extra.rs#gamma",
                        "op": "replace",
                        "body": "pub fn gamma() -> i32 {\n    20\n}"
                    }
                ]
            }
        }
    });
    let ok_resp = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &good_batch,
    )
    .expect("good batch");
    let ok_txt = ok_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("ok txt");
    assert!(ok_txt.contains("edit batch (applied)"), "ok={ok_txt}");
    assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
        .unwrap()
        .contains("10"));
    assert!(std::fs::read_to_string(dir.join("src/extra.rs"))
        .unwrap()
        .contains("20"));

    // Subsequent slice must return updated contents rather than stale session dedup stubs.
    let s2 = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &slice_req,
    )
    .expect("slice 2");
    let s2_txt = s2["result"]["content"][0]["text"].as_str().expect("s2 txt");
    assert!(
        s2_txt.contains("10"),
        "expected fresh lib.rs slice: {s2_txt}"
    );
    assert!(
        s2_txt.contains("20"),
        "expected fresh extra.rs slice: {s2_txt}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fcg_edit_symbol_verify_lsp_gates_apply_consistently_and_schema_exposes_new_fields() {
    let dir = make_two_file_repo("verify_lsp");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let freshness = FreshnessState::default();
    let mut cache = SliceSessionCache::new();
    let lsp_broker = OnceLock::new();

    // Default schema stays strictly 4 tools.
    let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let ro_list = handle_request(&engine, &freshness, false, &mut cache, &list_req).expect("ro");
    assert_eq!(ro_list["result"]["tools"].as_array().unwrap().len(), 4);

    // Opt-in schema exposes `ops` and `verifyLsp` on `fcg_edit_symbol`.
    let opts = McpServeOptions {
        explore_only: false,
        allow_edits: true,
        allow_analysis: false,
    };
    let rw_list = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &list_req,
    )
    .expect("rw");
    let edit_tool = rw_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "fcg_edit_symbol")
        .expect("fcg_edit_symbol present");
    let props = &edit_tool["inputSchema"]["properties"];
    assert!(props.get("ops").is_some(), "missing ops in schema");
    assert!(
        props.get("verifyLsp").is_some(),
        "missing verifyLsp in schema"
    );
    assert!(
        props.get("forceVerify").is_some(),
        "missing forceVerify in schema"
    );

    // Outcome depends on the machine: with no usable language server the gate errors and must leave
    // the disk untouched; with one (this temp dir has no Cargo project, so rust-analyzer may report
    // nothing) the gate runs and the edit applies. Either way gate and disk must agree.
    let broken_type_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "fcg_edit_symbol",
            "arguments": {
                "target": "src/lib.rs#alpha",
                "op": "replace",
                "body": "pub fn alpha() -> i32 {\n    \"not_an_int\"\n}",
                "verifyLsp": true,
                "apply": true
            }
        }
    });
    let resp = handle_request_with_options(
        &engine,
        &freshness,
        opts,
        &mut cache,
        &lsp_broker,
        &broken_type_req,
    )
    .expect("verifyLsp resp");
    let on_disk = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
    if resp.get("error").is_some() {
        assert!(
            on_disk.contains("    1\n"),
            "disk file must remain untouched when verifyLsp blocks"
        );
    } else {
        assert!(
            resp.to_string().contains("lsp_verify:"),
            "an applied edit must carry the gate report: {resp}"
        );
        assert!(
            on_disk.contains("not_an_int"),
            "applied edit must reach disk"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn verify_lsp_leaves_both_files_untouched_when_one_gets_no_answer() {
    use std::os::unix::fs::PermissionsExt;

    let dir = make_two_file_repo("silent_lsp");
    let engine = Engine::open(&dir).expect("open engine");
    engine.sync().expect("sync repo");

    let bin = dir.join("push-lsp");
    std::fs::write(
        &bin,
        include_str!("../../fcg-lsp/tests/fixtures/push_lsp.py"),
    )
    .expect("write mock");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod mock");
    let broker = fcg_lsp::LspBroker::new(fcg_lsp::LspBrokerConfig::default());
    broker
        .register_spec(fcg_lsp::ServerSpec {
            language: fcg_lsp::LspLanguage::Rust,
            server_name: "push-lsp".into(),
            candidates: vec![bin.to_string_lossy().into_owned()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["Cargo.toml".into()],
            install_hint: "mock".into(),
        })
        .expect("register mock");
    let lsp_broker = OnceLock::from(broker);

    let before = ["src/lib.rs", "src/extra.rs"]
        .map(|f| std::fs::read_to_string(dir.join(f)).expect("read before"));
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "fcg_edit_symbol",
            "arguments": {
                "apply": true,
                "verifyLsp": true,
                "ops": [
                    { "target": "src/lib.rs#alpha", "op": "replace",
                      "body": "pub fn alpha() -> i32 {\n    10\n}" },
                    { "target": "src/extra.rs#gamma", "op": "replace",
                      "body": "pub fn gamma() -> i32 {\n    // SILENT\n    3\n}" }
                ]
            }
        }
    });
    let opts = McpServeOptions {
        explore_only: false,
        allow_edits: true,
        allow_analysis: false,
    };
    let response = handle_request_with_options(
        &engine,
        &FreshnessState::default(),
        opts,
        &mut SliceSessionCache::new(),
        &lsp_broker,
        &request,
    )
    .expect("response");

    let message = response["error"]["message"].as_str().expect("blocked");
    assert!(message.contains("NOT ANALYZED"), "{message}");
    assert!(message.contains("src/extra.rs"), "{message}");
    let after = ["src/lib.rs", "src/extra.rs"]
        .map(|f| std::fs::read_to_string(dir.join(f)).expect("read after"));
    assert_eq!(before, after);

    let _ = std::fs::remove_dir_all(&dir);
}
