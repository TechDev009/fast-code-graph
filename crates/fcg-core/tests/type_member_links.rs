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

#[test]
fn a_go_import_of_a_versioned_module_binds_the_package_name() {
    let files = [
        ("go.mod", "module github.com/kit/mux/v5\n"),
        ("context.go", "package mux\n\nfunc RouteContext() {}\n"),
        (
            "middleware/clean.go",
            "package middleware\n\nimport \"github.com/kit/mux/v5\"\n\nfunc Clean() {\n\tmux.RouteContext()\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "context.go#RouteContext"),
        ["middleware/clean.go:Clean"]
    );
}

#[test]
fn a_cpp_function_defined_in_an_included_header_is_reached_by_name() {
    let files = [
        (
            "include/kit/match.h",
            "#pragma once\nnamespace kit {\ninline int StrCaseEq(int a) { return a; }\n}\n",
        ),
        (
            "test/inside.cc",
            "#include \"kit/match.h\"\nnamespace kit {\nnamespace detail {\nint Inside() { return StrCaseEq(1); }\n}\n}\n",
        ),
        (
            "test/imported.cc",
            "#include \"kit/match.h\"\nusing ::kit::StrCaseEq;\nint Imported() { return StrCaseEq(2); }\n",
        ),
    ];
    assert_eq!(
        callers(&files, "include/kit/match.h#StrCaseEq"),
        ["test/imported.cc:Imported", "test/inside.cc:Inside"]
    );
}

#[test]
fn a_lone_scala_method_is_a_weak_match_across_folders() {
    let files = [
        (
            "core/Api.scala",
            "package kit\n\ntrait Api {\n  def asStreamUnsafe(s: Int): Int = s\n}\n",
        ),
        (
            "test/Stub.scala",
            "package kit.test\n\nclass Stub {\n  def run(): Int = make().asStreamUnsafe(1)\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "core/Api.scala#asStreamUnsafe"),
        ["test/Stub.scala:run?"]
    );
}

#[test]
fn a_java_builder_chain_is_followed_by_what_each_step_returns() {
    let files = [
        (
            "src/kit/TypeSpec.java",
            "package kit;\npublic final class TypeSpec {\n  public static Builder classBuilder(String n) { return new Builder(); }\n  public static final class Builder {\n    public Builder addDoc(String d) { return this; }\n    public Builder addTypes(Object o) { return this; }\n  }\n}\n",
        ),
        (
            "src/kit/Other.java",
            "package kit;\npublic final class Other {\n  public static final class Registry {\n    public void addTypes(Object o) {}\n  }\n}\n",
        ),
        (
            "app/use/Use.java",
            "package use;\nimport kit.TypeSpec;\npublic class Use {\n  public void go() { TypeSpec.classBuilder(\"x\").addDoc(\"d\").addTypes(null); }\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/kit/TypeSpec.java#addTypes"),
        ["app/use/Use.java:go"]
    );
    assert!(callers(&files, "src/kit/Other.java#addTypes").is_empty());
}

#[test]
fn calls_inside_an_evaluated_ruby_heredoc_are_calls() {
    let files = [
        (
            "lib/kit/store.rb",
            "module Kit\n  class Store\n    def write_identifier\n    end\n  end\nend\n",
        ),
        (
            "lib/kit/mount.rb",
            "module Kit\n  module Mount\n    def mount(column)\n      class_eval <<-RUBY, __FILE__, __LINE__ + 1\n        def store_#{column}\n          holder(:#{column}).write_identifier\n        end\n      RUBY\n    end\n\n    def help\n      puts <<~TEXT\n        holder.write_identifier\n      TEXT\n    end\n  end\nend\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lib/kit/store.rb#write_identifier"),
        ["lib/kit/mount.rb:mount?"]
    );
}

#[test]
fn a_scala_generic_or_qualified_supertype_is_inherited() {
    let files = [
        (
            "core/Base.scala",
            "package kit\n\ntrait Base[T] {\n  def transformObject(t: T): T = t\n}\n",
        ),
        (
            "json/Impl.scala",
            "package kit.json\n\nobject Impl extends kit.Base[Int] {\n  def run(): Int = transformObject(1)\n}\n",
        ),
        (
            "text/Plain.scala",
            "package kit.text\n\nclass Plain extends kit.Loader {\n  def go(): Int = loadEverything(1)\n}\n",
        ),
        (
            "core/Loader.scala",
            "package kit\n\ntrait Loader {\n  def loadEverything(n: Int): Int = n\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "core/Base.scala#transformObject"),
        ["json/Impl.scala:run"]
    );
    assert_eq!(
        callers(&files, "core/Loader.scala#loadEverything"),
        ["text/Plain.scala:go"]
    );
}

#[test]
fn a_call_on_a_scala_package_reaches_its_package_object() {
    let files = [
        (
            "ujson/src/ujson/package.scala",
            "package object ujson {\n  def reformat(s: String): String = s\n}\n",
        ),
        (
            "test/JsonTests.scala",
            "object JsonTests {\n  def run(): String = ujson.reformat(\"x\")\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "ujson/src/ujson/package.scala#reformat"),
        ["test/JsonTests.scala:run"]
    );
}

#[test]
fn a_rust_field_of_self_is_called_on_its_declared_type() {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod io;\nmod conn;\nmod other;\n"),
        (
            "src/io.rs",
            "pub struct Buffered<T>(T);\nimpl<T> Buffered<T> {\n    pub fn consume(&mut self) {}\n}\n",
        ),
        (
            "src/other.rs",
            "pub struct Queue;\nimpl Queue {\n    pub fn consume(&mut self) {}\n}\n",
        ),
        (
            "src/conn.rs",
            "use crate::io::Buffered;\npub struct Conn<I> {\n    io: Box<Buffered<I>>,\n}\nimpl<I> Conn<I> {\n    fn go(&mut self) {\n        self.io.consume();\n    }\n}\n",
        ),
    ];
    assert_eq!(callers(&files, "src/io.rs#consume"), ["src/conn.rs:go"]);
    assert!(callers(&files, "src/other.rs#consume").is_empty());
}

#[test]
fn javascript_functions_carried_by_an_object_or_exported_by_property_are_linked() {
    let files = [
        (
            "lib/app.js",
            "function printRoutes () {}\nfunction hiddenHelper () {}\nconst app = { printRoutes }\nmodule.exports = app\n",
        ),
        (
            "test/helper.js",
            "module.exports.getLoopbackHost = async () => 'x'\n",
        ),
        (
            "test/use.js",
            "const helper = require('./helper')\nfunction run (server) {\n  server.printRoutes()\n  server.hiddenHelper()\n  helper.getLoopbackHost()\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lib/app.js#printRoutes"),
        ["test/use.js:run?"]
    );
    assert!(callers(&files, "lib/app.js#hiddenHelper").is_empty());
    assert_eq!(
        callers(&files, "test/helper.js#getLoopbackHost"),
        ["test/use.js:run"]
    );
}

#[test]
fn an_expect_chain_calls_the_repositorys_own_matcher() {
    let files = [
        (
            "test/matchers.ts",
            "import { expect } from 'vitest'\nexpect.extend({\n  async toBeValidDocument(received: unknown) {\n    return { pass: true }\n  },\n})\n",
        ),
        (
            "test/use.ts",
            "import { expect } from 'vitest'\nexport async function run(doc: unknown) {\n  await expect(doc).not.toBeValidDocument()\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "test/matchers.ts#toBeValidDocument"),
        ["test/use.ts:run?"]
    );
}

#[test]
fn a_build_folder_of_sources_and_a_source_export_condition_are_read() {
    let files = [
        (
            "www/package.json",
            "{\"name\": \"www\", \"exports\": {\"./kit\": {\"__source__\": \"./src/public/kit.ts\", \"default\": \"./dist/kit.js\"}}}",
        ),
        ("www/build/files.ts", "export function siteFiles() {}\n"),
        (
            "www/vite.config.ts",
            "import { siteFiles } from './build/files'\nexport function config() {\n  siteFiles()\n}\n",
        ),
        ("www/src/load.ts", "export function loadThings() {}\n"),
        ("www/src/public/kit.ts", "export { loadThings } from '../load'\n"),
        (
            "app/run.ts",
            "import { loadThings } from 'www/kit'\nexport function run() {\n  loadThings()\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "www/build/files.ts#siteFiles"),
        ["www/vite.config.ts:config"]
    );
    assert_eq!(
        callers(&files, "www/src/load.ts#loadThings"),
        ["app/run.ts:run"]
    );
}

#[test]
fn kotlin_members_are_inherited_and_a_lone_name_is_a_weak_match() {
    let files = [
        (
            "src/Base.kt",
            "package kit\n\nabstract class Base<T> {\n    protected fun styleTitle(t: String) = t\n    fun findTheRoot() = 1\n}\n",
        ),
        (
            "other/Fancy.kt",
            "package kit.md\n\nimport kit.Base\n\nclass Fancy : Base<Int>() {\n    fun run() { styleTitle(\"x\") }\n}\n",
        ),
        (
            "other/Use.kt",
            "package kit.use\n\nfun go() {\n    current.findTheRoot()\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/Base.kt#styleTitle"),
        ["other/Fancy.kt:run"]
    );
    assert_eq!(
        callers(&files, "src/Base.kt#findTheRoot"),
        ["other/Use.kt:go?"]
    );
}

#[test]
fn a_value_read_from_a_declared_type_is_not_outside_the_repository() {
    let files = [
        (
            "core/Configuration.scala",
            "package kit\n\ncase class Configuration(tag: String) {\n  def withDiscriminator(d: String): Configuration = copy(tag = d)\n}\n",
        ),
        (
            "tests/Suite.scala",
            "package kit.tests\n\nclass Suite {\n  def run(): Unit = {\n    val c = Configuration.default.withDiscriminator(\"t\")\n  }\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "core/Configuration.scala#withDiscriminator"),
        ["tests/Suite.scala:run?"]
    );
}

#[test]
fn a_package_object_may_sit_in_a_file_of_its_own_name() {
    let files = [
        (
            "src/io/extras.scala",
            "package io\n\npackage object extras {\n  def sanitize(s: String): String = s\n}\n",
        ),
        (
            "test/ExtrasSpec.scala",
            "object ExtrasSpec {\n  def run(): String = extras.sanitize(\"x\")\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/io/extras.scala#sanitize"),
        ["test/ExtrasSpec.scala:run"]
    );
}
