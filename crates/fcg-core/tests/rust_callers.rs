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

/// `use demo::prelude::*` puts an extension trait's methods on a standard type, as rayon does.
#[test]
fn a_trait_in_scope_puts_its_methods_on_outside_types() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n"),
        ("src/lib.rs", "pub mod slice;\npub mod prelude;\n"),
        ("src/prelude.rs", "pub use crate::slice::SliceExt;\n"),
        (
            "src/slice/mod.rs",
            "pub trait SliceExt {\n    fn par_windows(&self) {}\n    fn filter_map(&self) {}\n}\nimpl SliceExt for [u8] {}\n",
        ),
        (
            "tests/glob.rs",
            "use demo::prelude::*;\nfn typed() { let v: Vec<u8> = Vec::new(); v.par_windows(); }\nfn untyped() { make().par_windows(); }\n",
        ),
        (
            "tests/named.rs",
            "use demo::slice::SliceExt;\nfn named(v: &[u8]) { v.par_windows(); }\n",
        ),
        ("tests/absent.rs", "fn absent(v: Vec<u8>) { v.par_windows(); }\n"),
        (
            "tests/std_name.rs",
            "use demo::prelude::*;\nfn std_name(v: Vec<u8>) { v.iter().filter_map(Some); }\n",
        ),
    ];
    let dir = tempdir().unwrap();
    for (rel, body) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    let found = caller_files(&engine, "par_windows");
    for file in ["tests/glob.rs", "tests/named.rs"] {
        assert!(found.iter().any(|f| f == file), "{file}: {found:?}");
    }
    assert!(!found.iter().any(|f| f == "tests/absent.rs"), "{found:?}");
    let std_named = caller_files(&engine, "filter_map");
    assert!(std_named.is_empty(), "{std_named:?}");
}

/// Shapes rayon uses: `super::` from a `mod.rs`, turbofish methods and `macro_rules!` bodies.
#[test]
fn calls_resolve_from_mod_rs_turbofish_and_macro_rules() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n"),
        ("src/lib.rs", "pub mod iter;\n"),
        ("src/iter/mod.rs", "mod collect;\nmod unzip;\nmod deep;\n"),
        (
            "src/iter/unzip.rs",
            "pub(super) fn unzip_part() {}\npub struct Parts;\nimpl Parts { pub fn windows_of<const N: usize>(&self) {} }\n",
        ),
        (
            "src/iter/collect/mod.rs",
            "use super::unzip::unzip_part;\npub fn into_vecs() { unzip_part(); }\n",
        ),
        (
            "src/iter/deep/mod.rs",
            "use super::super::iter::unzip::Parts;\npub fn turbo(p: Parts) { p.windows_of::<3>(); }\n",
        ),
        (
            "src/iter/deep/rules.rs",
            "use crate::iter::unzip::unzip_part;\npub fn expand() { macro_rules! run { ($($t:ty),*) => {{ $( unzip_part(); )* }}; } run!(u8); }\n",
        ),
    ];
    let dir = tempdir().unwrap();
    for (rel, body) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    for (target, file) in [
        ("unzip_part", "src/iter/collect/mod.rs"),
        ("unzip_part", "src/iter/deep/rules.rs"),
        ("windows_of", "src/iter/deep/mod.rs"),
    ] {
        let found = caller_files(&engine, target);
        assert!(
            found.iter().any(|f| f == file),
            "{target}: {file} missing from {found:?}"
        );
    }
}

/// Test support that ships in the library (`actix_web::test`) and a module shared by examples.
#[test]
fn library_test_modules_and_example_modules_are_callable() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n"),
        ("src/lib.rs", "pub mod app;\npub mod test;\n"),
        ("src/test/mod.rs", "mod test_request;\npub use self::test_request::TestRequest;\n"),
        (
            "src/test/test_request.rs",
            "pub struct TestRequest;\nimpl TestRequest {\n    pub fn with_uri(_u: &str) -> TestRequest { TestRequest }\n}\n",
        ),
        (
            "src/app.rs",
            "use crate::test::TestRequest;\npub fn build() { TestRequest::with_uri(\"/\"); only_in_tests(); }\n",
        ),
        ("tests/support.rs", "pub fn only_in_tests() {}\n"),
        ("examples/basic.rs", "mod common;\nfn main() { common::init_logger(); }\n"),
        ("examples/common/mod.rs", "pub fn init_logger() {}\n"),
    ];
    let dir = tempdir().unwrap();
    for (rel, body) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    assert_eq!(caller_files(&engine, "with_uri"), ["src/app.rs"]);
    assert_eq!(caller_files(&engine, "init_logger"), ["examples/basic.rs"]);
    // Cargo's `tests/` is a separate target, which the library cannot call into.
    assert!(caller_files(&engine, "only_in_tests").is_empty());
}
