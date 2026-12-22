use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// A library laid out the way tokio is: modules and re-exports declared inside `cfg_*!` macros.
const LIB: &[(&str, &str)] = &[
    ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n"),
    ("src/lib.rs", "cfg_all! {\n    pub mod sync;\n    pub mod coop;\n}\n"),
    (
        "src/sync/mod.rs",
        "cfg_all! {\n    mod semaphore;\n    pub use semaphore::Semaphore;\n}\nmod fill;\npub use self::fill::fill;\n",
    ),
    (
        "src/sync/semaphore.rs",
        "pub struct Semaphore;\nimpl Semaphore {\n    pub fn new() -> Semaphore { Semaphore }\n    pub fn try_take_owned(&self) {}\n}\n",
    ),
    ("src/sync/fill.rs", "pub fn fill() {}\n"),
    ("src/coop/mod.rs", "pub fn budget_left() {}\n"),
    ("src/coop/ext.rs", "pub trait ReadExt {\n    numbers! {\n        fn read_u9_le(&mut self);\n    }\n}\n"),
    (
        "tests/chained.rs",
        "use demo::sync::Semaphore;\nfn chained(s: Semaphore) { s.clone().try_take_owned(); }\n",
    ),
    (
        "tests/wrapped.rs",
        "use demo::sync::Semaphore;\nfn wrapped() { let s = std::sync::Arc::new(Semaphore::new()); s.try_take_owned(); }\n",
    ),
    (
        "tests/in_macro.rs",
        "use demo::sync::Semaphore;\nfn in_macro(s: Semaphore) { assert!(s.try_take_owned() == ()); }\n",
    ),
    ("tests/qualified.rs", "fn qualified() { demo::coop::budget_left(); }\n"),
    ("tests/module.rs", "use demo::coop;\nfn module() { coop::budget_left(); }\n"),
    ("tests/constant.rs", "use demo::coop;\nconst LEFT: () = coop::budget_left();\n"),
    ("tests/shadowed.rs", "use demo::sync;\nfn shadowed() { sync::fill(); }\n"),
];

fn caller_files(engine: &Engine, target: &str) -> Vec<String> {
    engine
        .impact(target, ImpactDirection::Callers, 1, true)
        .unwrap()
        .0
        .into_iter()
        .map(|hit| hit.file_path)
        .collect()
}

#[test]
fn callers_are_found_through_macros_module_paths_and_wrappers() {
    let dir = tempdir().unwrap();
    for (rel, content) in LIB {
        let full = dir.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();

    for (target, expected) in [
        (
            "try_take_owned",
            &["tests/chained.rs", "tests/wrapped.rs", "tests/in_macro.rs"][..],
        ),
        (
            "budget_left",
            &["tests/qualified.rs", "tests/module.rs", "tests/constant.rs"][..],
        ),
        ("fill", &["tests/shadowed.rs"][..]),
    ] {
        let found = caller_files(&engine, target);
        for file in expected {
            assert!(
                found.iter().any(|f| f == file),
                "{target}: {file} missing from {found:?}"
            );
        }
    }
    let method = engine
        .find("read_u9_le", fcg_core::FindKind::All, None)
        .unwrap();
    assert!(
        method.iter().any(|h| h.path == "src/coop/ext.rs"),
        "{method:?}"
    );
}
