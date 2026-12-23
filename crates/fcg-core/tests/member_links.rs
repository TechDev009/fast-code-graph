//! C# members, CommonJS `require` bindings and Kotlin packages, each beside a same-named decoy.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// The files whose functions call `target` with a firm (not guessed) link.
fn firm_callers(files: &[(&str, String)], target: &str) -> Vec<String> {
    let dir = tempdir().unwrap();
    for (rel, content) in files {
        let full = dir.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();
    let (hits, _) = engine
        .impact(target, ImpactDirection::Callers, 1, true)
        .unwrap();
    let mut found: Vec<String> = hits
        .into_iter()
        .filter(|hit| hit.score >= 0.5 && !hit.symbol.ends_with(".js"))
        .map(|hit| hit.file_path)
        .collect();
    found.sort();
    found.dedup();
    found
}

fn class(head: &str, body: &str) -> String {
    format!("namespace App {{ public {head} {{ {body} }} }}\n")
}

const RUN: &str = "public void Run() {}";

#[test]
fn csharp_members_reach_their_own_type() {
    let cases = [
        ("parameter", class("class A", "void X(Bar b) { b.Run(); }")),
        (
            "field",
            class("class A", "private Bar _b; void X() { _b.Run(); }"),
        ),
        (
            "nullable field",
            class("class A", "private Bar? _b; void X() { _b.Run(); }"),
        ),
        (
            "property",
            class(
                "class A",
                "public Bar B { get; set; } void X() { B.Run(); }",
            ),
        ),
        (
            "primary constructor",
            class("class A(Bar b)", "void X() { b.Run(); }"),
        ),
        (
            "field declared after use",
            class("class A", "void X() { _b.Run(); } Bar _b;"),
        ),
    ];
    let mut failed = Vec::new();
    for (label, caller) in cases {
        let files = [
            ("right/Bar.cs", class("class Bar", RUN)),
            ("wrong/Other.cs", class("class Other", RUN)),
            ("app/A.cs", caller),
        ];
        let right = firm_callers(&files, "right/Bar.cs#Run");
        let wrong = firm_callers(&files, "wrong/Other.cs#Run");
        if right != ["app/A.cs"] || !wrong.is_empty() {
            failed.push((label, right, wrong));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn a_bare_csharp_call_reaches_a_base_class_or_another_partial_part() {
    let cases = [
        (
            "inherited",
            "class Base",
            class("class A : Base", "void X() { Run(); }"),
        ),
        (
            "partial",
            "partial class A",
            class("partial class A", "void X() { Run(); }"),
        ),
        (
            "this on a partial part",
            "partial class A",
            class("partial class A", "void X() { this.Run(); }"),
        ),
    ];
    let mut failed = Vec::new();
    for (label, declared, caller) in cases {
        let files = [
            ("right/Part.cs", class(declared, RUN)),
            ("wrong/Other.cs", class("class Other", RUN)),
            ("app/A.cs", caller),
        ];
        let right = firm_callers(&files, "right/Part.cs#Run");
        let wrong = firm_callers(&files, "wrong/Other.cs#Run");
        if right != ["app/A.cs"] || !wrong.is_empty() {
            failed.push((label, right, wrong));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn a_require_binding_reaches_the_required_module() {
    let module = "function doWork() {}\nmodule.exports = { doWork };\n";
    let cases = [
        (
            "whole module",
            "const x = require('../right/foo');\nfunction go() { x.doWork(); }\n",
        ),
        (
            "destructured",
            "const { doWork } = require('../right/foo');\nfunction go() { doWork(); }\n",
        ),
        (
            "renamed",
            "const { doWork: run } = require('../right/foo');\nfunction go() { run(); }\n",
        ),
        (
            "one member",
            "const run = require('../right/foo').doWork;\nfunction go() { run(); }\n",
        ),
    ];
    let mut failed = Vec::new();
    for (label, caller) in cases {
        let files = [
            ("right/foo.js", module.to_owned()),
            ("wrong/bar.js", module.to_owned()),
            ("app/main.js", caller.to_owned()),
        ];
        let right = firm_callers(&files, "right/foo.js#doWork");
        let wrong = firm_callers(&files, "wrong/bar.js#doWork");
        if right != ["app/main.js"] || !wrong.is_empty() {
            failed.push((label, right, wrong));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A declaration in package `a.b`, its namesake in `c.other`, and a caller.
fn kotlin(declared: &str, path: &str, caller: &str) -> Vec<(&'static str, String)> {
    let path: &'static str = match path {
        "same package" => "core/src/jvmMain/A.kt",
        _ => "app/src/A.kt",
    };
    vec![
        (
            "core/src/commonMain/Fns.kt",
            format!("package a.b\n{declared}\n"),
        ),
        ("m3/src/Other.kt", format!("package c.other\n{declared}\n")),
        (path, caller.to_owned()),
    ]
}

#[test]
fn a_kotlin_function_is_found_by_its_package_and_name() {
    let mut failed = Vec::new();
    for (kind, declared, used) in [
        ("top-level", "fun launchIt() {}", "launchIt()"),
        ("extension", "fun String.launchIt() {}", "s.launchIt()"),
    ] {
        for (how, header) in [
            ("imported", "package x.y\nimport a.b.launchIt\n"),
            ("renamed", "package x.y\nimport a.b.launchIt as go2\n"),
            ("wildcard", "package x.y\nimport a.b.*\n"),
            ("same package", "package a.b\n"),
        ] {
            let used = if how == "renamed" {
                used.replace("launchIt", "go2")
            } else {
                used.to_owned()
            };
            let files = kotlin(
                declared,
                how,
                &format!("{header}fun go(s: String) {{ {used} }}\n"),
            );
            let caller = files[2].0;
            let right = firm_callers(&files, "core/src/commonMain/Fns.kt#launchIt");
            let wrong = firm_callers(&files, "m3/src/Other.kt#launchIt");
            if right != [caller] || !wrong.is_empty() {
                failed.push((kind, how, right, wrong));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn an_imported_kotlin_function_does_not_displace_a_member() {
    for caller in [
        "package x.y\nimport a.b.launchIt\nclass A { fun launchIt() {}\n fun go() { launchIt() } }\n",
        // An import by name hides the package's own, even when it names a library.
        "package a.b\nimport lib.launchIt\nfun go() { launchIt() }\n",
        // Not an extension, so a dotted call cannot mean it.
        "package x.y\nimport a.b.launchIt\nfun go(z: Zed) { z.launchIt() }\n",
    ] {
        let files = kotlin("fun launchIt() {}", "imported", caller);
        assert_eq!(
            firm_callers(&files, "core/src/commonMain/Fns.kt#launchIt"),
            Vec::<String>::new(),
            "{caller}"
        );
    }
}

#[test]
fn a_kotlin_class_survives_annotations_before_a_protected_constructor() {
    let head = "@OptIn(X::class)\n@Dsl\nopen class Svc protected constructor() {\n    fun launchIt() {}\n}\n";
    let files = [
        ("right/Svc.kt", format!("package a\n{head}")),
        (
            "wrong/Other.kt",
            "package c\nclass Other { fun launchIt() {} }\n".to_owned(),
        ),
        (
            "app/A.kt",
            "package b\nimport a.Svc\nfun go(x: Svc) { x.launchIt() }\n".to_owned(),
        ),
    ];
    assert_eq!(firm_callers(&files, "right/Svc.kt#launchIt"), ["app/A.kt"]);
}

/// `App.launchIt`, a namesake on another class, the DSL that hands out an `App`, and a caller.
fn dsl(library: &str, caller: &str) -> Vec<(&'static str, String)> {
    vec![
        (
            "core/src/commonMain/App.kt",
            "package a.b\nopen class Base {\n    fun inherited() {}\n}\nclass App : Base() {\n    fun launchIt() {}\n}\n"
                .to_owned(),
        ),
        ("core/src/commonMain/Dsl.kt", format!("package a.b\n{library}\n")),
        (
            "m3/src/Other.kt",
            "package c.other\nclass Zed { fun launchIt() {}\n fun inherited() {} }\n".to_owned(),
        ),
        ("app/src/A.kt", format!("package x.y\n{caller}\n")),
    ]
}

const START: &str = "fun startApp(block: App.() -> Unit) {}";

#[test]
fn a_bare_call_in_a_lambda_reaches_the_receiver_the_function_declares() {
    let imports = "import a.b.startApp\n";
    let cases = [
        ("direct", START.to_owned(), "fun go() { startApp { launchIt() } }", "launchIt"),
        ("with arguments", "fun startApp(n: Int, block: App.() -> Unit) {}".to_owned(), "fun go() { startApp(1) { launchIt() } }", "launchIt"),
        ("type argument", "fun <T> startApp(block: App.() -> Unit) {}".to_owned(), "fun go() { startApp<Int> { launchIt() } }", "launchIt"),
        ("typealias", "typealias Decl = App.() -> Unit\nfun startApp(block: Decl) {}".to_owned(), "fun go() { startApp { launchIt() } }", "launchIt"),
        ("nullable default", "fun startApp(block: (App.() -> Unit)? = null) {}".to_owned(), "fun go() { startApp { launchIt() } }", "launchIt"),
        ("inherited", START.to_owned(), "fun go() { startApp { inherited() } }", "inherited"),
        ("beats a file function", START.to_owned(), "fun launchIt() {}\nfun go() { startApp { launchIt() } }", "launchIt"),
        ("through a member of the outer receiver", "class Mod { fun scope(block: App.() -> Unit) {} }\nfun startApp(block: Mod.() -> Unit) {}".to_owned(), "fun go() { startApp { scope { launchIt() } } }", "launchIt"),
    ];
    let mut failed = Vec::new();
    for (label, library, body, method) in cases {
        let files = dsl(&library, &format!("{imports}{body}"));
        let right = firm_callers(&files, &format!("core/src/commonMain/App.kt#{method}"));
        let wrong = firm_callers(&files, &format!("m3/src/Other.kt#{method}"));
        if right != ["app/src/A.kt"] || !wrong.is_empty() {
            failed.push((label, right, wrong));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn a_lambda_receiver_that_cannot_be_proved_links_nothing() {
    let body = "fun go() { startApp { launchIt() } }";
    let imported = format!("import a.b.startApp\n{body}");
    let cases = [
        (
            "function outside the repository",
            String::new(),
            imported.clone(),
        ),
        ("not imported", START.to_owned(), body.to_owned()),
        (
            "an explicit import of another one",
            START.to_owned(),
            format!("import lib.startApp\n{body}"),
        ),
        (
            "declarations disagree",
            format!("{START}\nclass Zee\nfun startApp(n: Int, block: Zee.() -> Unit) {{}}"),
            imported.clone(),
        ),
        (
            "plain lambda",
            "fun startApp(block: () -> Unit) {}".to_owned(),
            imported.clone(),
        ),
        (
            "unknown lambda in between",
            START.to_owned(),
            "import a.b.startApp\nfun go(l: List<Int>) { startApp { l.forEach { launchIt() } } }"
                .to_owned(),
        ),
    ];
    let mut failed = Vec::new();
    for (label, library, caller) in cases {
        let files = dsl(&library, &caller);
        let right = firm_callers(&files, "core/src/commonMain/App.kt#launchIt");
        if !right.is_empty() {
            failed.push((label, right));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
