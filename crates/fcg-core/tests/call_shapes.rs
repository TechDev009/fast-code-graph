//! The same call shapes in every language: the resolver is shared, the extractors are not, so a
//! gap in one language only shows when each is asked the same question.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

type Files = &'static [(&'static str, &'static str)];

/// Targets live in `lib/` and callers in `app/`, never siblings, so only resolution finds them.
const PY: Files = &[
    ("lib/__init__.py", "from .util import exported_here\n"),
    (
        "lib/util.py",
        "def exported_here():\n    pass\ndef plain_target():\n    pass\n",
    ),
    (
        "lib/base.py",
        "class Base:\n    def inherited_target(self):\n        pass\n",
    ),
];
const TS: Files = &[
    ("lib/util.ts", "export function plainTarget() {}\n"),
    (
        "lib/base.ts",
        "export class Base {\n  inheritedTarget() {}\n}\n",
    ),
];
const RS: Files = &[
    (
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n",
    ),
    ("src/lib.rs", "pub mod util;\npub mod base;\n"),
    ("src/util.rs", "pub fn plain_target() {}\n"),
    (
        "src/base.rs",
        "pub trait Greets {\n    fn inherited_target(&self) {}\n}\n",
    ),
];
const GO: Files = &[(
    "lib/util.go",
    "package lib\n\nfunc PlainTarget() {}\n\ntype Base struct{}\n\nfunc (b Base) TypedTarget() {}\n",
)];

const PY_CHAIN: Files = &[
    (
        "lib/base.py",
        "class Base:\n    def build_it(self):\n        pass\n",
    ),
    (
        "lib/mid.py",
        "from lib.base import Base\nclass Mid(Base):\n    pass\n",
    ),
];
const PHP: Files = &[(
    "lib/Base.php",
    "<?php\nclass Base { function typedTarget() {} function render() {} }\n",
)];
const SWIFT: Files = &[("lib/Svc.swift", "class Svc { func typedTarget() {} }\n")];

const TS_NS: Files = &[
    ("lib/util.ts", "export function plainTarget() {}\n"),
    ("lib/index.ts", "export * as utilNs from './util'\n"),
    ("lib/outer.ts", "export * from './index'\n"),
];

const CASES: &[(Files, &str, &str, &str)] = &[
    (TS_NS, "app/main.ts", "import { utilNs } from '../lib'\nexport function caller() { utilNs.plainTarget() }\n", "plainTarget"),
    (TS_NS, "app/main.ts", "import { utilNs as u } from '../lib/outer'\nexport function caller() { u.plainTarget() }\n", "plainTarget"),
    (PY_CHAIN, "app/main.py", "from lib.mid import Mid\nclass C(Mid):\n    def build_it(self):\n        super().build_it()\n", "lib/base.py#build_it"),
    (PHP, "app/Main.php", "<?php\nrequire \"../lib/Base.php\";\nclass Child extends Base { function render() {} function caller() { parent::render(); } }\n", "lib/Base.php#render"),
    (PHP, "app/Main.php", "<?php\nrequire \"../lib/Base.php\";\nfunction caller(Base|null $b) { $b->typedTarget(); }\n", "typedTarget"),
    (SWIFT, "app/Main.swift", "func caller(s: Svc?) { s?.typedTarget() }\n", "typedTarget"),
    (PY, "app/main.py", "from lib import util\ndef caller():\n    util.plain_target()\n", "plain_target"),
    (PY, "app/main.py", "from lib import util as u\ndef caller():\n    u.plain_target()\n", "plain_target"),
    (PY, "app/main.py", "import lib.util\ndef caller():\n    lib.util.plain_target()\n", "plain_target"),
    (PY, "app/main.py", "import lib\ndef caller():\n    lib.exported_here()\n", "exported_here"),
    (PY, "app/main.py", "from lib.base import Base\nclass C(Base):\n    def caller(self):\n        self.inherited_target()\n", "inherited_target"),
    (TS, "app/main.ts", "import * as u from '../lib/util'\nexport function caller() { u.plainTarget() }\n", "plainTarget"),
    (TS, "app/main.ts", "import { Base } from '../lib/base'\nexport class C extends Base {\n  caller() { this.inheritedTarget() }\n}\n", "inheritedTarget"),
    (RS, "tests/main.rs", "use demo::util as u;\nfn caller() { u::plain_target() }\n", "plain_target"),
    (RS, "tests/main.rs", "use demo::base::Greets;\nstruct C;\nimpl Greets for C {}\nimpl C {\n    fn caller(&self) { self.inherited_target() }\n}\n", "inherited_target"),
    (GO, "app/main.go", "package app\n\nimport l \"demo/lib\"\n\nfunc caller() { l.PlainTarget() }\n", "PlainTarget"),
    (GO, "app/main.go", "package app\n\nimport \"demo/lib\"\n\nfunc caller(b lib.Base) { b.TypedTarget() }\n", "TypedTarget"),
];

fn caller_files(files: &[(&str, &str)], target: &str) -> Vec<String> {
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
    hits.into_iter().map(|hit| hit.file_path).collect()
}

#[test]
fn every_language_answers_the_same_call_shapes() {
    let mut missed = Vec::new();
    for &(library, caller, source, target) in CASES {
        let mut files = library.to_vec();
        files.push((caller, source));
        if !caller_files(&files, target).iter().any(|f| f == caller) {
            missed.push(format!("{caller} -> {target}:\n{source}"));
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

#[test]
fn a_standard_library_import_does_not_bind_to_a_repository_file_of_the_same_name() {
    let files = [
        ("pkg/util/typing.py", "def cast(x):\n    return x\n"),
        (
            "app/main.py",
            "import typing\n\ndef caller(v):\n    typing.cast(v)\n",
        ),
    ];
    assert!(caller_files(&files, "cast").is_empty());
}

/// Barrels that star-export one another must not be walked once per path through them.
#[test]
fn dense_star_exports_index_quickly() {
    let dir = tempdir().unwrap();
    const BARRELS: usize = 12;
    for i in 0..BARRELS {
        let body: String = (0..BARRELS)
            .filter(|&j| j != i)
            .map(|j| format!("export * from './b{j}'\n"))
            .collect();
        fs::write(dir.path().join(format!("b{i}.ts")), body).unwrap();
    }
    fs::write(
        dir.path().join("main.ts"),
        "import { absent } from './b0'\nexport function caller() { absent.run() }\n",
    )
    .unwrap();
    let started = std::time::Instant::now();
    Engine::open(dir.path()).unwrap().sync().unwrap();
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}

/// A call through an interface or trait object may land on an implementor anywhere.
#[test]
fn an_implementor_far_from_the_caller_keeps_its_callers() {
    let files = [
        ("core/Runner.java", "public interface Runner {}\n"),
        (
            "core/Local.java",
            "public class Local implements Runner { public void launch() {} }\n",
        ),
        (
            "plugins/Far.java",
            "public class Far implements Runner { public void launch() {} }\n",
        ),
        (
            "core/Main.java",
            "public class Main { void go(Runner r) { r.launch(); } }\n",
        ),
    ];
    let dir = tempdir().unwrap();
    for (rel, content) in files {
        let full = dir.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();
    let (hits, _) = engine
        .impact("plugins/Far.java#launch", ImpactDirection::Callers, 1, true)
        .unwrap();
    assert!(hits.iter().any(|hit| hit.file_path == "core/Main.java"));
}
