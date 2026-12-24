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
fn a_function_in_a_merged_object_literal_is_a_method_of_its_target() {
    let source = "_.extend(History.prototype, {\n  getFragment: function () {},\n  navigate: function () { return this.getFragment(); },\n});\n";
    let files = [("history.js", source)];
    assert_eq!(callers(&files, "getFragment"), ["history.js:navigate"]);
}

#[test]
fn a_function_hung_on_this_at_the_top_of_a_script_is_global() {
    let files = [
        (
            "test/setup.js",
            "this.createFixture = function () {};\nwindow.resetFixture = function () {};\n",
        ),
        (
            "test/unit.js",
            "function run() {\n  createFixture();\n  resetFixture();\n}\n",
        ),
    ];
    assert_eq!(callers(&files, "createFixture"), ["test/unit.js:run"]);
    assert_eq!(callers(&files, "resetFixture"), ["test/unit.js:run"]);
}

#[test]
fn a_build_folder_the_projects_scripts_run_is_source() {
    let run = "export default function readStamp() {}\n";
    let caller =
        "import readStamp from \"./stamp.js\";\nexport function build() { readStamp(); }\n";
    let manifest = "{\"scripts\":{\"build\":\"node ./build/run.js\"}}";
    let files = [
        (".gitignore", "/dist\n"),
        ("package.json", manifest),
        ("build/stamp.js", run),
        ("build/run.js", caller),
    ];
    assert_eq!(callers(&files, "readStamp"), ["build/run.js:build"]);
    assert!(callers(&[files[2], files[3]], "readStamp").is_empty());
}

#[test]
fn a_scala_self_type_gives_a_trait_those_members() {
    let base =
        "trait Assertions {\n  def assertDone(): Unit = ()\n}\nobject Tracing {\n  def isOurs(): Boolean = true\n}\n";
    let users = "trait Platform { this: Assertions =>\n  def check(): Unit = assertDone()\n}\nclass Tracer {\n  self: Tracing.type =>\n  def trace(): Boolean = isOurs()\n}\n";
    let files = [("Base.scala", base), ("Platform.scala", users)];
    assert_eq!(callers(&files, "assertDone"), ["Platform.scala:check"]);
    assert_eq!(callers(&files, "isOurs"), ["Platform.scala:trace"]);
}

#[test]
fn a_method_passed_alone_to_extend_belongs_to_the_object_extended() {
    let core = "Box.fn = Box.prototype = {\n  pushStack: function () {},\n};\n";
    let plugin = "Box.fn.extend({\n  wrap: function () { return this.pushStack(); },\n});\n";
    let files = [("core.js", core), ("plugin.js", plugin)];
    assert_eq!(callers(&files, "pushStack"), ["plugin.js:wrap"]);
}

#[test]
fn a_call_on_a_named_object_reaches_its_member_past_a_copy_kept_in_tests() {
    let member = "Lib.parseText = function () {};\n";
    let spec = "function check() {\n  Lib.parseText();\n}\n";
    let files = [
        ("src/parse.js", member),
        ("test/data/lib-1.0.js", member),
        ("test/unit.js", spec),
    ];
    assert_eq!(
        callers(&files, "src/parse.js#parseText"),
        ["test/unit.js:check"]
    );
}
