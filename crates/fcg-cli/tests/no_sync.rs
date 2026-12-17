use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::tempdir;

fn write(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

fn run(program: &str, root: &Path, args: &[&str]) -> String {
    let output = Command::new(program)
        .current_dir(root)
        .env_remove("FCG_NO_SYNC")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?} failed ({:?})\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn health_and_review_commands_honor_no_sync() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let fcg = env!("CARGO_BIN_EXE_fcg");
    write(
        root,
        ".fcg.toml",
        "[[boundaries]]\nname = \"ui-no-db\"\nfrom = [\"ui/**\"]\ndeny = [\"db/**\"]\n",
    );
    write(root, "db/store.ts", "export function store() {}\n");
    run("git", root, &["init"]);
    run("git", root, &["add", "."]);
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
    run("git", root, &commit);
    run(fcg, root, &["index"]);

    // Everything below is added after indexing, so only a sync can see it.
    write(
        root,
        "ui/view.ts",
        "import { store } from '../db/store';\nexport function lateSymbol() { store(); }\n",
    );
    write(
        root,
        "c/one.ts",
        "import './two';\nfunction lateOrphan() {}\n",
    );
    write(root, "c/two.ts", "import './one';\n");

    let cases: [(&[&str], &str); 4] = [
        (&["dead", "--json"], "lateOrphan"),
        (&["cycles", "--json"], "c/two.ts"),
        (&["boundaries", "--json"], "ui/view.ts"),
        (&["review", "HEAD", "--json"], "lateSymbol"),
    ];
    for (args, marker) in cases {
        let stale = run(fcg, root, &[&["--no-sync"], args].concat());
        assert!(!stale.contains(marker), "{args:?} synced: {stale}");
    }
    for (args, marker) in cases {
        let fresh = run(fcg, root, args);
        assert!(fresh.contains(marker), "{args:?} missed it: {fresh}");
    }
}
