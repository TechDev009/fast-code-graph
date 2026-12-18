use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;

use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FindKind};
use tempfile::TempDir;

fn git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .status()
        .expect("failed to invoke git");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn linked_worktree_reuses_shared_cas_at_100_percent() {
    let tmp = TempDir::new().expect("tempdir");
    let main_repo = tmp.path().join("main");
    let wt_repo = tmp.path().join("wt-feature");
    fs::create_dir_all(&main_repo).expect("mkdir main");

    git(&main_repo, &["init", "-b", "main"]);
    git(&main_repo, &["config", "user.email", "test@fcg.local"]);
    git(&main_repo, &["config", "user.name", "FCG Test"]);
    git(&main_repo, &["config", "core.autocrlf", "false"]);

    fs::create_dir_all(main_repo.join("src")).expect("mkdir src");
    fs::write(
        main_repo.join("src/index.ts"),
        "export const answer = 42;\n",
    )
    .expect("write ts");
    fs::write(main_repo.join("README.md"), "# Demo Repo\n").expect("write md");
    fs::write(main_repo.join("config.toml"), "[app]\nname = \"demo\"\n").expect("write toml");
    // Binary file with NUL bytes should be skipped cleanly.
    fs::write(
        main_repo.join("logo.bin"),
        b"\x89PNG\r\n\x1a\n\x00\x00\x00IHDR",
    )
    .expect("write bin");

    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-m", "initial"]);
    git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feature",
            wt_repo.to_str().unwrap(),
        ],
    );

    let main_engine = Engine::open(&main_repo).expect("open main");
    let main_stats = main_engine.sync().expect("sync main");
    assert_eq!(main_stats.files_indexed, 3);
    assert_eq!(main_stats.cas_misses, 3);
    assert_eq!(main_stats.cas_hits, 0);
    assert_eq!(main_stats.skipped_binary, 1);

    let wt_engine = Engine::open(&wt_repo).expect("open worktree");
    assert_eq!(main_engine.paths().cas_dir, wt_engine.paths().cas_dir);
    assert_ne!(
        main_engine.paths().worktree_id,
        wt_engine.paths().worktree_id
    );

    let wt_stats = wt_engine.sync().expect("sync worktree");
    assert_eq!(wt_stats.files_indexed, 3);
    assert_eq!(
        wt_stats.cas_hits, 3,
        "expected 100% CAS hit rate in linked worktree"
    );
    assert_eq!(wt_stats.cas_misses, 0);

    // Second sync on unchanged worktree should reuse stat cache without hashing.
    let warm_stats = wt_engine.sync().expect("warm sync");
    assert_eq!(warm_stats.files_unchanged_stat, 3);
    assert_eq!(warm_stats.files_hashed, 0);
}

#[test]
fn multi_agent_concurrent_worktrees_on_different_branches_stay_isolated() {
    let tmp = TempDir::new().expect("tempdir");
    let main_repo = tmp.path().join("main");
    let wt_a = tmp.path().join("wt-alpha");
    let wt_b = tmp.path().join("wt-beta");
    fs::create_dir_all(&main_repo).expect("mkdir main");

    git(&main_repo, &["init", "-b", "main"]);
    git(&main_repo, &["config", "user.email", "test@fcg.local"]);
    git(&main_repo, &["config", "user.name", "FCG Test"]);
    git(&main_repo, &["config", "core.autocrlf", "false"]);

    fs::create_dir_all(main_repo.join("src")).expect("mkdir src");
    fs::write(
        main_repo.join("src/shared.ts"),
        "export function sharedFn() { return 1; }\n",
    )
    .expect("write shared");
    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-m", "base"]);

    git(
        &main_repo,
        &["worktree", "add", "-b", "alpha", wt_a.to_str().unwrap()],
    );
    git(
        &main_repo,
        &["worktree", "add", "-b", "beta", wt_b.to_str().unwrap()],
    );

    // Branch alpha adds alphaOnly; branch beta adds betaOnly (neither exists in the other).
    fs::write(
        wt_a.join("src/alpha.ts"),
        "import { sharedFn } from './shared.ts';\nexport function alphaOnly() { return sharedFn(); }\n",
    )
    .expect("write alpha");
    fs::write(
        wt_b.join("src/beta.ts"),
        "import { sharedFn } from './shared.ts';\nexport function betaOnly() { return sharedFn(); }\n",
    )
    .expect("write beta");

    // Simulate 2 agents simultaneously opening, syncing, and querying both worktrees.
    let h_a = thread::spawn(move || {
        let eng = Engine::open(&wt_a).expect("open alpha");
        eng.sync().expect("sync alpha");
        let alpha_hits = eng
            .find("alphaOnly", FindKind::All, None)
            .expect("find alpha");
        assert!(alpha_hits.iter().any(|h| h.path == "src/alpha.ts"));
        let beta_hits = eng
            .find("betaOnly", FindKind::All, None)
            .expect("find beta in alpha");
        assert!(beta_hits.is_empty(), "worktree alpha must not see betaOnly");
        let (imp, _) = eng
            .impact("sharedFn", ImpactDirection::Callers, 2, false)
            .expect("impact alpha");
        assert!(imp.iter().any(|h| h.symbol == "alphaOnly"));
        assert!(!imp.iter().any(|h| h.symbol == "betaOnly"));
    });

    let h_b = thread::spawn(move || {
        let eng = Engine::open(&wt_b).expect("open beta");
        eng.sync().expect("sync beta");
        let beta_hits = eng
            .find("betaOnly", FindKind::All, None)
            .expect("find beta");
        assert!(beta_hits.iter().any(|h| h.path == "src/beta.ts"));
        let alpha_hits = eng
            .find("alphaOnly", FindKind::All, None)
            .expect("find alpha in beta");
        assert!(
            alpha_hits.is_empty(),
            "worktree beta must not see alphaOnly"
        );
        let (imp, _) = eng
            .impact("sharedFn", ImpactDirection::Callers, 2, false)
            .expect("impact beta");
        assert!(imp.iter().any(|h| h.symbol == "betaOnly"));
        assert!(!imp.iter().any(|h| h.symbol == "alphaOnly"));
    });

    h_a.join().expect("agent A panicked");
    h_b.join().expect("agent B panicked");
}

#[test]
fn security_blocks_path_traversal_gitignored_secrets_and_git_flag_injection() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    git(root, &["init", "-b", "main"]);
    fs::write(root.join(".gitignore"), "secret.env\n").expect("gitignore");
    fs::write(root.join("secret.env"), "DB_PASSWORD=supersecret\n").expect("secret");
    fs::write(root.join("app.ts"), "export const ok = 1;\n").expect("app");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1. Slice must block absolute paths, parent traversal, and gitignored files.
    let slices = engine
        .slice(
            &[
                "/etc/passwd:1-5".to_owned(),
                "../secret.env:1-5".to_owned(),
                "secret.env:1-5".to_owned(),
                "app.ts:1-1".to_owned(),
            ],
            0,
        )
        .expect("slice");
    assert_eq!(slices.len(), 1);
    assert_eq!(slices[0].path, "app.ts");

    fs::write(root.join(".gitignore"), "secret.env\napp.ts\n").unwrap();
    let cached = engine.with_no_sync(true);
    assert!(cached.slice(&["app.ts:1".into()], 0).unwrap().is_empty());

    // 2. Impact must reject git flag injection (refs starting with `-`).
    let err = cached.impact("git:--output=/tmp/pwn", ImpactDirection::Callers, 2, false);
    assert!(err.is_err(), "expected unsafe git ref to be rejected");
}

#[test]
fn toml_rules_support_global_exclude_and_force_include() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    git(root, &["init", "-b", "main"]);
    fs::write(root.join(".gitignore"), "generated/\nsecret.env\n").expect("write gitignore");
    fs::write(
        root.join(".fcg.toml"),
        r#"
[exclude]
global_exclude = ["**/ignored_by_fcg/**"]

[include]
force_include = ["generated/types.d.ts"]
"#,
    )
    .expect("write .fcg.toml");

    fs::create_dir_all(root.join("generated")).expect("mkdir generated");
    fs::create_dir_all(root.join("ignored_by_fcg")).expect("mkdir ignored");
    fs::write(
        root.join("generated/types.d.ts"),
        "export type Id = string;\n",
    )
    .expect("write dts");
    fs::write(root.join("secret.env"), "API_KEY=123\n").expect("write env");
    fs::write(root.join("ignored_by_fcg/a.ts"), "export const x = 1;\n").expect("write ignored");
    fs::write(root.join("app.ts"), "export const app = true;\n").expect("write app");

    let engine = Engine::open(root).expect("open");
    let stats = engine.sync().expect("sync");
    assert_eq!(stats.files_indexed, 2);
    assert_eq!(
        engine
            .slice(&["generated/types.d.ts:1".into()], 0)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn slice_clamps_huge_context_lines_to_preserve_requested_span() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let mut src = String::new();
    for i in 1..=200 {
        src.push_str(&format!("export const line_{i} = {i};\n"));
    }
    fs::write(root.join("big.ts"), src).expect("write big.ts");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let slices = engine
        .slice(&["big.ts:150-152".to_owned()], 1_000_000)
        .expect("slice");
    assert_eq!(slices.len(), 1);
    assert_eq!(slices[0].line_start, 100);
    assert_eq!(slices[0].line_end, 200);
}

#[test]
fn phase1_cross_worktree_overlap_detects_semantic_caller_and_blocks_secret_leak() {
    let tmp = TempDir::new().expect("tempdir");
    let main_repo = tmp.path().join("main");
    let wt_b = tmp.path().join("wt-agent-b");
    fs::create_dir_all(main_repo.join("src")).expect("mkdir src");

    git(&main_repo, &["init", "-b", "main"]);
    git(&main_repo, &["config", "user.email", "test@fcg.local"]);
    git(&main_repo, &["config", "user.name", "FCG Test"]);
    git(&main_repo, &["config", "core.autocrlf", "false"]);

    fs::write(main_repo.join(".gitignore"), "peer_secret.env\n").expect("gitignore");
    fs::write(
        main_repo.join("src/auth.ts"),
        "export function verifyToken(token: string): boolean {\n  return token.length > 0;\n}\n",
    )
    .expect("write auth.ts");
    fs::write(
        main_repo.join("src/api.ts"),
        "import { verifyToken } from './auth.ts';\nexport function handleReq(tok: string): boolean {\n  return verifyToken(tok);\n}\n",
    )
    .expect("write api.ts");
    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-m", "base"]);

    git(
        &main_repo,
        &["worktree", "add", "-b", "agent-b", wt_b.to_str().unwrap()],
    );

    // Agent A (main) changes verifyToken signature (takes 2 args now).
    fs::write(
        main_repo.join("src/auth.ts"),
        "export function verifyToken(token: string, strict: boolean): boolean {\n  return strict && token.length > 0;\n}\n",
    )
    .expect("edit auth.ts");

    // Agent B (wt_b) modifies api.ts (calling verifyToken with 1 arg) AND creates an ignored secret.
    fs::write(
        wt_b.join("src/api.ts"),
        "import { verifyToken } from './auth.ts';\nexport function handleReq(tok: string): boolean {\n  const trimmed = tok.trim();\n  return verifyToken(trimmed);\n}\n",
    )
    .expect("edit api.ts");
    fs::write(wt_b.join("peer_secret.env"), "TOKEN=topsecret\n").expect("write peer secret");

    let eng_a = Engine::open(&main_repo).expect("open A");
    let eng_b = Engine::open(&wt_b).expect("open B");
    eng_a.sync().expect("sync A");
    eng_b.sync().expect("sync B");

    let report = eng_a.overlap(None, false).expect("overlap all");
    assert_eq!(report.peers_checked, 1);
    assert!(
        report.semantic_collisions >= 1,
        "expected SemanticCaller collision, got: {report:?}"
    );
    let peer = &report.peers[0];
    assert!(
        peer.hits.iter().any(
            |h| h.kind == fcg_core::overlap::CollisionKind::SemanticCaller
                && h.symbol == "verifyToken"
                && h.detail.contains("src/api.ts")
        ),
        "expected verifyToken semantic caller hit pointing to src/api.ts, got: {:?}",
        peer.hits
    );
    assert!(
        !peer.hits.iter().any(|h| h.path.contains("peer_secret.env")),
        "gitignored peer secret must never appear in overlap report"
    );

    // Reject invalid / traversal worktree IDs.
    assert!(eng_a.overlap(Some("../etc"), false).is_err());
    assert!(eng_a.overlap(Some("short"), false).is_err());
    assert!(eng_a
        .overlap(Some(&eng_a.paths().worktree_id), false)
        .is_err());

    // Formatting respects budget and includes semantic collision label.
    let formatted = fcg_core::overlap::format_overlap(&report, 600);
    assert!(
        formatted.contains("SEMANTIC_CALLER"),
        "formatted={formatted}"
    );
    assert!(formatted.contains("verifyToken"), "formatted={formatted}");
}

#[test]
fn phase2_graph_enriched_conflicts_and_diff_summary() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).expect("mkdir src");

    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.email", "test@fcg.local"]);
    git(root, &["config", "user.name", "FCG Test"]);
    git(root, &["config", "core.autocrlf", "false"]);

    fs::write(
        root.join("src/math.rs"),
        "pub fn compute_price(a: i32) -> i32 {\n    a * 2\n}\n",
    )
    .expect("write math.rs");
    fs::write(
        root.join("src/checkout.rs"),
        "use crate::math::compute_price;\npub fn run_checkout(x: i32) -> i32 {\n    compute_price(x)\n}\n",
    )
    .expect("write checkout.rs");
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "initial"]);

    // Modify math.rs and verify compact diff summary output.
    fs::write(
        root.join("src/math.rs"),
        "pub fn compute_price(a: i32) -> i32 {\n    a * 3\n}\n",
    )
    .expect("edit math.rs");

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let diff_report = engine.diff_hunks(Some("HEAD"), &[], 1).expect("diff_hunks");
    let summary = fcg_core::diff_slice::format_diff_summary(&diff_report, 400);
    assert!(summary.contains("# fcg_diff_summary"), "summary={summary}");
    assert!(summary.contains("src/math.rs"), "summary={summary}");
    assert!(summary.contains("compute_price"), "summary={summary}");
    assert!(
        !summary.contains("a * 3"),
        "summary must omit raw diff body lines: {summary}"
    );

    // Inject conflict markers inside compute_price and verify callers are attached.
    fs::write(
        root.join("src/math.rs"),
        "pub fn compute_price(a: i32) -> i32 {\n<<<<<<< HEAD\n    a * 2\n=======\n    a * 5\n>>>>>>> feat\n}\n",
    )
    .expect("write conflict");
    engine.sync().expect("sync conflict");

    let conflicts = engine
        .conflicts(&["src/math.rs".to_owned()], 1)
        .expect("conflicts");
    assert_eq!(conflicts.total_hunks, 1);
    let hunk = &conflicts.files[0].hunks[0];
    assert!(
        hunk.callers.iter().any(|c| c.contains("run_checkout")),
        "expected run_checkout caller attached to conflict hunk, got: {:?}",
        hunk.callers
    );
    let formatted = fcg_core::conflicts::format_conflicts(&conflicts, 600);
    assert!(formatted.contains("# callers:"), "formatted={formatted}");
    assert!(formatted.contains("run_checkout"), "formatted={formatted}");
}

#[test]
fn phase3_packed_refs_head_resolution_and_orphan_worktree_pruning() {
    let tmp = TempDir::new().expect("tempdir");
    let main_repo = tmp.path().join("main");
    let wt_orphan = tmp.path().join("wt-orphan");
    fs::create_dir_all(main_repo.join("src")).expect("mkdir src");

    git(&main_repo, &["init", "-b", "main"]);
    git(&main_repo, &["config", "user.email", "test@fcg.local"]);
    git(&main_repo, &["config", "user.name", "FCG Test"]);
    git(&main_repo, &["config", "core.autocrlf", "false"]);

    fs::write(main_repo.join("src/a.rs"), "pub fn a() -> i32 { 1 }\n").expect("write a.rs");
    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-m", "init"]);

    // Pack refs so loose refs/heads/main is removed and only packed-refs holds the SHA.
    git(&main_repo, &["pack-refs", "--all", "--prune"]);
    let eng_main = Engine::open(&main_repo).expect("open main");
    let head = fcg_core::git_worktree::read_git_head(eng_main.paths()).expect("read_git_head");
    assert!(
        head.starts_with("refs/heads/main:") && head.len() > "refs/heads/main:".len() + 20,
        "expected packed-refs SHA resolution, got: {head}"
    );
    eng_main.sync().expect("sync main");

    // Create a linked worktree, sync it so its cache + meta.json exist, then delete the checkout.
    git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "orphan-branch",
            wt_orphan.to_str().unwrap(),
        ],
    );
    let eng_orphan = Engine::open(&wt_orphan).expect("open orphan");
    eng_orphan.sync().expect("sync orphan");
    let orphan_cache_dir = eng_orphan.paths().worktree_dir.clone();
    assert!(orphan_cache_dir.join("meta.json").is_file());

    // Delete the orphan checkout directory and prune stale worktrees.
    fs::remove_dir_all(&wt_orphan).expect("delete wt_orphan");
    let pruned = eng_main.prune_stale_worktrees().expect("prune");
    assert_eq!(pruned, 1);
    assert!(!orphan_cache_dir.exists());
    assert!(eng_main.paths().worktree_dir.exists());

    // Engine::clean also removes meta.json.
    eng_main.clean(false).expect("clean main");
    assert!(!eng_main.paths().worktree_dir.join("meta.json").exists());
}

#[test]
fn phase4_jj_hygiene_root_detection_shared_cas_and_security_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let ws1 = tmp.path().join("jj-ws1");
    let ws2 = tmp.path().join("jj-ws2");
    let fake_git = tmp.path().join("shared-git");
    fs::create_dir_all(fake_git.join("objects")).expect("mkdir objects");
    fs::write(fake_git.join("HEAD"), "ref: refs/heads/main\n").expect("write HEAD");

    // Primary jj workspace with .jj/repo/store/git_target pointing to shared-git.
    fs::create_dir_all(ws1.join(".jj/repo/store")).expect("mkdir jj store");
    fs::write(
        ws1.join(".jj/repo/store/git_target"),
        fake_git.to_str().unwrap(),
    )
    .expect("write git_target");
    fs::create_dir_all(ws1.join("src")).expect("mkdir src");
    fs::write(ws1.join("src/lib.rs"), "pub fn jj_ok() -> i32 { 7 }\n").expect("write lib.rs");
    fs::write(ws1.join(".jj/secret_op"), "INTERNAL_JJ_DATA").expect("write jj file");

    // Secondary jj workspace with .jj/repo pointer file pointing to ws1/.jj/repo.
    fs::create_dir_all(ws2.join(".jj")).expect("mkdir ws2 .jj");
    fs::write(ws2.join(".jj/repo"), ws1.join(".jj/repo").to_str().unwrap())
        .expect("write repo ptr");
    fs::create_dir_all(ws2.join("src")).expect("mkdir ws2 src");
    fs::write(ws2.join("src/lib.rs"), "pub fn jj_ok() -> i32 { 7 }\n").expect("write ws2 lib.rs");

    // 1. Subdirectory root detection stops at .jj root.
    let detected = fcg_core::git_worktree::detect_repo_root(&ws1.join("src")).expect("detect root");
    assert_eq!(detected, fs::canonicalize(&ws1).expect("canon ws1"));

    // 2. Both workspaces share the same CAS under shared-git/fcg/cas and exclude .jj/ files.
    let e1 = Engine::open(&ws1).expect("open ws1");
    let e2 = Engine::open(&ws2).expect("open ws2");
    assert_eq!(e1.paths().cas_dir, e2.paths().cas_dir);
    let s1 = e1.sync().expect("sync ws1");
    assert_eq!(s1.files_indexed, 1, ".jj internals must be excluded");
    let s2 = e2.sync().expect("sync ws2");
    assert_eq!(
        s2.cas_hits, 1,
        "secondary jj workspace should hit shared CAS"
    );

    // 3. Malicious .jj/repo/store/git_target pointing to a non-git dir is rejected.
    let evil_ws = tmp.path().join("evil-jj");
    let non_git = tmp.path().join("not-a-git-dir");
    fs::create_dir_all(&non_git).expect("mkdir non_git");
    fs::create_dir_all(evil_ws.join(".jj/repo/store")).expect("mkdir evil store");
    fs::write(
        evil_ws.join(".jj/repo/store/git_target"),
        non_git.to_str().unwrap(),
    )
    .expect("write evil target");
    let e_evil = Engine::open(&evil_ws).expect("open evil");
    assert!(
        !e_evil
            .paths()
            .cas_dir
            .starts_with(fs::canonicalize(&non_git).unwrap()),
        "malicious non-git target must not be used as CAS dir"
    );
}
