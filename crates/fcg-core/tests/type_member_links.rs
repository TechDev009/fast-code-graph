use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

/// `caller_file:caller` for every caller of `target`, weak matches marked `?`.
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
        .map(|h| {
            let weak = if h.score <= 0.35 { "?" } else { "" };
            format!("{}:{}{weak}", h.file_path, h.symbol)
        })
        .collect();
    found.sort();
    found
}

#[test]
fn a_swift_self_call_reaches_another_extension_of_the_type() {
    let files = [
        (
            "Sources/Kit/HTTP/Fields+Directive.swift",
            "extension HTTPFields {\n    func parseDirectives() -> [String] { [] }\n}\n",
        ),
        (
            "Sources/Kit/Auth/Other.swift",
            "extension HTTPFields {\n    func first() -> [String] {\n        self.parseDirectives()\n    }\n}\n",
        ),
        (
            "Sources/Kit/Auth/Stray.swift",
            "extension Cookies {\n    func second() -> [String] {\n        self.parseDirectives()\n    }\n}\n",
        ),
    ];
    assert_eq!(
        callers(
            &files,
            "Sources/Kit/HTTP/Fields+Directive.swift#parseDirectives"
        ),
        ["Sources/Kit/Auth/Other.swift:first"]
    );
}

#[test]
fn a_bare_scala_call_reaches_a_trait_its_type_extends() {
    let files = [
        (
            "testkit/api/Factory.scala",
            "package kit.api\n\ntrait Factories {\n  final def withGuiceApp(n: Int): Int = n\n}\n",
        ),
        (
            "app/it/Backend.scala",
            "package app\n\nimport kit.api._\n\ntrait Backend extends Factories {\n  def factory: Int = withGuiceApp(1)\n}\n\ntrait Stray {\n  def other: Int = withGuiceApp(2)\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "testkit/api/Factory.scala#withGuiceApp"),
        ["app/it/Backend.scala:factory"]
    );
}

#[test]
fn a_qualified_call_reaches_a_member_of_a_nested_object() {
    let files = [
        (
            "server/Server.scala",
            "package play.server\n\nobject HttpServer {\n  object Context {\n    def fromContext(c: Int): Int = c\n  }\n}\n",
        ),
        (
            "it/run/Spec.scala",
            "package play.it\n\nimport play.server.HttpServer\n\nclass Spec {\n  def run = HttpServer.Context.fromContext(1)\n  def other = Gem.Context.fromContext(2)\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "server/Server.scala#fromContext"),
        ["it/run/Spec.scala:run"]
    );
}

#[test]
fn a_bare_java_call_reaches_a_method_two_classes_up_in_another_folder() {
    let files = [
        (
            "src/a/std/Std.java",
            "package a.std;\npublic abstract class Std<T> {\n    protected T wrapValue(int p) { return null; }\n}\n",
        ),
        (
            "src/a/std/Base.java",
            "package a.std;\npublic abstract class Base<T> extends Std<T> {}\n",
        ),
        (
            "src/a/jdk/Opt.java",
            "package a.jdk;\nimport a.std.Base;\npublic class Opt extends Base<java.util.Map<?, ?>> {\n    public void go() { wrapValue(1); }\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/a/std/Std.java#wrapValue"),
        ["src/a/jdk/Opt.java:go"]
    );
}

#[test]
fn a_php_static_call_through_an_alias_reaches_the_real_class() {
    let files = [
        (
            "src/Util/Git.php",
            "<?php\nnamespace App\\Util;\nclass Git {\n    public static function restoreLazyFetch($p) {}\n}\n",
        ),
        (
            "src/Repo/Path.php",
            "<?php\nnamespace App\\Repo;\nuse App\\Util\\Git as GitUtil;\nclass Path {\n    public function run() { GitUtil::restoreLazyFetch(1); }\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/Util/Git.php#restoreLazyFetch"),
        ["src/Repo/Path.php:run"]
    );
}

#[test]
fn a_scala_member_import_names_the_object_it_comes_from() {
    let files = [
        (
            "commons/util/Hex.scala",
            "package io.kit.commons.util\n\nobject Hex {\n  def toHexString(b: Int): String = \"x\"\n}\n",
        ),
        (
            "http/auth/Digest.scala",
            "package io.kit.http.auth\n\nimport io.kit.commons.util.Hex.{toHexString, other}\n\nobject Digest {\n  def hash(s: Int): String = toHexString(s)\n}\n",
        ),
        (
            "http/auth/Plain.scala",
            "package io.kit.http.auth\n\nobject Plain {\n  def hash(s: Int): String = toHexString(s)\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "commons/util/Hex.scala#toHexString"),
        ["http/auth/Digest.scala:hash"]
    );
}

#[test]
fn rust_paths_through_a_test_crate_and_a_renamed_crate_resolve() {
    let workspace = [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/cli\", \"crates/grep\"]\n",
        ),
        (
            "crates/cli/Cargo.toml",
            "[package]\nname = \"grep-cli\"\nversion = \"0.1.0\"\n",
        ),
        ("crates/cli/src/lib.rs", "pub fn patterns_from_path() {}\n"),
        (
            "crates/grep/Cargo.toml",
            "[package]\nname = \"grep\"\nversion = \"0.1.0\"\n",
        ),
        (
            "crates/grep/src/lib.rs",
            "pub extern crate grep_cli as cli;\n",
        ),
        (
            "app/run/main.rs",
            "fn run() {\n    grep::cli::patterns_from_path();\n}\n",
        ),
    ];
    assert_eq!(
        callers(&workspace, "crates/cli/src/lib.rs#patterns_from_path"),
        ["app/run/main.rs:run"]
    );
    let tests = [
        (
            "Cargo.toml",
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n\n[[test]]\nname = \"all\"\npath = \"tests/tests.rs\"\n",
        ),
        ("src/lib.rs", "pub fn noop() {}\n"),
        ("tests/tests.rs", "mod util;\nmod feature;\n"),
        ("tests/util.rs", "pub fn is_cross() -> bool {\n    false\n}\n"),
        (
            "tests/feature.rs",
            "fn check() {\n    let _ = crate::util::is_cross();\n}\n",
        ),
    ];
    assert_eq!(
        callers(&tests, "tests/util.rs#is_cross"),
        ["tests/feature.rs:check"]
    );
}
