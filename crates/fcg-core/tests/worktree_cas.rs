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
