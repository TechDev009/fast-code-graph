use std::fs;
use std::path::Path;
use std::process::Command;

use fcg_core::graph::ImpactDirection;
use fcg_core::review::format_review_markdown;
use fcg_core::workspace::WorkspaceEngine;
use fcg_core::{Engine, FindKind};
use tempfile::tempdir;

fn write_file(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

#[test]
fn feature4_conceptual_synonyms_builtin_and_custom() {
    let dir = tempdir().unwrap();
    write_file(
        dir.path(),
        ".fcg.toml",
        r#"
[search]
enable_synonyms = true

[search.synonyms]
"order pipeline" = ["fulfillment_engine"]
"#,
    );
    write_file(
        dir.path(),
        "src/limiter.ts",
        r#"
export function throttleRequests(clientId: string): boolean {
    return clientId.length > 0;
}
export function fulfillmentEngine(orderId: string): string {
    return orderId;
}
"#,
    );

    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();

    // Built-in synonym: "rate limit" -> "throttle"
    let hits = engine.find("rate limit", FindKind::All, None).unwrap();
    assert!(
        hits.iter().any(|h| h.label.contains("throttleRequests")),
        "expected synonym hit for throttleRequests, got: {hits:?}"
    );

    // Custom multi-word synonym: "order pipeline" -> "fulfillment_engine"
    let custom_hits = engine.find("order pipeline", FindKind::All, None).unwrap();
    assert!(
        custom_hits
            .iter()
            .any(|h| h.label.contains("fulfillmentEngine")),
        "expected custom synonym hit for fulfillmentEngine, got: {custom_hits:?}"
    );
}

#[test]
fn feature3_health_dead_cycles_and_boundaries() {
    let dir = tempdir().unwrap();
    write_file(
        dir.path(),
        ".fcg.toml",
        r#"
[[boundaries]]
name = "ui-no-db"
from = ["src/ui/**"]
deny = ["src/db/**"]
allow = ["src/db/types.ts"]
"#,
    );

    // Circular import chain: a -> b -> c -> a
    write_file(
        dir.path(),
        "src/cycle/a.ts",
        r#"
import { fnB } from './b';
export function fnA() { return fnB(); }
"#,
    );
    write_file(
        dir.path(),
        "src/cycle/b.ts",
        r#"
import { fnC } from './c';
export function fnB() { return fnC(); }
"#,
    );
    write_file(
        dir.path(),
        "src/cycle/c.ts",
        r#"
import { fnA } from './a';
export function fnC() { return fnA(); }
"#,
    );

    // Dead symbol vs live symbol
    write_file(
        dir.path(),
        "src/dead.ts",
        r#"
export function unusedLegacyHelper(): number { return 42; }
export function main() { return 0; }
"#,
    );

    // Boundary violation (ui -> db/client.ts denied, ui -> db/types.ts allowed)
    write_file(
        dir.path(),
        "src/db/types.ts",
        "export interface UserRow { id: string; }\n",
    );
    write_file(
        dir.path(),
        "src/db/client.ts",
        "export function queryUsers() { return []; }\n",
    );
    write_file(
        dir.path(),
        "src/ui/page.ts",
        r#"
import type { UserRow } from '../db/types';
import { queryUsers } from '../db/client';
export function renderPage(): UserRow[] { return queryUsers(); }
"#,
    );

    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();

    // 1. Dead code
    let dead = engine.dead(&[], false, 50).unwrap();
    assert!(
        dead.symbols.iter().any(|s| s.name == "unusedLegacyHelper"),
        "expected unusedLegacyHelper to be reported as dead, got: {:?}",
        dead.symbols
    );
    assert!(
        !dead.symbols.iter().any(|s| s.name == "main"),
        "entrypoint `main` should not be reported as dead"
    );
    assert!(
        !dead.symbols.iter().any(|s| s.name == "queryUsers"),
        "called function `queryUsers` should not be reported as dead"
    );

    // 2. Cycles
    let cycles = engine.cycles(20).unwrap();
    assert!(
        cycles.total_cycles >= 1,
        "expected at least 1 circular import cycle, got: {cycles:?}"
    );
    assert!(
        cycles.cycles[0].files.len() >= 3,
        "expected 3-node cycle chain, got: {:?}",
        cycles.cycles[0].files
    );

    // 3. Boundaries
    let bounds = engine.boundaries().unwrap();
    assert_eq!(bounds.rules_checked, 1);
    assert!(
        bounds
            .violations
            .iter()
            .any(|v| v.from_file == "src/ui/page.ts" && v.to_file == "src/db/client.ts"),
        "expected ui -> db/client.ts violation, got: {:?}",
        bounds.violations
    );
    assert!(
        !bounds
            .violations
            .iter()
            .any(|v| v.to_file == "src/db/types.ts"),
        "allowed db/types.ts should not be flagged"
    );
}

#[test]
fn feature2_pr_review_and_git_ref_security() {
    let dir = tempdir().unwrap();
    let run_git = |args: &[&str]| {
        let st = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };

    run_git(&["init", "-b", "main"]);
    write_file(
        dir.path(),
        "src/core.ts",
        r#"
export function computePrice(n: number): number { return n * 2; }
export function untestedHelper(n: number): number { return n + 1; }
"#,
    );
    write_file(
        dir.path(),
        "src/app.ts",
        r#"
import { computePrice } from './core';
export function checkout(n: number): number { return computePrice(n); }
"#,
    );
    write_file(
        dir.path(),
        "tests/core.test.ts",
        r#"
import { computePrice } from '../src/core';
export function testComputePrice() { return computePrice(5); }
"#,
    );
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    // Modify src/core.ts in a second commit
    write_file(
        dir.path(),
        "src/core.ts",
        r#"
export function computePrice(n: number): number { return n * 3; }
export function untestedHelper(n: number): number { return n + 2; }
"#,
    );
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "update pricing"]);

    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();

    // Valid commit range `git:HEAD~1..HEAD`
    let rev = engine.review("git:HEAD~1..HEAD", 3).unwrap();
    assert_eq!(rev.changed_files, vec!["src/core.ts".to_string()]);
    assert_eq!(rev.affected_tests, vec!["tests/core.test.ts".to_string()]);
    let untested: Vec<&str> = rev
        .untested_changed
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(untested, vec!["untestedHelper"]);
    assert!(
        rev.changed_exports.iter().any(|s| s.name == "computePrice"),
        "expected computePrice in changed_exports"
    );
    assert!(
        rev.impacted_files_count >= 1,
        "expected src/app.ts in blast radius, got: {rev:?}"
    );
    assert!(
        rev.affected_tests.iter().any(|t| t == "tests/core.test.ts"),
        "expected tests/core.test.ts in affected_tests, got: {:?}",
        rev.affected_tests
    );
    assert!(
        rev.untested_changed
            .iter()
            .any(|s| s.name == "untestedHelper"),
        "expected untestedHelper in untested_changed, got: {:?}",
        rev.untested_changed
    );

    let md = format_review_markdown(&rev);
    assert!(md.contains("## FCG PR Risk Briefing"));
    assert!(md.contains("tests/core.test.ts"));

    // Security: unsafe git refs must be rejected
    for bad in [
        "--exec=sh",
        "HEAD....HEAD~1",
        "main..--option",
        "../escape",
        "HEAD..HEAD~1..HEAD~2",
        ".hidden",
        "branch/",
    ] {
        assert!(
            engine.review(bad, 2).is_err(),
            "unsafe git ref `{bad}` should be rejected"
        );
    }
}

#[test]
fn feature1_workspace_multi_repo_bridging_and_validation() {
    let dir = tempdir().unwrap();
    let api_dir = dir.path().join("orders-api");
    let web_dir = dir.path().join("web-app");

    write_file(
        &api_dir,
        "src/routes.ts",
        r#"
export function listOrders() { return []; }
app.get('/api/orders', listOrders);
"#,
    );
    write_file(
        &api_dir,
        "tests/orders.test.ts",
        r#"
import { listOrders } from '../src/routes';
export function testOrders() { return listOrders(); }
"#,
    );
    write_file(
        &web_dir,
        "src/client.ts",
        r#"
export async function fetchOrders() {
    return fetch('/api/orders');
}
"#,
    );

    let ws_file = dir.path().join("fcg.workspace.toml");
    fs::write(
        &ws_file,
        r#"
[[repos]]
name = "orders-api"
path = "orders-api"

[[repos]]
name = "web-app"
path = "web-app"
"#,
    )
    .unwrap();

    let ws = WorkspaceEngine::open_from_file(&ws_file).unwrap();
    let sync = ws.sync().unwrap();
    assert_eq!(sync.repos.len(), 2);

    let st = ws.status().unwrap();
    assert!(
        st.bridges.iter().any(|b| b.contract == "/api/orders"),
        "expected cross-repo /api/orders bridge, got: {:?}",
        st.bridges
    );

    let hits = ws.find("fetchOrders", FindKind::All, None, 10).unwrap();
    assert!(hits.iter().any(|h| h.repo == "web-app"));

    let imp = ws
        .impact("orders-api:listOrders", ImpactDirection::Callers, 3, false)
        .unwrap();
    assert!(
        imp.crossed_bridges.iter().any(|b| b == "/api/orders"),
        "expected impact to cross /api/orders bridge, got: {imp:?}"
    );
    assert!(
        imp.hits.iter().any(|h| h.repo == "web-app"),
        "expected downstream hit in web-app, got: {:?}",
        imp.hits
    );

    // Security: invalid repo name containing `:` must be rejected
    let bad_ws = dir.path().join("bad.workspace.toml");
    fs::write(
        &bad_ws,
        r#"
[[repos]]
name = "bad:name"
path = "orders-api"
"#,
    )
    .unwrap();
    assert!(WorkspaceEngine::open_from_file(&bad_ws).is_err());
}

#[test]
fn feature5_refs_field_read_write_decl_and_ignore_safety() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    fs::write(dir.path().join(".fcgignore"), "ignored.ts\n").expect("gitignore");
    fs::create_dir_all(dir.path().join("src")).expect("src");
    fs::write(
        dir.path().join("src/serve.ts"),
        r#"export class Source {
  readonly asyncScope?: string;
}
// source.asyncScope = "comment";
const note = "source.asyncScope = string";
export function handleRequest(source: Source) {
  source.asyncScope = "active";
  if (source?.asyncScope === "active") {
    return source.asyncScope;
  }
  delete source.asyncScope;
}
"#,
    )
    .expect("serve.ts");
    fs::write(
        dir.path().join("ignored.ts"),
        "source.asyncScope = 'secret_ignored';\n",
    )
    .expect("ignored.ts");

    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let all = engine
        .references(
            "source.asyncScope",
            None,
            fcg_core::refs::RefAccessFilter::All,
            50,
        )
        .expect("refs all");
    assert_eq!(all.writes, 2, "expected 2 writes, got: {:?}", all.hits);
    assert_eq!(all.reads, 2, "expected 2 reads, got: {:?}", all.hits);
    assert!(
        all.hits.iter().all(|h| h.path == "src/serve.ts"),
        "ignored.ts must never leak into refs"
    );
    assert!(
        all.hits
            .iter()
            .any(|h| h.enclosing.as_deref() == Some("handleRequest")),
        "expected enclosing symbol handleRequest, got: {:?}",
        all.hits
    );

    let writes_only = engine
        .references(
            "source.asyncScope",
            None,
            fcg_core::refs::RefAccessFilter::Write,
            1,
        )
        .expect("refs write");
    assert_eq!(writes_only.hits.len(), 1);
    assert_eq!(
        writes_only.hits[0].access,
        fcg_core::refs::RefAccessKind::Write
    );

    let formatted = fcg_core::refs::format_references(&all, 800);
    assert!(
        formatted.contains("## src/serve.ts"),
        "formatted={formatted}"
    );
    assert!(formatted.contains("[write]"), "formatted={formatted}");
    assert!(formatted.contains("[read]"), "formatted={formatted}");
}

#[test]
fn feature6_compact_find_limit_and_exact() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    fs::create_dir_all(dir.path().join("src")).expect("src");
    fs::write(
        dir.path().join("src/auth.ts"),
        r#"export function verifyToken() { return true; }
export function verifyTokenStrict() { return true; }
export function verifyTokenLegacy() { return false; }
"#,
    )
    .expect("auth.ts");

    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    // Exact match skips prefix/substring siblings and BM25/synonyms
    let exact_hits = engine
        .find_with_options(
            "verifyToken",
            FindKind::Symbol,
            None,
            fcg_core::FindOptions {
                exact: true,
                limit: None,
            },
        )
        .expect("exact find");
    assert_eq!(
        exact_hits.len(),
        1,
        "expected only exact match: {exact_hits:?}"
    );
    assert!(exact_hits[0].label.contains("verifyToken("));

    // Limit caps fuzzy hits
    let limited = engine
        .find_with_options(
            "verify",
            FindKind::Symbol,
            None,
            fcg_core::FindOptions {
                exact: false,
                limit: Some(2),
            },
        )
        .expect("limited find");
    assert_eq!(limited.len(), 2, "expected limit=2, got: {limited:?}");

    // Compact format groups by file header and drops float score column
    let compact = engine.format_find_with_options("verify", &limited, 600, true);
    assert!(compact.contains("## src/auth.ts"), "compact={compact}");
    assert!(!compact.contains("0.98 |"), "compact={compact}");
    assert!(!compact.contains("1.00 |"), "compact={compact}");
}

#[test]
fn feature7_conflicts_ours_base_theirs_and_path_confinement() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    fs::create_dir_all(dir.path().join("src")).expect("src");
    fs::write(
        dir.path().join("src/serve.ts"),
        r#"export function startServer() {
  const host = "127.0.0.1";
<<<<<<< HEAD
  const port = 3000;
=======
  const port = 8080;
>>>>>>> origin/main
  const ok = true;
<<<<<<< HEAD
  const mode = "fast";
||||||| base
  const mode = "default";
=======
  const mode = "safe";
>>>>>>> origin/main
  return { host, port, ok, mode };
}
"#,
    )
    .expect("serve.ts");

    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let report = engine
        .conflicts(&["src/serve.ts".to_owned(), "../outside.ts".to_owned()], 1)
        .expect("conflicts");
    assert_eq!(report.total_files, 1);
    assert_eq!(report.total_hunks, 2);
    let hunks = &report.files[0].hunks;
    assert_eq!(hunks[0].ours, vec!["  const port = 3000;"]);
    assert_eq!(hunks[0].theirs, vec!["  const port = 8080;"]);
    assert_eq!(
        hunks[1].base,
        Some(vec!["  const mode = \"default\";".to_owned()])
    );
    assert_eq!(hunks[1].theirs, vec!["  const mode = \"safe\";"]);

    let formatted = fcg_core::conflicts::format_conflicts(&report, 1000);
    assert!(formatted.contains("<<<<<<< OURS (HEAD)"));
    assert!(formatted.contains("||||||| BASE (base)"));
    assert!(formatted.contains("======= THEIRS (origin/main)"));
}

#[test]
fn feature8_diff_hunks_dedent_and_file_grouped_outline() {
    let dir = tempdir().unwrap();
    let run_git = |args: &[&str]| {
        let st = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };

    run_git(&["init", "-b", "main"]);
    write_file(
        dir.path(),
        "src/math.ts",
        r#"export function computeSum(a: number, b: number): number {
        const x = a + b;


        return x;
}
export function computeDiff(a: number, b: number): number {
        return a - b;
}
"#,
    );
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    // Working-tree edit inside computeSum
    write_file(
        dir.path(),
        "src/math.ts",
        r#"export function computeSum(a: number, b: number): number {
        const x = a + b + 1;


        return x;
}
export function computeDiff(a: number, b: number): number {
        return a - b;
}
"#,
    );

    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();

    // 1. Diff-hunk slicing returns only changed hunks annotated with enclosing symbol
    let diff = engine
        .diff_hunks(None, &["src/math.ts".to_owned()], 1)
        .unwrap();
    assert_eq!(diff.total_files, 1);
    assert_eq!(diff.total_hunks, 1);
    assert_eq!(diff.files[0].path, "src/math.ts");
    assert_eq!(
        diff.files[0].hunks[0].enclosing.as_deref(),
        Some("computeSum")
    );
    let diff_txt = fcg_core::diff_slice::format_diff_hunks(&diff, 800);
    assert!(diff_txt.contains("## src/math.ts"), "diff_txt={diff_txt}");
    assert!(diff_txt.contains("[in computeSum]"), "diff_txt={diff_txt}");
    assert!(
        diff_txt.contains("+        const x = a + b + 1;"),
        "diff_txt={diff_txt}"
    );

    // 2. File-grouped outline emits ## <path> header instead of repeating path per symbol
    let outline = engine.outline(&["src/math.ts".to_owned()], 1).unwrap();
    let outline_txt = engine.format_outline(&outline, 800);
    assert!(
        outline_txt.contains("## src/math.ts"),
        "outline_txt={outline_txt}"
    );
    assert_eq!(
        outline_txt.matches("src/math.ts").count(),
        1,
        "outline_txt={outline_txt}"
    );

    // 3. Slice dedent & blank-line collapse strips common indent and collapses 2+ blank lines
    let dedented = fcg_core::dedent_and_collapse_slice(
        "   2 |         const x = 1;
   3 | 
   4 | 
   5 |         return x;
",
    );
    assert!(
        dedented.contains("   2 | const x = 1;"),
        "dedented={dedented}"
    );
    assert!(dedented.contains("   5 | return x;"), "dedented={dedented}");
    assert_eq!(
        dedented.lines().count(),
        3,
        "expected 1 collapsed blank line: {dedented}"
    );
}
