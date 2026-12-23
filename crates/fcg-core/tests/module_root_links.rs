use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

/// `caller_file:caller` for every caller of `target`.
fn callers(files: &[(&str, &str)], target: &str) -> Vec<String> {
    let dir = TempDir::new().expect("tempdir");
    for (name, source) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");
    let (hits, _) = engine
        .impact(target, ImpactDirection::Callers, 1, true)
        .expect("impact");
    let mut found: Vec<String> = hits
        .iter()
        .filter(|h| h.edge_kind != "IMPORTS")
        .map(|h| format!("{}:{}", h.file_path, h.symbol))
        .collect();
    found.sort();
    found
}

#[test]
fn a_go_import_of_the_module_itself_names_the_root_package() {
    let files = [
        ("go.mod", "module example.dev/kit\n\ngo 1.22\n"),
        (
            "level.go",
            "package kit\n\nfunc NewThreshold() int { return 1 }\n",
        ),
        (
            "external_test.go",
            "package kit_test\n\nimport \"example.dev/kit\"\n\nfunc ExampleLevel() {\n\tkit.NewThreshold()\n}\n",
        ),
        (
            "other/use.go",
            "package other\n\nimport \"example.dev/elsewhere\"\n\nfunc Stray() {\n\telsewhere.NewThreshold()\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "level.go#NewThreshold"),
        ["external_test.go:ExampleLevel"]
    );
}

#[test]
fn a_test_crate_reaches_through_a_module_folder_beside_it() {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub fn unrelated() {}\n"),
        ("tests/support/mod.rs", "pub mod command;\n"),
        (
            "tests/support/command.rs",
            "pub fn kit_with_defaults() -> u32 {\n    1\n}\n",
        ),
        (
            "tests/config.rs",
            "mod support;\nuse support::command::kit_with_defaults;\n\nfn reads_config() {\n    kit_with_defaults();\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "tests/support/command.rs#kit_with_defaults"),
        ["tests/config.rs:reads_config"]
    );
}
