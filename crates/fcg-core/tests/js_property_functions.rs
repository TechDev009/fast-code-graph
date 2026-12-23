use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

/// `caller_file:caller` for every caller of `target`.
fn callers(files: &[(&str, &str)], target: &str) -> Vec<String> {
    let dir = TempDir::new().expect("tempdir");
    for (name, source) in files {
        std::fs::write(dir.path().join(name), source).expect("write");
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

const LIBRARY: &str = "var kit = {}\nkit.reportDeprecation = function (name) { return name }\nfunction Box() {}\nBox.prototype.openLid = function () {}\nexports.sealLid = function () {}\nmodule.exports = function () {}\nexport default kit\n";

#[test]
fn a_function_assigned_to_a_property_is_a_symbol_with_callers() {
    let files = [
        ("kit.js", LIBRARY),
        (
            "use.js",
            "import kit from './kit'\nexport function warn() {\n  kit.reportDeprecation('a')\n}\n",
        ),
    ];
    assert_eq!(callers(&files, "kit.js#reportDeprecation"), ["use.js:warn"]);

    let dir = TempDir::new().expect("tempdir");
    std::fs::write(dir.path().join("kit.js"), LIBRARY).expect("write");
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");
    let entries = engine.outline(&["kit.js".to_owned()], 2).expect("outline");
    let outline = format!("{entries:?}");
    for name in ["reportDeprecation", "openLid", "sealLid"] {
        assert!(outline.contains(name), "{name}: {outline}");
    }
}
