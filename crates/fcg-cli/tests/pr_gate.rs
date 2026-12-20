use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::tempdir;

fn write(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

fn run_raw(program: &str, root: &Path, args: &[&str]) -> Output {
    Command::new(program)
        .current_dir(root)
        .env_remove("FCG_NO_SYNC")
        .args(args)
        .output()
        .unwrap()
}

fn run_ok(program: &str, root: &Path, args: &[&str]) {
    let out = run_raw(program, root, args);
    assert!(
        out.status.success(),
        "{program} {args:?} failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn review_fail_on_risk_and_audit_fail_on_exit_codes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let fcg = env!("CARGO_BIN_EXE_fcg");

    write(
        root,
        ".fcg.toml",
        "[[boundaries]]\nname = \"ui-no-db\"\nfrom = [\"ui/**\"]\ndeny = [\"db/**\"]\n",
    );
    write(root, "db/store.ts", "export function store() {}\n");
    run_ok("git", root, &["init"]);
    run_ok("git", root, &["add", "."]);
    let commit = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.test",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "-m",
        "init",
    ];
    run_ok("git", root, &commit);

    // Introduce a boundary violation + HIGH taint finding + MEDIUM empty catch.
    write(
        root,
        "ui/view.ts",
        "import { store } from '../db/store';\nexport function bad(req: any) {\n  store();\n  try { eval(req.query.cmd); } catch (e) {}\n}\n",
    );
    run_ok(fcg, root, &["index"]);

    // Default exit codes remain 0 even when findings/risk exist.
    assert!(run_raw(fcg, root, &["review", "HEAD"]).status.success());
    assert!(run_raw(fcg, root, &["audit", "."]).status.success());
    assert!(
        run_raw(fcg, root, &["review", "HEAD", "--fail-on-risk", "none"])
            .status
            .success()
    );
    assert!(run_raw(fcg, root, &["audit", ".", "--fail-on", "none"])
        .status
        .success());

    // Risk gating fails deterministically on medium/high when boundary violation exists.
    let rev_med = run_raw(fcg, root, &["review", "HEAD", "--fail-on-risk", "medium"]);
    assert!(
        !rev_med.status.success(),
        "expected non-zero on medium risk"
    );

    let rev_high = run_raw(fcg, root, &["review", "HEAD", "--fail-on-risk", "high"]);
    assert!(!rev_high.status.success(), "expected non-zero on high risk");

    // Audit gating fails deterministically on --fail-on-high and --fail-on medium/high.
    assert!(!run_raw(fcg, root, &["audit", ".", "--fail-on-high"])
        .status
        .success());
    assert!(!run_raw(fcg, root, &["audit", ".", "--fail-on", "high"])
        .status
        .success());
    assert!(!run_raw(fcg, root, &["audit", ".", "--fail-on", "medium"])
        .status
        .success());
    // Pre-truncation highest_severity guarantees --limit 1 cannot hide a HIGH finding.
    assert!(!run_raw(
        fcg,
        root,
        &["audit", ".", "--limit", "1", "--fail-on", "high"]
    )
    .status
    .success());
}
