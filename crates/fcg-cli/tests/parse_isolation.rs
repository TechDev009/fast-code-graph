//! Parsing runs in a bounded child process, so hostile source cannot take the indexer down.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FCG: &str = env!("CARGO_BIN_EXE_fcg");

#[test]
fn indexes_files_the_parser_cannot_handle() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Unterminated error chains make Java and C allocate quadratically in one parser step.
    let hostile = "a=>".repeat(4_000);
    std::fs::write(dir.path().join("Hostile.java"), &hostile).expect("write java");
    std::fs::write(dir.path().join("hostile.c"), &hostile).expect("write c");
    std::fs::write(
        dir.path().join("ok.rs"),
        format!("{}pub fn survives() {{}}\n", "// padding\n".repeat(200)),
    )
    .expect("write rust");

    let started = Instant::now();
    let index = Command::new(FCG)
        .arg("index")
        .arg(dir.path())
        .output()
        .expect("run fcg index");
    let stderr = String::from_utf8_lossy(&index.stderr);
    assert!(index.status.success(), "{stderr}");
    assert!(stderr.contains("Hostile.java"), "{stderr}");
    assert!(stderr.contains("hostile.c"), "{stderr}");
    assert!(!stderr.contains("ok.rs"), "{stderr}");
    assert!(started.elapsed() < Duration::from_secs(60));

    let find = Command::new(FCG)
        .args(["find", "survives", "--path"])
        .arg(dir.path())
        .output()
        .expect("run fcg find");
    assert!(String::from_utf8_lossy(&find.stdout).contains("ok.rs"));
}

#[test]
fn worker_exits_when_its_input_closes() {
    let mut worker = Command::new(FCG)
        .arg("__parse-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn worker");
    let mut stdout = worker.stdout.take().expect("stdout");
    let mut len = [0u8; 4];
    stdout.read_exact(&mut len).expect("handshake");
    worker.stdin.take().expect("stdin").flush().expect("close");
    assert!(worker.wait().expect("wait").success());
}

#[test]
fn an_edit_that_exhausts_the_parser_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("A.java"),
        "class A {\n  void m() {}\n}\n".to_owned() + &"// padding\n".repeat(200),
    )
    .expect("write java");
    let body = format!("void m() {{}} }} {}", "a=>".repeat(4_000));
    let edit = Command::new(FCG)
        .args(["edit", "replace", "A.java#m", "--body", &body, "--path"])
        .arg(dir.path())
        .output()
        .expect("run fcg edit");
    assert!(!edit.status.success());
    let stderr = String::from_utf8_lossy(&edit.stderr);
    assert!(stderr.contains("syntax gate"), "{stderr}");
}
