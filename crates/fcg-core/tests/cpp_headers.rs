//! C and C++ calls that reach a definition through a header, each beside a same-named decoy.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// The functions that call each `file#symbol` target, as `file:function`. Includes are left out.
fn callers(files: &[(&str, &str)], targets: &[&str]) -> Vec<Vec<String>> {
    let dir = tempdir().unwrap();
    for (rel, content) in files {
        let full = dir.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();
    targets
        .iter()
        .map(|target| {
            let Ok((hits, _)) = engine.impact(target, ImpactDirection::Callers, 1, true) else {
                return Vec::new();
            };
            let mut found: Vec<String> = hits
                .into_iter()
                .filter(|hit| !hit.symbol.ends_with("pp") && !hit.symbol.ends_with(".ts"))
                .map(|hit| format!("{}:{}", hit.file_path, hit.symbol))
                .collect();
            found.sort();
            found.dedup();
            found
        })
        .collect()
}

#[test]
fn only_a_definition_that_includes_the_declaring_header_is_linked() {
    let found = callers(
        &[
            ("inc/svc.hpp", "void helper();\n"),
            (
                "src/svc.cpp",
                "#include \"../inc/svc.hpp\"\nvoid helper() {}\n",
            ),
            ("other/a.cpp", "static void helper() {}\n"),
            ("other/b.cpp", "void helper() {}\n"),
            (
                "app/main.cpp",
                "#include \"../inc/svc.hpp\"\nvoid go() { helper(); }\n",
            ),
        ],
        &[
            "src/svc.cpp#helper",
            "other/a.cpp#helper",
            "other/b.cpp#helper",
        ],
    );
    assert_eq!(found[0], ["app/main.cpp:go"]);
    assert_eq!(found[1], Vec::<String>::new());
    assert_eq!(found[2], Vec::<String>::new());
}

#[test]
fn namespaces_reach_unqualified_nested_and_using_calls() {
    let found = callers(
        &[
            (
                "inc/svc.hpp",
                "namespace a { namespace b { void deep(); } }\nnamespace ns { void helper(); void other(); }\n",
            ),
            (
                "src/svc.cpp",
                "#include \"../inc/svc.hpp\"\nnamespace a { namespace b { void deep() {} } }\nnamespace ns { void helper() {} void other() {} }\n",
            ),
            (
                "app/inside.cpp",
                "#include \"../inc/svc.hpp\"\nnamespace ns { void inside() { helper(); } }\n",
            ),
            (
                "app/using.cpp",
                "#include \"../inc/svc.hpp\"\nusing namespace ns;\nvoid used() { other(); }\n",
            ),
            (
                "app/nested.cpp",
                "#include \"../inc/svc.hpp\"\nvoid nested() { a::b::deep(); }\n",
            ),
            (
                "app/outside.cpp",
                "#include \"../inc/svc.hpp\"\nvoid outside() { helper(); }\n",
            ),
        ],
        &["src/svc.cpp#helper", "src/svc.cpp#other", "src/svc.cpp#deep"],
    );
    assert_eq!(found[0], ["app/inside.cpp:inside"]);
    assert_eq!(found[1], ["app/using.cpp:used"]);
    assert_eq!(found[2], ["app/nested.cpp:nested"]);
}

#[test]
fn a_header_included_through_another_header_declares_too() {
    let found = callers(
        &[
            ("inc/svc.hpp", "void helper();\n"),
            ("inc/all.hpp", "#include \"svc.hpp\"\n"),
            (
                "src/svc.cpp",
                "#include \"../inc/all.hpp\"\nvoid helper() {}\n",
            ),
            (
                "app/main.cpp",
                "#include \"../inc/all.hpp\"\nvoid go() { helper(); }\n",
            ),
        ],
        &["src/svc.cpp#helper"],
    );
    assert_eq!(found[0], ["app/main.cpp:go"]);
}

#[test]
fn member_fields_declared_below_or_in_a_header_type_their_calls() {
    let found = callers(
        &[
            ("inc/svc.hpp", "class Svc { public: void run(); };\n"),
            (
                "src/svc.cpp",
                "#include \"../inc/svc.hpp\"\nvoid Svc::run() {}\n",
            ),
            ("other/decoy.cpp", "struct Decoy { void run() {} };\n"),
            (
                "app/below.cpp",
                "#include \"../inc/svc.hpp\"\nclass Below { void go() { this->svc_.run(); } Svc svc_; };\n",
            ),
            (
                "app/app.hpp",
                "#include \"../inc/svc.hpp\"\nclass App { void start(); Svc svc_; };\n",
            ),
            (
                "app/app.cpp",
                "#include \"app.hpp\"\nvoid App::start() { svc_.run(); }\n",
            ),
        ],
        &["src/svc.cpp#run", "other/decoy.cpp#run"],
    );
    assert_eq!(found[0], ["app/app.cpp:start", "app/below.cpp:go"]);
    assert_eq!(found[1], Vec::<String>::new());
}

#[test]
fn a_member_hides_a_header_function_of_the_same_name() {
    let found = callers(
        &[
            ("inc/svc.hpp", "void run();\n"),
            (
                "src/svc.cpp",
                "#include \"../inc/svc.hpp\"\nvoid run() {}\n",
            ),
            (
                "app/app.hpp",
                "#include \"../inc/svc.hpp\"\nclass App { void run(); void go(); };\n",
            ),
            ("app/run.cpp", "#include \"app.hpp\"\nvoid App::run() {}\n"),
            (
                "app/go.cpp",
                "#include \"app.hpp\"\nvoid App::go() { run(); }\n",
            ),
        ],
        &["src/svc.cpp#run"],
    );
    assert_eq!(found[0], Vec::<String>::new());
}

#[test]
fn optional_and_multi_line_this_chains_stay_typed() {
    let found = callers(
        &[
            ("svc.ts", "export class Svc { run() {} }\n"),
            ("decoy.ts", "export class Decoy { run() {} }\n"),
            (
                "app.ts",
                "import { Svc } from './svc';\nimport { Decoy } from './decoy';\nexport class App {\n  constructor(private svc: Svc) {}\n  maybe() { this?.svc.run(); }\n  split() {\n    this\n      .svc.run();\n  }\n}\n",
            ),
        ],
        &["svc.ts#run", "decoy.ts#run"],
    );
    assert_eq!(found[0], ["app.ts:maybe", "app.ts:split"]);
    assert_eq!(found[1], Vec::<String>::new());
}

#[test]
fn a_c_file_that_uses_cpp_words_as_names_is_still_read_as_c() {
    let found = callers(
        &[
            (
                "kw.c",
                "static void helper_fn(void) {}\nvoid run_dev(struct dev *d) {\n    class = d->kind;\n    helper_fn();\n}\n",
            ),
            // The macro leaves errors in both grammars, so only their size tells them apart.
            (
                "macro.c",
                "static void other_fn(void) {}\nvoid run_macro(void) {\n    FOREACH(int typename, list) int new = 2;\n    class = new;\n    other_fn();\n}\n",
            ),
        ],
        &["kw.c#helper_fn", "macro.c#other_fn"],
    );
    assert_eq!(found[0], ["kw.c:run_dev"]);
    assert_eq!(found[1], ["macro.c:run_macro"]);
}

#[test]
fn a_header_with_classes_is_read_as_cpp_despite_an_unknown_macro() {
    let found = callers(
        &[(
            "db/table.h",
            "class Table {\n public:\n  void Open() { Shut(); }\n  void Shut() {}\n  int count_ GUARDED_BY(mu_);\n};\n",
        )],
        &["db/table.h#Shut"],
    );
    assert_eq!(found[0], ["db/table.h:Open"]);
}
