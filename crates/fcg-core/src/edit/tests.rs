use super::*;
use std::fs;

fn temp_repo(label: &str) -> tempfile::TempDir {
    let _ = label;
    tempfile::tempdir().expect("tempdir")
}

#[test]
fn symbolic_edit_preview_apply_syntax_gate_and_stale_hash() {
    let dir = temp_repo("edit");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir");
    let file = src.join("math.rs");
    fs::write(
            &file,
            "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\npub fn sub(a: i32, b: i32) -> i32 {\n    a - b\n}\n",
        )
        .expect("write");

    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    // 1. Preview does not touch disk.
    let preview = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/math.rs#add",
            op: SymbolEditOp::Replace,
            body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}"),
            expected_hash: None,
            force: false,
            apply: false,
        })
        .expect("preview");
    assert!(!preview.applied);
    assert!(preview.diff.contains("+    a.saturating_add(b)"));
    assert!(fs::read_to_string(&file).expect("read").contains("a + b"));

    // 2. Syntax gate blocks broken Rust body before touching disk.
    let bad = engine.edit_symbol(SymbolEditRequest {
        target: "src/math.rs#add",
        op: SymbolEditOp::Replace,
        body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a + (\n}"),
        expected_hash: Some(&preview.old_hash),
        force: false,
        apply: true,
    });
    assert!(bad.is_err());
    assert!(fs::read_to_string(&file).expect("read").contains("a + b"));

    // 3. Stale hash is rejected.
    let stale = engine.edit_symbol(SymbolEditRequest {
        target: "src/math.rs#add",
        op: SymbolEditOp::Replace,
        body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}"),
        expected_hash: Some("0000000000000000"),
        force: false,
        apply: true,
    });
    assert!(stale.is_err());

    // 4. Valid apply writes atomically and re-indexes.
    let applied = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/math.rs#add",
            op: SymbolEditOp::Replace,
            body: Some("pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}"),
            expected_hash: Some(&preview.old_hash),
            force: false,
            apply: true,
        })
        .expect("apply");
    assert!(applied.applied);
    assert!(fs::read_to_string(&file)
        .expect("read")
        .contains("saturating_add"));

    // 5. InsertAfter + Delete roundtrip.
    let ins = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/math.rs#sub",
            op: SymbolEditOp::InsertAfter,
            body: Some("\npub fn mul(a: i32, b: i32) -> i32 {\n    a * b\n}"),
            expected_hash: None,
            force: false,
            apply: true,
        })
        .expect("insert");
    assert!(ins.applied);
    assert!(fs::read_to_string(&file).expect("read").contains("fn mul"));

    let del = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/math.rs#mul",
            op: SymbolEditOp::Delete,
            body: None,
            expected_hash: None,
            force: false,
            apply: true,
        })
        .expect("delete");
    assert!(del.applied);
    assert!(!fs::read_to_string(&file).expect("read").contains("fn mul"));
}

#[test]
fn zig_html_css_extract_and_syntax_gate() {
    let dir = temp_repo("zig_html_css");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("math.zig"),
        "pub fn add(a: i32, b: i32) i32 {\n    return a + b;\n}\n",
    )
    .expect("write zig");
    fs::write(
            src.join("index.html"),
            "<!doctype html>\n<html><head><link href=\"./styles.css\" rel=\"stylesheet\"></head>\n<body><section id=\"hero\"><h1>Hi</h1></section></body></html>\n",
        )
        .expect("write html");
    fs::write(
            src.join("styles.css"),
            ":root {\n  --brand-accent: #10b981;\n}\n.primaryButton {\n  color: var(--brand-accent);\n}\n",
        )
        .expect("write css");

    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    // Zig syntax gate blocks broken Zig code.
    let bad_zig = engine.edit_symbol(SymbolEditRequest {
        target: "src/math.zig#add",
        op: SymbolEditOp::Replace,
        body: Some("pub fn add(a: i32, b: i32) i32 {\n    return a + (;\n}"),
        expected_hash: None,
        force: false,
        apply: true,
    });
    assert!(bad_zig.is_err());

    // Valid Zig edit applies cleanly.
    let ok_zig = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/math.zig#add",
            op: SymbolEditOp::Replace,
            body: Some("pub fn add(a: i32, b: i32) i32 {\n    return a + b + 1;\n}"),
            expected_hash: None,
            force: false,
            apply: true,
        })
        .expect("zig edit");
    assert!(ok_zig.applied);

    // HTML `#hero` and CSS `primaryButton` symbols are indexed and preview-editable.
    let html_preview = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/index.html#hero",
            op: SymbolEditOp::Replace,
            body: Some("<body><section id=\"hero\"><h1>Hello</h1></section></body></html>"),
            expected_hash: None,
            force: false,
            apply: false,
        })
        .expect("html preview");
    assert!(html_preview.diff.contains("Hello"));

    let css_preview = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/styles.css#primaryButton",
            op: SymbolEditOp::Replace,
            body: Some(".primaryButton {\n  color: var(--brand-accent);\n  padding: 8px;\n}"),
            expected_hash: None,
            force: false,
            apply: false,
        })
        .expect("css preview");
    assert!(css_preview.diff.contains("padding: 8px;"));
}

#[test]
fn safe_delete_blocks_referenced_symbol_and_batch_is_atomic() {
    let dir = temp_repo("safe_delete_batch");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("a.rs"),
        "pub fn helper(x: i32) -> i32 {\n    x + 1\n}\n\npub fn unused() -> i32 {\n    0\n}\n",
    )
    .expect("write a.rs");
    fs::write(
        src.join("b.rs"),
        "use crate::a::helper;\n\npub fn run() -> i32 {\n    helper(1)\n}\n",
    )
    .expect("write b.rs");

    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    // 1. Safe delete rejects deleting `helper` because `run` calls it.
    let blocked = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/a.rs#helper",
            op: SymbolEditOp::Delete,
            body: None,
            expected_hash: None,
            force: false,
            apply: true,
        })
        .expect_err("expected safe-delete error");
    let msg = blocked.to_string();
    assert!(msg.contains("safe-delete blocked"), "msg={msg}");
    assert!(msg.contains("run"), "msg={msg}");

    // 2. `--force` overrides safe-delete on preview.
    let forced = engine
        .edit_symbol(SymbolEditRequest {
            target: "src/a.rs#helper",
            op: SymbolEditOp::Delete,
            body: None,
            expected_hash: None,
            force: true,
            apply: false,
        })
        .expect("forced preview");
    assert!(!forced.applied);

    // 3. Batch preflight failure on file B leaves file A completely untouched.
    let bad_batch = engine.edit_batch(BatchEditRequest {
        ops: vec![
            BatchEditOp {
                target: "src/a.rs#unused".to_owned(),
                op: SymbolEditOp::Replace,
                body: Some("pub fn unused() -> i32 {\n    99\n}".to_owned()),
                expected_hash: None,
                force: false,
            },
            BatchEditOp {
                target: "src/b.rs#run".to_owned(),
                op: SymbolEditOp::Replace,
                body: Some("pub fn run() -> i32 {\n    helper((\n}".to_owned()),
                expected_hash: None,
                force: false,
            },
        ],
        apply: true,
    });
    assert!(bad_batch.is_err());
    assert!(fs::read_to_string(src.join("a.rs"))
        .expect("read a")
        .contains("0"));

    // 4. Valid multi-op batch across both files applies atomically.
    let ok_batch = engine
        .edit_batch(BatchEditRequest {
            ops: vec![
                BatchEditOp {
                    target: "src/a.rs#helper".to_owned(),
                    op: SymbolEditOp::Replace,
                    body: Some("pub fn helper(x: i32) -> i32 {\n    x + 2\n}".to_owned()),
                    expected_hash: None,
                    force: false,
                },
                BatchEditOp {
                    target: "src/a.rs#unused".to_owned(),
                    op: SymbolEditOp::Delete,
                    body: None,
                    expected_hash: None,
                    force: false,
                },
                BatchEditOp {
                    target: "src/b.rs#run".to_owned(),
                    op: SymbolEditOp::Replace,
                    body: Some("pub fn run() -> i32 {\n    helper(40)\n}".to_owned()),
                    expected_hash: None,
                    force: false,
                },
            ],
            apply: true,
        })
        .expect("ok batch");
    assert!(ok_batch.applied);
    assert_eq!(ok_batch.total_ops, 3);
    assert_eq!(ok_batch.files.len(), 2);
    let a_after = fs::read_to_string(src.join("a.rs")).expect("read a");
    let b_after = fs::read_to_string(src.join("b.rs")).expect("read b");
    assert!(a_after.contains("x + 2"));
    assert!(!a_after.contains("fn unused"));
    assert!(b_after.contains("helper(40)"));
}
