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
fn a_swift_function_is_reached_without_an_import() {
    let files = [
        (
            "App/Example.swift",
            "func exampleFailure(_ e: String) -> Int { return 1 }\nfunc callback() {}\nprivate func hiddenHelper() {}\n",
        ),
        (
            "App/Views/Api.swift",
            "class Api {\n  func load(callback: () -> Void) {\n    _ = exampleFailure(\"x\")\n    callback()\n    hiddenHelper()\n  }\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "App/Example.swift#exampleFailure"),
        ["App/Views/Api.swift:load"]
    );
    // One word could as well be a parameter, and `private` stays in its file.
    assert_eq!(callers(&files, "App/Example.swift#callback"), [""; 0]);
    assert_eq!(callers(&files, "App/Example.swift#hiddenHelper"), [""; 0]);
}

#[test]
fn a_scala_package_object_member_is_reached_across_files() {
    let files = [
        (
            "kit/io.scala",
            "package kit\n\npackage object io {\n  def readStreamFully(n: Int) = n\n}\n",
        ),
        (
            "kit/jvm/platform.scala",
            "package kit\npackage io\n\nobject Platform {\n  def stdin(n: Int) = readStreamFully(n)\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "kit/io.scala#readStreamFully"),
        ["kit/jvm/platform.scala:stdin"]
    );
}
