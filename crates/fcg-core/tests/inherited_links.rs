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

const SOURCE: &str = "export function escapeThing(s: string) {\n  return s\n}\n";
const USE: &str = "import { escapeThing } from '@x/shared'\nexport function show() {\n  return escapeThing('a')\n}\n";

#[test]
fn a_path_alias_may_have_its_star_in_the_middle() {
    let files = [
        (
            "tsconfig.json",
            r#"{"compilerOptions": {"paths": {"@x/*": ["./packages/*/src"]}}}"#,
        ),
        ("packages/shared/src/index.ts", SOURCE),
        (
            "packages/other/src/index.ts",
            "export function escapeThing(s: string) {\n  return ''\n}\n",
        ),
        ("packages/app/src/use.ts", USE),
    ];
    assert_eq!(
        callers(&files, "packages/shared/src/index.ts#escapeThing"),
        ["packages/app/src/use.ts:show"]
    );
    assert!(callers(&files, "packages/other/src/index.ts#escapeThing").is_empty());
}

#[test]
fn exports_of_unbuilt_files_leave_the_source_entry() {
    let files = [
        (
            "packages/shared/package.json",
            r#"{"name": "@x/shared", "exports": {".": {"import": "./dist/shared.esm-bundler.js"}}}"#,
        ),
        ("packages/shared/src/index.ts", "export * from './escape'\n"),
        ("packages/shared/src/escape.ts", SOURCE),
        ("packages/app/src/use.ts", USE),
    ];
    assert_eq!(
        callers(&files, "packages/shared/src/escape.ts#escapeThing"),
        ["packages/app/src/use.ts:show"]
    );
}

const BASE_JS: &str = "export default class Base {\n  helperThing() {\n    return 1\n  }\n}\n";

#[test]
fn a_this_call_reaches_the_method_of_an_imported_parent_class() {
    let files = [
        ("base.js", BASE_JS),
        (
            "child.js",
            "import Base from './base.js'\nexport default class Child extends Base {\n  draw() {\n    return this.helperThing()\n  }\n}\n",
        ),
        (
            "stray.js",
            "export default class Stray {\n  draw() {\n    return this.helperThing()\n  }\n}\n",
        ),
    ];
    assert_eq!(callers(&files, "base.js#helperThing"), ["child.js:draw"]);
}

const RUBY_BASE: &str = "module Lib\n  class Base\n    class << self\n      def translate_thing(key)\n        key\n      end\n    end\n  end\nend\n";

#[test]
fn a_bare_ruby_call_reaches_the_method_of_a_parent_class() {
    let files = [
        ("lib/base.rb", RUBY_BASE),
        (
            "lib/books/dune.rb",
            "module Lib\n  class Dune < Base\n    class << self\n      def quote\n        translate_thing('x')\n      end\n    end\n  end\nend\n",
        ),
        (
            "lib/books/record.rb",
            "module Lib\n  class Record < Gem::Base\n    def quote\n      translate_thing('x')\n    end\n  end\nend\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lib/base.rb#translate_thing"),
        ["lib/books/dune.rb:quote"]
    );
}

#[test]
fn a_qualified_ruby_constant_names_the_class_it_calls() {
    let files = [
        (
            "lib/internet.rb",
            "module Lib\n  class Internet\n    def self.user_name_thing\n      'a'\n    end\n  end\nend\n",
        ),
        (
            "lib/social.rb",
            "module Lib\n  class Social\n    def self.handle\n      Lib::Internet.user_name_thing\n    end\n  end\nend\n",
        ),
        (
            "lib/other.rb",
            "module Lib\n  class Other\n    def self.handle\n      Gem::Internet.user_name_thing\n    end\n  end\nend\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lib/internet.rb#user_name_thing"),
        ["lib/social.rb:handle"]
    );
}
