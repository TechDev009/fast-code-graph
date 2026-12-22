use std::collections::HashMap;
use std::fs;

use fcg_core::extract::extract_file;
use fcg_core::graph::{CodeGraph, CONF_RESOLVED, EDGE_FLAG_LSP_VERIFIED};
use fcg_core::sem_cas::{edges_key, EdgeOverlayMap, SemanticEdgeRecord, NS_LSP_EDGES};
use fcg_core::Engine;

#[test]
fn phase1_lsp_overlay_upgrades_heuristic_edge_and_prunes_false_targets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    let a_src = b"export class Alpha {\n  run() { return 1; }\n}\n";
    let b_src = b"export class Beta {\n  run() { return 2; }\n}\n";
    let caller_src = b"import { Alpha } from './alpha';\nimport { Beta } from './beta';\nexport function dispatch(x: any) {\n  return x.run();\n}\n";

    let parsed = vec![
        (
            "src/alpha.ts".to_owned(),
            extract_file("src/alpha.ts", a_src, true),
        ),
        (
            "src/beta.ts".to_owned(),
            extract_file("src/beta.ts", b_src, true),
        ),
        (
            "src/caller.ts".to_owned(),
            extract_file("src/caller.ts", caller_src, true),
        ),
    ];

    let mut overlays: EdgeOverlayMap = HashMap::new();
    overlays.insert(
        "src/caller.ts".to_owned(),
        vec![SemanticEdgeRecord {
            line: 4,
            callee: "run".to_owned(),
            target_rel_path: "src/beta.ts".to_owned(),
            target_line: 2,
            target_hash: [0; 32],
        }],
    );

    let graph = CodeGraph::build_with_overlay(root, &parsed, &overlays);
    let dispatch_sym = graph
        .lookup_symbols_by_name_ci("dispatch")
        .into_iter()
        .next()
        .expect("dispatch symbol");

    let run_edges: Vec<_> = graph
        .outgoing_edges(dispatch_sym.id)
        .filter(|e| graph.symbol(e.target).is_some_and(|s| s.name == "run"))
        .collect();

    assert_eq!(
        run_edges.len(),
        1,
        "overlay should prune ambiguous Alpha.run"
    );
    assert_eq!(run_edges[0].confidence, CONF_RESOLVED);
    assert_ne!(run_edges[0].flags & EDGE_FLAG_LSP_VERIFIED, 0);
    let target = graph.symbol(run_edges[0].target).expect("target");
    assert_eq!(graph.file_path(target.file_id), Some("src/beta.ts"));
}

#[test]
fn phase1_engine_persists_overlay_in_sem_cas_and_rebuilds_graph() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/alpha.ts"),
        "export class Alpha { run() { return 1; } }\n",
    )
    .expect("write alpha");
    fs::write(
        root.join("src/beta.ts"),
        "export class Beta { run() { return 2; } }\n",
    )
    .expect("write beta");
    fs::write(
        root.join("src/caller.ts"),
        "import { Alpha } from './alpha';\nimport { Beta } from './beta';\nexport function dispatch(x: any) {\n  return x.run();\n}\n",
    )
    .expect("write caller");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let sites = engine.heuristic_call_sites(None, 16).expect("sites");
    let site = sites
        .iter()
        .find(|s| s.file_path == "src/caller.ts" && s.callee_name == "run")
        .expect("heuristic call site");

    engine
        .sem_cas()
        .put(
            NS_LSP_EDGES,
            &edges_key(&site.file_path, &site.file_hash),
            &vec![SemanticEdgeRecord {
                line: site.line,
                callee: "run".to_owned(),
                target_rel_path: "src/beta.ts".to_owned(),
                target_line: 1,
                target_hash: engine.indexed_file_hashes().expect("hashes")["src/beta.ts"],
            }],
        )
        .expect("put sem cas");

    engine.force_rebuild_graph().expect("rebuild");

    // After enrichment, `run` at that call site is no longer heuristic.
    let remaining = engine.heuristic_call_sites(None, 16).expect("remaining");
    assert!(
        !remaining
            .iter()
            .any(|s| s.file_path == "src/caller.ts" && s.callee_name == "run"),
        "enriched call site should no longer be heuristic"
    );
}

#[test]
fn phase1_overlay_is_dropped_when_target_file_changes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/alpha.ts"),
        "export class Alpha { run() { return 1; } }\n",
    )
    .expect("write alpha");
    fs::write(
        root.join("src/beta.ts"),
        "export class Beta { run() { return 2; } }\n",
    )
    .expect("write beta");
    fs::write(
        root.join("src/caller.ts"),
        "import { Alpha } from './alpha';\nimport { Beta } from './beta';\nexport function dispatch(x: any) {\n  return x.run();\n}\n",
    )
    .expect("write caller");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");
    let site = engine
        .heuristic_call_sites(None, 16)
        .expect("sites")
        .into_iter()
        .find(|s| s.file_path == "src/caller.ts" && s.callee_name == "run")
        .expect("heuristic call site");
    engine
        .sem_cas()
        .put(
            NS_LSP_EDGES,
            &edges_key(&site.file_path, &site.file_hash),
            &vec![SemanticEdgeRecord {
                line: site.line,
                callee: "run".to_owned(),
                target_rel_path: "src/beta.ts".to_owned(),
                target_line: 1,
                target_hash: engine.indexed_file_hashes().expect("hashes")["src/beta.ts"],
            }],
        )
        .expect("put sem cas");
    engine.force_rebuild_graph().expect("rebuild");
    let still_heuristic = |e: &Engine| {
        e.heuristic_call_sites(None, 16)
            .expect("sites")
            .iter()
            .any(|s| s.file_path == "src/caller.ts" && s.callee_name == "run")
    };
    assert!(!still_heuristic(&engine), "fresh overlay should apply");

    // Shifting `Beta.run` makes the stored `target_line` stale; the overlay must not apply.
    fs::write(
        root.join("src/beta.ts"),
        "// moved\n\n\nexport class Beta { run() { return 3; } }\n",
    )
    .expect("rewrite beta");
    engine.sync().expect("resync");
    assert!(
        still_heuristic(&engine),
        "overlay with a stale target hash must be ignored"
    );
}

#[test]
fn phase3_audit_detects_taint_empty_catch_async_lock_and_lock_cycles() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir");

    fs::write(
        root.join("src/sink.ts"),
        "export function runCmd(cmd: string) {\n  return execSync(cmd);\n}\n",
    )
    .expect("write sink");
    fs::write(
        root.join("src/handler.ts"),
        "import { runCmd } from './sink';\nexport function handle(req: any) {\n  const input = req.query.cmd;\n  try {\n    eval(input);\n    runCmd(input);\n  } catch (e) {\n  }\n}\nexport function safe(req: any) {\n  const clean = sanitize(req.query.cmd);\n  eval(clean);\n}\n",
    )
    .expect("write handler");
    fs::write(
        root.join("src/locks.rs"),
        "async fn bad_async(mu: &Mutex<i32>) {\n    let _g = mu.lock();\n    do_io().await;\n}\nfn order_ab(a: &Mutex<i32>, b: &Mutex<i32>) {\n    let _ga = a.lock();\n    let _gb = b.lock();\n}\nfn order_ba(a: &Mutex<i32>, b: &Mutex<i32>) {\n    let _gb = b.lock();\n    let _ga = a.lock();\n}\n",
    )
    .expect("write locks");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let report = fcg_core::analyze::run_audit(&engine, &fcg_core::analyze::AuditOptions::default())
        .expect("audit");

    let ids: Vec<&str> = report.findings.iter().map(|f| f.rule_id.as_str()).collect();
    assert!(
        ids.contains(&"FCG-TAINT-001"),
        "missing intra taint: {ids:?}"
    );
    assert!(
        ids.contains(&"FCG-TAINT-002"),
        "missing cross-file taint: {ids:?}"
    );
    assert!(ids.contains(&"FCG-ERR-001"), "missing empty catch: {ids:?}");
    assert!(
        ids.contains(&"FCG-ASYNC-001"),
        "missing lock across await: {ids:?}"
    );
    assert!(
        ids.contains(&"FCG-CONC-001"),
        "missing lock order cycle: {ids:?}"
    );
    assert!(
        !report.findings.iter().any(|f| f.symbol == "safe"),
        "sanitized path must not trigger taint finding"
    );
}

#[test]
fn phase4_clones_detects_alpha_renamed_bug_variants() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir");

    fs::write(
        root.join("src/a.rs"),
        "pub fn clamp_user(user_id: i64, max_val: i64) -> i64 {\n    if user_id < 0 {\n        return 0;\n    }\n    if user_id > max_val {\n        return max_val;\n    }\n    user_id + 1\n}\n",
    )
    .expect("write a.rs");
    fs::write(
        root.join("src/b.rs"),
        "pub fn clamp_account(acct_id: i64, ceiling: i64) -> i64 {\n    if acct_id < 0 {\n        return 0;\n    }\n    if acct_id > ceiling {\n        return ceiling;\n    }\n    acct_id + 1\n}\n",
    )
    .expect("write b.rs");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let report = fcg_core::clones::find_ast_clones(
        &engine,
        &fcg_core::clones::ClonesOptions {
            min_nodes: 10,
            variant_of: Some("src/a.rs#clamp_user".to_owned()),
            ..Default::default()
        },
    )
    .expect("clones");

    assert_eq!(report.groups.len(), 1, "expected 1 variant clone group");
    assert_eq!(report.groups[0].members.len(), 2);
    let syms: Vec<&str> = report.groups[0]
        .members
        .iter()
        .map(|m| m.symbol.as_str())
        .collect();
    assert!(syms.contains(&"clamp_user"));
    assert!(syms.contains(&"clamp_account"));
}

#[test]
fn phase5_struct_query_matches_metavars_and_applies_syntax_gated_rewrite() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/db.ts"),
        "export function run(pool: any, sql: string) {\n  return pool.query(sql);\n}\n",
    )
    .expect("write db.ts");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let report = fcg_core::struct_query::run_struct_query(
        &engine,
        &fcg_core::struct_query::QueryOptions {
            pattern: "$OBJ.query($SQL)".to_owned(),
            path_prefix: None,
            include_tests: false,
            limit: 20,
        },
    )
    .expect("query");

    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.hits[0].matched_text, "pool.query(sql)");

    // Syntax-broken rewrite must be rejected before touching disk.
    let bad = fcg_core::struct_query::apply_query_rewrite(
        &engine,
        &report.hits,
        "$OBJ.safeQuery(((($SQL",
        true,
    );
    assert!(bad.is_err(), "syntax gate must reject malformed rewrite");

    // Valid rewrite succeeds atomically.
    let ok = fcg_core::struct_query::apply_query_rewrite(
        &engine,
        &report.hits,
        "$OBJ.safeQuery($SQL)",
        true,
    )
    .expect("apply rewrite");
    assert_eq!(ok.len(), 1);
    assert!(ok[0].applied);
    let updated = fs::read_to_string(root.join("src/db.ts")).expect("read updated");
    assert!(updated.contains("pool.safeQuery(sql)"));
}

#[test]
fn route_shared_by_several_methods_links_at_heuristic_confidence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("web")).expect("mkdir web");
    fs::create_dir_all(root.join("api")).expect("mkdir api");
    fs::write(
        root.join("web/client.ts"),
        "export async function loadUser(id: string) {\n  return fetch(`/api/users/${id}`);\n}\n",
    )
    .expect("write client.ts");
    fs::write(
        root.join("api/users.py"),
        "@app.get('/api/users/{user_id}')\ndef get_user(user_id: str):\n    return {}\n\n@app.delete('/api/users/{user_id}')\ndef delete_user(user_id: str):\n    return {}\n",
    )
    .expect("write users.py");
    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");
    let export = engine
        .export_graph(Some("loadUser"), 1, 100)
        .expect("export");
    let client = export
        .nodes
        .iter()
        .find(|n| n.name == "loadUser")
        .expect("loadUser node");
    let out: Vec<_> = export
        .edges
        .iter()
        .filter(|e| e.source == client.id)
        .collect();
    assert!(
        out.len() >= 2,
        "one link per method route expected: {out:?}"
    );
    assert!(
        out.iter()
            .all(|e| e.confidence == fcg_core::graph::CONF_HEURISTIC),
        "two methods share the path, so the links must not claim a resolved target: {out:?}"
    );
}

#[test]
fn phase_a_framework_wiring_links_parameterized_http_routes_and_polyglot_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("web")).expect("mkdir web");
    fs::create_dir_all(root.join("api")).expect("mkdir api");
    fs::create_dir_all(root.join("worker")).expect("mkdir worker");

    fs::write(
        root.join("web/client.ts"),
        "export async function loadUser(id: string) {\n  return fetch(`/api/users/${id}`);\n}\n",
    )
    .expect("write client.ts");
    fs::write(
        root.join("api/users.py"),
        "@app.get('/api/users/{user_id}')\ndef get_user(user_id: str):\n    bus.publish('order.created', user_id)\n    return {'id': user_id}\n",
    )
    .expect("write users.py");
    fs::write(
        root.join("worker/events.go"),
        "package worker\n\nfunc HandleOrderCreated(id string) {}\n\nfunc Register(bus Bus) {\n\tbus.Subscribe(\"order.created\", HandleOrderCreated)\n}\n",
    )
    .expect("write events.go");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1. Cross-language parameterized HTTP route: TS fetch(`/api/users/${id}`) -> Python FastAPI get_user
    let (user_callers, _) = engine
        .impact(
            "get_user",
            fcg_core::graph::ImpactDirection::Callers,
            2,
            false,
        )
        .expect("impact get_user");
    assert!(
        user_callers.iter().any(|h| h.symbol == "loadUser"),
        "expected TS loadUser to impact Python get_user via normalized route; got: {user_callers:?}"
    );

    // 2. Polyglot event bus: Python bus.publish("order.created") -> Go bus.Subscribe("order.created", HandleOrderCreated)
    let (event_callers, _) = engine
        .impact(
            "HandleOrderCreated",
            fcg_core::graph::ImpactDirection::Callers,
            2,
            false,
        )
        .expect("impact HandleOrderCreated");
    assert!(
        event_callers.iter().any(|h| h.symbol == "get_user"),
        "expected Python get_user to impact Go HandleOrderCreated via event:order.created; got: {event_callers:?}"
    );
}

#[test]
fn phase4_security_rules_detect_real_issues_and_skip_safe_patterns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    fs::create_dir_all(root.join("fixtures")).expect("mkdir fixtures");

    // Build synthetic secret strings dynamically so git/GitHub secret scanners stay quiet.
    let aws_key = ["AK", "IA", "1234567890ABCDEF"].concat();
    let pem_hdr = ["-----BEG", "IN RSA PRIVATE KEY-----"].concat();
    let bearer_val = ["Bea", "rer ", "tok_9f8e7d6c5b4a3210abcdef12"].concat();

    fs::write(
        root.join("src/bad.ts"),
        format!(
            "import fs from 'fs';\nconst k = '{aws_key}';\nconst auth = '{bearer_val}';\nexport function handler(req: any, db: any) {{\n  const p = req.query.file;\n  fs.readFileSync(p);\n  const q = `SELECT * FROM users WHERE id = ${{req.query.id}}`;\n  return db.query(q);\n}}\n"
        ),
    )
    .expect("write bad.ts");

    fs::write(
        root.join("src/safe.ts"),
        "import fs from 'fs';\nconst placeholder = 'AKIAIOSFODNN7EXAMPLE';\nexport function safeHandler(req: any, db: any) {\n  const p = resolve_contained(req.query.file);\n  fs.readFileSync(p);\n  const q = 'SELECT * FROM users WHERE id = ?';\n  return db.query(q, [req.query.id]);\n}\n",
    )
    .expect("write safe.ts");

    fs::write(
        root.join("src/key.rs"),
        format!("pub fn bad_sql(db: &Db, id: &str) {{\n  let q = format!(\"SELECT * FROM t WHERE id = {{id}}\");\n  db.execute(&q);\n}}\nconst _K: &str = \"{pem_hdr}\";\n"),
    )
    .expect("write key.rs");

    fs::write(
        root.join("fixtures/sample.ts"),
        format!("export const mockKey = '{aws_key}';\n"),
    )
    .expect("write fixture");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");
    let report = fcg_core::analyze::run_audit(
        &engine,
        &fcg_core::analyze::AuditOptions {
            path_prefix: None,
            include_tests: false,
            limit: 100,
        },
    )
    .expect("audit");

    let has = |rule: &str, file: &str| {
        report
            .findings
            .iter()
            .any(|f| f.rule_id == rule && f.file_path == file)
    };

    // Positive detections.
    assert!(has("FCG-SEC-001", "src/bad.ts"), "{:?}", report.findings);
    assert!(has("FCG-SEC-001", "src/key.rs"), "{:?}", report.findings);
    assert!(has("FCG-TAINT-003", "src/bad.ts"), "{:?}", report.findings);
    assert!(has("FCG-SQL-001", "src/bad.ts"), "{:?}", report.findings);
    assert!(has("FCG-SQL-001", "src/key.rs"), "{:?}", report.findings);

    // Negative cases: sanitized handler and fixtures must stay silent.
    assert!(
        !report.findings.iter().any(|f| f.file_path == "src/safe.ts"),
        "safe.ts triggered false positive: {:?}",
        report.findings
    );
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.file_path == "fixtures/sample.ts"),
        "fixture triggered false positive: {:?}",
        report.findings
    );

    // UTF-8 boundary + closed-quote comment regressions (must not panic or false-positive).
    // 4 + 15 = 19 ASCII bytes followed by 2-byte `é`: byte offset pos+20 lands mid-codepoint.
    let utf8_aws = format!(
        "const x = \"{}é\";\n",
        ["AK", "IA", "1234567890ABCDE"].concat()
    );
    let utf8_res = fcg_core::analyze::analyze_file_bytes(
        "src/utf8.ts",
        fcg_core::ir::Lang::TypeScript,
        utf8_aws.as_bytes(),
    );
    assert!(utf8_res.findings.is_empty(), "{:?}", utf8_res.findings);

    let comment_bearer = format!("const ok = \"yes\"; // {}\n", bearer_val);
    let comment_res = fcg_core::analyze::analyze_file_bytes(
        "src/comment.ts",
        fcg_core::ir::Lang::TypeScript,
        comment_bearer.as_bytes(),
    );
    assert!(
        comment_res.findings.is_empty(),
        "inline comment bearer must not trigger: {:?}",
        comment_res.findings
    );
}
