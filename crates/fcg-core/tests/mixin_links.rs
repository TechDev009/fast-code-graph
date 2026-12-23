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

#[test]
fn a_packages_own_tsconfig_names_its_aliases() {
    let files = [
        (
            "packages/kit/tsconfig.base.json",
            r#"{"compilerOptions": {"paths": {"@internal/*": ["./src/*"]}}}"#,
        ),
        (
            "packages/kit/tsconfig.json",
            r#"{"extends": "./tsconfig.base.json"}"#,
        ),
        ("packages/kit/src/escape.ts", SOURCE),
        (
            "packages/kit/src/tests/use.ts",
            "import { escapeThing } from '@internal/escape'\nexport function show() {\n  return escapeThing('a')\n}\n",
        ),
        (
            "packages/other/use.ts",
            "import { escapeThing } from '@internal/escape'\nexport function stray() {\n  return escapeThing('a')\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "packages/kit/src/escape.ts#escapeThing"),
        ["packages/kit/src/tests/use.ts:show"]
    );
}

#[test]
fn an_unbuilt_subpath_export_is_found_in_the_source() {
    let files = [
        (
            "packages/kit/package.json",
            r#"{"name": "@x/kit", "exports": {"./react": {"import": "./dist/react/kit-react.modern.mjs"}}}"#,
        ),
        ("packages/kit/src/react/index.ts", "export * from './escape'\n"),
        ("packages/kit/src/react/escape.ts", SOURCE),
        (
            "app/use.ts",
            "import { escapeThing } from '@x/kit/react'\nexport function show() {\n  return escapeThing('a')\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "packages/kit/src/react/escape.ts#escapeThing"),
        ["app/use.ts:show"]
    );
}

const HELPERS: &str = "module Lib\n  module StubHelp\n    def stub_the_thing(name)\n      name\n    end\n  end\nend\n";

#[test]
fn a_spec_reaches_a_helper_that_rspec_mixes_in() {
    let files = [
        ("spec/support/helpers.rb", HELPERS),
        (
            "spec/spec_helper.rb",
            "RSpec.configure do |config|\n  config.include Lib::StubHelp\nend\n",
        ),
        (
            "spec/lib/thing_spec.rb",
            "describe 'thing' do\n  it 'stubs' do\n    stub_the_thing('a')\n  end\nend\n",
        ),
        ("lib/plain.rb", "def run\n  stub_the_thing('a')\nend\n"),
    ];
    assert_eq!(
        callers(&files, "spec/support/helpers.rb#stub_the_thing"),
        ["spec/lib/thing_spec.rb:spec/lib/thing_spec.rb"]
    );
}

#[test]
fn a_bare_ruby_call_reaches_a_module_its_class_includes() {
    let files = [
        ("lib/helpers/help.rb", HELPERS),
        (
            "lib/a/user.rb",
            "module Lib\n  class User\n    include Lib::StubHelp\n    def show\n      stub_the_thing('a')\n    end\n  end\nend\n",
        ),
        (
            "lib/b/stranger.rb",
            "module Lib\n  class Stranger\n    def show\n      stub_the_thing('a')\n    end\n  end\nend\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lib/helpers/help.rb#stub_the_thing"),
        ["lib/a/user.rb:show"]
    );
}

#[test]
fn a_value_built_from_a_qualified_ruby_class_reaches_its_method() {
    let files = [
        (
            "lib/cookie_jar.rb",
            "module Lib\n  class CookieJar\n    def add_all(x)\n      x\n    end\n  end\nend\n",
        ),
        (
            "lib/request.rb",
            "module Lib\n  class Request\n    def headers\n      jar = Lib::CookieJar.new\n      jar.add_all('a')\n    end\n  end\nend\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lib/cookie_jar.rb#add_all"),
        ["lib/request.rb:headers"]
    );
}

#[test]
fn a_gems_module_is_not_the_repositorys_module_of_that_name() {
    let files = [
        (
            "lib/methods.rb",
            "module Lib\n  module Methods\n    def build_thing\n      1\n    end\n  end\nend\n",
        ),
        (
            "spec/spec_helper.rb",
            "RSpec.configure do |config|\n  config.include FactoryGem::Methods\nend\n",
        ),
        (
            "spec/a/thing_spec.rb",
            "describe 'thing' do\n  it 'builds' do\n    build_thing\n    build_thing(1)\n  end\nend\n",
        ),
    ];
    assert!(callers(&files, "lib/methods.rb#build_thing").is_empty());
}
