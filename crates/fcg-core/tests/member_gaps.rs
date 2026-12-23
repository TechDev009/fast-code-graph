//! PHP trait methods, Java static imports and C# generic calls, each beside a same-named decoy.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// Each `file#symbol` target with the files that call it.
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
            let (hits, _) = engine
                .impact(target, ImpactDirection::Callers, 1, true)
                .unwrap();
            let mut found: Vec<String> = hits
                .into_iter()
                .filter(|hit| !hit.symbol.ends_with(".php") && !hit.symbol.ends_with(".java"))
                .map(|hit| hit.file_path)
                .collect();
            found.sort();
            found.dedup();
            found
        })
        .collect()
}

#[test]
fn php_trait_methods_are_called_through_this_self_and_static() {
    let found = callers(
        &[
            (
                "src/Concerns/Stamps.php",
                "<?php\ntrait Stamps { public function usesStamps() { return true; } }\n",
            ),
            (
                "src/Model.php",
                "<?php\nclass Model { use Stamps, Attrs; public function save() { return $this->usesStamps(); } }\n",
            ),
            (
                "src/Orm/Pivot.php",
                "<?php\nclass Pivot extends Model { public function push() { return static::usesStamps(); } }\n",
            ),
            // A sibling trait reaches it through the class that uses both.
            (
                "src/Concerns/Attrs.php",
                "<?php\ntrait Attrs { public function toArr() { return $this->usesStamps(); } }\n",
            ),
            (
                "other/Decoy.php",
                "<?php\nclass Decoy { public function usesStamps() {} public function go() { return $this->usesStamps(); } }\n",
            ),
        ],
        &[
            "src/Concerns/Stamps.php#usesStamps",
            "other/Decoy.php#usesStamps",
        ],
    );
    assert_eq!(
        found[0],
        [
            "src/Concerns/Attrs.php",
            "src/Model.php",
            "src/Orm/Pivot.php"
        ]
    );
    assert_eq!(found[1], ["other/Decoy.php"]);
}

#[test]
fn java_static_imports_bind_to_the_named_class_unless_a_member_shadows_them() {
    let found = callers(
        &[
            (
                "src/a/Checks.java",
                "package a;\npublic class Checks { public static int checkIndex(int i) { return i; } }\n",
            ),
            (
                "src/z/Checks2.java",
                "package z;\npublic class Checks2 { public static int checkIndex(int i) { return i; } }\n",
            ),
            (
                "src/b/Named.java",
                "package b;\nimport static a.Checks.checkIndex;\nclass Named { int go() { return checkIndex(1); } }\n",
            ),
            (
                "src/b/Star.java",
                "package b;\nimport static a.Checks.*;\nclass Star { int go() { return checkIndex(1); } }\n",
            ),
            (
                "src/b/Own.java",
                "package b;\nimport static a.Checks.checkIndex;\nclass Own { int checkIndex(int i) { return i; } int go() { return checkIndex(1); } }\n",
            ),
            // Same class name, another package: the repository's `Checks` is not it.
            (
                "src/b/Outside.java",
                "package b;\nimport static org.lib.Checks.checkIndex;\nclass Outside { int go() { return checkIndex(1); } }\n",
            ),
        ],
        &["src/a/Checks.java#checkIndex"],
    );
    assert_eq!(found[0], ["src/b/Named.java", "src/b/Star.java"]);
}

#[test]
fn csharp_generic_calls_keep_the_method_name() {
    let found = callers(
        &[
            (
                "lib/Checks.cs",
                "namespace N { static class Checks { public static void NotNull<T>(object o) { } } }\n",
            ),
            (
                "app/Short.cs",
                "using N;\nnamespace M { class S { void Go() { Checks.NotNull<List<int>>(this); } } }\n",
            ),
            (
                "lib/Member.cs",
                "using N;\nnamespace M { class I { void Go(Guard g) { g.Require<System.String>(); } } }\n",
            ),
            (
                "lib/Guard.cs",
                "namespace N { class Guard { public void Require<T>() { } void Self() { Require<int>(); } } }\n",
            ),
        ],
        &["lib/Checks.cs#NotNull", "lib/Guard.cs#Require"],
    );
    assert_eq!(found[0], ["app/Short.cs"]);
    assert_eq!(found[1], ["lib/Guard.cs", "lib/Member.cs"]);
}
