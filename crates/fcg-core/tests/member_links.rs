//! C# members, CommonJS `require` bindings and Kotlin packages, each beside a same-named decoy.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// The files whose functions call `target` with a firm (not guessed) link.
fn firm_callers(files: &[(&str, String)], target: &str) -> Vec<String> {
    callers_scoring(files, target, 0.5)
}

/// The same, keeping every link scoring at least `floor`.
fn callers_scoring(files: &[(&str, String)], target: &str, floor: f32) -> Vec<String> {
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
        .filter(|hit| hit.score >= floor && !hit.symbol.ends_with(".js"))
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

#[test]
fn a_csharp_extension_is_linked_by_the_type_it_extends() {
    let ext = "namespace App { public static class Ext { public static bool IsGenericKind(this Type t) => true; } }\n";
    let cases = [
        (
            "parameter",
            class("class A", "void X(Type t) { t.IsGenericKind(); }"),
        ),
        (
            "field",
            class("class A", "Type _t; void X() { _t.IsGenericKind(); }"),
        ),
        (
            "local",
            class("class A", "void X() { Type t = null; t.IsGenericKind(); }"),
        ),
        (
            "generic",
            class("class A", "void X(Type? t) { t.IsGenericKind<int>(); }"),
        ),
        (
            "inherited field",
            class("class A : Holder", "void X() { Held.IsGenericKind(); }"),
        ),
    ];
    let mut failed = Vec::new();
    for (label, caller) in cases {
        let files = [
            ("right/Ext.cs", ext.to_owned()),
            (
                "wrong/Zed.cs",
                class("class Zed", "public bool IsGenericKind() => false;"),
            ),
            (
                "base/Holder.cs",
                class("class Holder", "protected Type Held;"),
            ),
            ("app/A.cs", caller),
        ];
        let right = firm_callers(&files, "right/Ext.cs#IsGenericKind");
        let wrong = callers_scoring(&files, "wrong/Zed.cs#IsGenericKind", 0.0);
        if right != ["app/A.cs"] || !wrong.is_empty() {
            failed.push((label, right, wrong));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");

    // A class's own method comes before an extension of it, and another type's extension is not it.
    let files = [
        ("right/Ext.cs", ext.to_owned()),
        (
            "base/Svc.cs",
            class("class Svc", "public bool IsGenericKind() => true;"),
        ),
        (
            "app/A.cs",
            class("class A", "void X(Svc s, Other o) { s.IsGenericKind(); }"),
        ),
    ];
    assert_eq!(
        firm_callers(&files, "right/Ext.cs#IsGenericKind"),
        Vec::<String>::new()
    );
}

#[test]
fn an_inherited_csharp_member_is_a_value_not_an_outside_type() {
    let files = |base: &str| {
        [
            (
                "right/Db.cs",
                class("class Db", "public int CreateContext() => 0;"),
            ),
            ("base/Base.cs", base.to_owned()),
            (
                "app/A.cs",
                class(
                    "class A : Base<Db>",
                    "void X() { Fixture.CreateContext(); }",
                ),
            ),
        ]
    };
    let typed = files(&class("class Base<T>", "protected Db Fixture { get; }"));
    assert_eq!(
        firm_callers(&typed, "right/Db.cs#CreateContext"),
        ["app/A.cs"]
    );

    // A type parameter says nothing, so only the one method of that name is left to guess.
    let generic = files(&class("class Base<T>", "protected T Fixture { get; }"));
    assert_eq!(
        callers_scoring(&generic, "right/Db.cs#CreateContext", 0.0),
        ["app/A.cs"]
    );
    let own = [
        (
            "right/Db.cs",
            class("class Db", "public int CreateContext() => 0;"),
        ),
        (
            "app/A.cs",
            class(
                "class A<T>",
                "T Fixture { get; } void X() { Fixture.CreateContext(); }",
            ),
        ),
    ];
    assert_eq!(
        callers_scoring(&own, "right/Db.cs#CreateContext", 0.0),
        ["app/A.cs"]
    );
}

#[test]
fn a_rust_crate_path_and_an_inline_require_reach_what_they_name() {
    let rust = [
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n".to_owned(),
        ),
        (
            "src/lib.rs",
            "pub mod a;\npub mod b;\npub fn infer_things() {}\n".to_owned(),
        ),
        (
            "src/a.rs",
            "pub fn go() { crate::infer_things(); }\n".to_owned(),
        ),
        ("src/b.rs", "pub fn infer_things() {}\n".to_owned()),
    ];
    assert_eq!(firm_callers(&rust, "src/lib.rs#infer_things"), ["src/a.rs"]);
    assert!(callers_scoring(&rust, "src/b.rs#infer_things", 0.0).is_empty());

    let module = "function doWork() {}\nmodule.exports = { doWork };\n";
    let js = [
        ("right/foo.js", module.to_owned()),
        ("wrong/bar.js", module.to_owned()),
        (
            "app/main.js",
            "function go() { require('../right/foo').doWork(); }\n".to_owned(),
        ),
    ];
    assert_eq!(firm_callers(&js, "right/foo.js#doWork"), ["app/main.js"]);
    assert!(callers_scoring(&js, "wrong/bar.js#doWork", 0.0).is_empty());
}

#[test]
fn an_inherited_csharp_member_named_like_a_class_still_links_through_the_class() {
    let files = [
        (
            "right/Mapper.cs",
            class("class Mapper", "public int Map() => 0;"),
        ),
        (
            "base/Base.cs",
            class("class Base", "protected IMapper Mapper { get; }"),
        ),
        (
            "base/IMapper.cs",
            "namespace App { public interface IMapper { } }\n".to_owned(),
        ),
        (
            "app/A.cs",
            class("class A : Base", "void X() { Mapper.Map(); }"),
        ),
    ];
    assert_eq!(firm_callers(&files, "right/Mapper.cs#Map"), ["app/A.cs"]);
}

#[test]
fn a_dotnet_test_project_folder_holds_tests() {
    let files = [
        (
            "src/IntegrationTests/IntegrationTest.cs",
            class("class Db", "public int CreateContext() => 0;"),
        ),
        (
            "src/IntegrationTests/ByteArray.cs",
            class("class A", "void X(Db db) { db.CreateContext(); }"),
        ),
    ];
    assert_eq!(
        firm_callers(
            &files,
            "src/IntegrationTests/IntegrationTest.cs#CreateContext"
        ),
        ["src/IntegrationTests/ByteArray.cs"]
    );
    // `Contests` only ends like a test folder, so its code still may not call into a test.
    let production = [
        (files[0].0, files[0].1.clone()),
        ("src/Contests/Entry.cs", files[1].1.clone()),
    ];
    assert!(callers_scoring(
        &production,
        "src/IntegrationTests/IntegrationTest.cs#CreateContext",
        0.0
    )
    .is_empty());
}

#[test]
fn an_interface_method_and_its_implementations_are_one_method() {
    let code = |body: &str| format!("namespace App {{ {body} }}\n");
    let family = [
        (
            "api/IExpression.cs",
            code("public interface IExpression { void PreserveReferences(); void Max(); }"),
        ),
        (
            "impl/Expression.cs",
            code("public class Expression : IExpression { public void PreserveReferences() { } public void Max() { } }"),
        ),
        (
            "app/A.cs",
            class("class A", "void X() { Build().PreserveReferences(); Build().Max(); }"),
        ),
    ];
    assert_eq!(
        callers_scoring(&family, "impl/Expression.cs#PreserveReferences", 0.0),
        ["app/A.cs"]
    );
    // A short name could be anything's, and a guess is never firm.
    assert!(callers_scoring(&family, "impl/Expression.cs#Max", 0.0).is_empty());
    assert!(firm_callers(&family, "impl/Expression.cs#PreserveReferences").is_empty());

    // A method that does not come from the interface makes the name ambiguous again.
    let mut split = family.to_vec();
    split.push((
        "other/Cache.cs",
        code("public class Cache { public void PreserveReferences() { } }"),
    ));
    assert!(callers_scoring(&split, "impl/Expression.cs#PreserveReferences", 0.0).is_empty());
}

fn cs(body: &str) -> String {
    format!("namespace App {{ {body} }}\n")
}

fn any_callers(files: &[(&str, String)], target: &str) -> Vec<String> {
    callers_scoring(files, target, 0.0)
}

#[test]
fn a_csharp_constructor_call_reaches_the_type_it_names() {
    let files = [
        ("lib/Resolver.cs", cs("public class Resolver(int x) { }")),
        (
            "lib/Holder.cs",
            cs("public class Holder { public class Inner { } }"),
        ),
        ("one/Twice.cs", cs("public class Twice { }")),
        ("two/Twice.cs", cs("public class Twice { }")),
        ("far/Source.cs", cs("public class Source { }")),
        (
            "far/Zed.cs",
            cs("public class Zed { public void Resolver() { } }"),
        ),
        (
            "app/A.cs",
            cs("class A { void X() { var a = new Resolver(1); Use(new Twice()); } }"),
        ),
        (
            "app/B.cs",
            cs("class B { void X() { var b = new Holder.Inner(); } }"),
        ),
        (
            "app/C.cs",
            cs("class C { void X() { var c = new Inner(); var t = new System.Text.Resolver(); } }"),
        ),
        (
            "app/D.cs",
            cs("class D { class Source { } void X() { var d = new Source(); } }"),
        ),
    ];
    assert_eq!(
        firm_callers(&files, "lib/Resolver.cs#Resolver"),
        ["app/A.cs"]
    );
    assert_eq!(firm_callers(&files, "lib/Holder.cs#Inner"), ["app/B.cs"]);
    for never in [
        "one/Twice.cs#Twice",
        "two/Twice.cs#Twice",
        "far/Source.cs#Source",
        "far/Zed.cs#Resolver",
    ] {
        assert!(any_callers(&files, never).is_empty(), "{never}");
    }
}

#[test]
fn a_type_sharing_a_method_name_does_not_make_it_ambiguous() {
    let files = [
        (
            "api/IExpression.cs",
            cs("public interface IExpression { void PreserveReferences(); }"),
        ),
        (
            "impl/Expression.cs",
            cs("public class Expression : IExpression { public void PreserveReferences() { } }"),
        ),
        (
            "tests/PreserveReferences.cs",
            cs("public class PreserveReferences { }"),
        ),
        (
            "tests/Nested.cs",
            cs("public class Outer { public class PreserveReferences { } }"),
        ),
        ("docs/guide.md", "# PreserveReferences\n".to_owned()),
        (
            "app/A.cs",
            cs("class A { void X() { Build().PreserveReferences(); } }"),
        ),
    ];
    assert_eq!(
        any_callers(&files, "impl/Expression.cs#PreserveReferences"),
        ["app/A.cs"]
    );
    assert!(any_callers(&files, "tests/Nested.cs#PreserveReferences").is_empty());
}

#[test]
fn a_csharp_static_using_brings_a_types_methods_into_reach() {
    let call = |class: &str| cs(&format!("class {class} {{ void X() {{ MakeThing(); }} }}"));
    let files = [
        ("lib/Builder.cs", cs("public static class Builder { public static int MakeThing() => 0; }")),
        ("wrong/Other.cs", cs("public static class Other { public static int MakeThing() => 0; }")),
        ("own/A.cs", format!("using static App.Builder;\n{}", call("A"))),
        ("plain/B.cs", call("B")),
        ("proj/App.csproj", "<Project>\n  <ItemGroup>\n    <Using Include=\"App.Builder\" Static=\"true\" />\n  </ItemGroup>\n</Project>\n".to_owned()),
        ("proj/sub/C.cs", call("C")),
        ("global/Global.csproj", "<Project />\n".to_owned()),
        ("global/Usings.cs", "global using static App.Builder;\n".to_owned()),
        ("global/sub/D.cs", call("D")),
    ];
    assert_eq!(
        firm_callers(&files, "lib/Builder.cs#MakeThing"),
        ["global/sub/D.cs", "own/A.cs", "proj/sub/C.cs"]
    );
    assert!(any_callers(&files, "wrong/Other.cs#MakeThing").is_empty());
}

#[test]
fn a_rust_call_never_targets_a_type_alias() {
    let ser = "pub struct S;\n\
        pub trait T { type Ok; fn put() -> Result<(), ()>; }\n\
        impl T for S {\n    type Ok = ();\n    fn put() -> Result<(), ()> { Ok(()) }\n}\n";
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n".to_owned(),
        ),
        ("src/lib.rs", "pub mod ser;\npub mod other;\n".to_owned()),
        ("src/ser.rs", ser.to_owned()),
        (
            "src/other.rs",
            "use crate::ser::T;\npub fn go() -> Result<(), ()> { Ok(()) }\n".to_owned(),
        ),
    ];
    // `Ok(..)` is the prelude's variant, in the alias's own file or out of it.
    assert_eq!(any_callers(&files, "src/ser.rs#Ok"), Vec::<String>::new());
}

#[test]
fn a_nested_type_is_not_shared_between_classes_of_one_name() {
    let files = [
        (
            "one/Bug.cs",
            cs("namespace One { public class Thing { } public class Issue { void X() { new Thing(); } } }"),
        ),
        (
            "two/Bug.cs",
            cs("namespace Two { public class Issue { public class Thing { } } }"),
        ),
    ];
    assert_eq!(firm_callers(&files, "one/Bug.cs#Thing"), ["one/Bug.cs"]);
    assert!(any_callers(&files, "two/Bug.cs#Thing").is_empty());
}

#[test]
fn a_python_class_of_the_same_name_keeps_a_method_from_being_guessed() {
    let files = [
        (
            "lib/types.py",
            "class Engine:\n    def comparator_factory(self):\n        return 1\n".to_owned(),
        ),
        (
            "lib/vector.py",
            "class Vector:\n    class comparator_factory:\n        pass\n".to_owned(),
        ),
        (
            "app/use.py",
            "def build(prop):\n    return prop.comparator_factory()\n".to_owned(),
        ),
    ];
    assert!(any_callers(&files, "lib/types.py#comparator_factory").is_empty());
}
