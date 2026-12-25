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
fn a_require_of_a_folder_loads_its_package_main() {
    let files = [
        ("package.json", "{\"main\":\"lib/application.js\"}"),
        (
            "lib/application.js",
            "module.exports = class Application {\n  createContext() {}\n}\n",
        ),
        (
            "tests/unit/use.js",
            "const Koa = require('../..')\nfunction run() {\n  const app = new Koa()\n  app.createContext()\n}\n",
        ),
    ];
    assert_eq!(callers(&files, "createContext"), ["tests/unit/use.js:run"]);
}

#[test]
fn an_exported_class_expression_owns_its_methods() {
    let files = [
        (
            "lib/application.js",
            "module.exports = class Application {\n  listen() { this.createContext() }\n  createContext() {}\n}\n",
        ),
        (
            "tests/unit/use.js",
            "const Koa = require('../../lib/application')\nfunction run() {\n  new Koa().createContext()\n}\nfunction held() {\n  const app = new Koa()\n  app.createContext()\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "createContext"),
        [
            "lib/application.js:listen",
            "tests/unit/use.js:held",
            "tests/unit/use.js:run?"
        ]
    );
}

#[test]
fn a_swift_generic_constructor_types_its_variable() {
    let files = [
        (
            "Sources/Kit/Builder.swift",
            "struct Builder<T> {\n  func addEntry(_ v: T) {}\n}\n",
        ),
        (
            "Tests/KitTests/Use.swift",
            "func run() {\n  let builder = Builder<String>()\n  builder.addEntry(\"1\")\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "addEntry"),
        ["Tests/KitTests/Use.swift:run"]
    );
}

#[test]
fn a_swift_leading_dot_call_reaches_the_one_static_func_of_that_name() {
    let kit = "struct Address {\n  static func hostname(_ h: String) -> Self { .init() }\n  func describe() {}\n}\n";
    let other = "struct Policy {\n  static func seconds(_ n: Int) -> Self { .init() }\n}\n";
    let users = "func run() {\n  connect(to: .hostname(\"a\"))\n  wait(.seconds(1))\n}\n";
    let files = [
        ("Sources/Kit/Address.swift", kit),
        ("Sources/Kit/Policy.swift", other),
        ("Sources/App/Use.swift", users),
    ];
    assert_eq!(callers(&files, "hostname"), ["Sources/App/Use.swift:run"]);
    // Too short to tell from the standard library's.
    assert!(!callers(&files, "seconds").contains(&"Sources/App/Use.swift:run".to_owned()));
}

#[test]
fn this_in_an_object_literal_is_the_object() {
    let files = [(
        "lib/response.js",
        "module.exports = {\n  flush() {\n    this.removeHeaders()\n  },\n  removeHeaders() {}\n}\n",
    )];
    assert_eq!(callers(&files, "removeHeaders"), ["lib/response.js:flush"]);
}

#[test]
fn a_call_on_ctx_reaches_what_the_context_module_delegates() {
    let files = [
        (
            "lib/context.js",
            "const delegate = require('delegates')\nconst proto = module.exports = {}\ndelegate(proto, 'response')\n  .method('redirect')\n  .method('flushHeaders')\n  .access('body')\n",
        ),
        (
            "lib/response.js",
            "module.exports = {\n  redirect() {},\n  flushHeaders() {}\n}\n",
        ),
        (
            "lib/use.js",
            "function handler(ctx) {\n  ctx.redirect()\n}\nfunction other(res) {\n  res.redirect()\n}\n",
        ),
    ];
    assert_eq!(callers(&files, "redirect"), ["lib/use.js:handler"]);
}

#[test]
fn a_php_enum_and_a_trait_named_test_are_ordinary_types() {
    let files = [
        (
            "src/Unit.php",
            "<?php\nenum Unit: string\n{\n    case Day = 'day';\n    public static function nameIfUnit($u) { return $u; }\n}\n",
        ),
        (
            "src/Test.php",
            "<?php\ntrait Test\n{\n    protected function mockParameters($t) {}\n}\n",
        ),
        (
            "src/Creator.php",
            "<?php\ntrait Creator\n{\n    public function make($t)\n    {\n        $this->mockParameters(Unit::nameIfUnit($t));\n    }\n}\n",
        ),
        (
            "src/Date.php",
            "<?php\ntrait Date\n{\n    use Creator;\n    use Test;\n}\n",
        ),
    ];
    assert_eq!(callers(&files, "nameIfUnit"), ["src/Creator.php:make"]);
    assert_eq!(callers(&files, "mockParameters"), ["src/Creator.php:make"]);
}
