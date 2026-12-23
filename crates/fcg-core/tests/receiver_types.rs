//! A typed receiver reaches its own class's method and not the same-named one elsewhere.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// Files as paths and sources: the right target first, then the wrong one, any others, and the
/// caller last. With them, the method called.
type Case = (&'static [(&'static str, &'static str)], &'static str);

const GO_MOD: &str = "module demo\n";
const GO_SVC: &str = "package right\n\ntype Svc struct{}\n\nfunc NewSvc() (*Svc, error) { return nil, nil }\n\nfunc (s *Svc) Do() {}\n";
const GO_OTHER: &str = "package wrong\n\ntype Other struct{}\n\nfunc (o *Other) Do() {}\n";

const CASES: &[Case] = &[
    (&[("right/svc.py", "class Svc:\n    def run(self):\n        pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("app/main.py", "from right.svc import Svc\nfrom wrong.other import Other\nclass M:\n    def __init__(self):\n        self.s = Svc()\n    def go(self):\n        self.s.run()\n")], "run"),
    (&[("right/svc.rb", "class Svc\n  def run\n  end\nend\n"), ("wrong/other.rb", "class Other\n  def run\n  end\nend\n"), ("app/main.rb", "require_relative '../right/svc'\nrequire_relative '../wrong/other'\nclass M\n  def initialize\n    @s = Svc.new\n  end\n  def go\n    @s.run\n  end\nend\n")], "run"),
    (&[("right/svc.php", "<?php\nclass Svc { function run() {} }\n"), ("wrong/other.php", "<?php\nclass Other { function run() {} }\n"), ("app/main.php", "<?php\nrequire \"../right/svc.php\";\nrequire \"../wrong/other.php\";\nclass M { function __construct() { $this->s = new Svc(); } function go() { $this->s->run(); } }\n")], "run"),
    (&[("right/svc.go", GO_SVC), ("wrong/other.go", GO_OTHER), ("app/main.go", "package app\n\nimport \"demo/right\"\n\nfunc Go() { s := &right.Svc{}; s.Do() }\n")], "Do"),
    (&[("right/svc.go", GO_SVC), ("wrong/other.go", GO_OTHER), ("app/main.go", "package app\n\nimport \"demo/right\"\n\nfunc Go() { s, err := right.NewSvc(); _ = err; s.Do() }\n")], "Do"),
    (&[("right/svc.cs", "namespace Right { public class Base { public void Run() {} } }\n"), ("wrong/other.cs", "namespace Wrong { public class Other { public void Run() {} } }\n"), ("app/main.cs", "using Right;\nclass M : Base { void Go() { this.Run(); } }\n")], "Run"),
    (&[("right/svc.cpp", "class Base { public: void run() {} };\n"), ("wrong/other.cpp", "class Other { public: void run() {} };\n"), ("app/main.cpp", "#include \"../right/svc.cpp\"\nclass M : public Base { public: void go() { this->run(); } };\n")], "run"),
    (&[("right/svc.cpp", "class Svc { public: void run(); };\nvoid Svc::run() {}\n"), ("wrong/other.cpp", "class Other { public: void run(); };\nvoid Other::run() {}\n"), ("app/main.cpp", "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nvoid go(Svc* s) { s->run(); }\n")], "run"),
    (&[("right/svc.ts", "export class Base { run() {} }\n"), ("wrong/other.ts", "export class Other { run() {} }\n"), ("app/main.ts", "import { Base } from '../right/svc'\nexport class M extends Base { run() { super.run() } }\n")], "run"),
    (&[("right/svc.ts", "export class Base { run() {} }\n"), ("wrong/other.ts", "export class Other { run() {} }\n"), ("app/main.ts", "import * as r from '../right/svc'\nexport class M extends r.Base { go() { this.run() } }\n")], "run"),
    (&[("right/svc.kt", "package right\nclass Svc { fun run() {} }\n"), ("wrong/other.kt", "package wrong\nclass Other { fun run() {} }\n"), ("app/Main.kt", "package app\nimport right.Svc\nimport wrong.Other\nfun make(): Svc = Svc()\nfun go() { val h = make(); h.run() }\n")], "run"),
    (&[("right/svc.swift", "class Svc { func run() {} }\n"), ("wrong/other.swift", "class Other { func run() {} }\n"), ("app/main.swift", "func make() -> Svc { return Svc() }\nfunc go() { let h = make()\n h.run() }\n")], "run"),
    (&[("right/svc.php", "<?php\nclass Svc { function run() {} }\n"), ("wrong/other.php", "<?php\nclass Other { function run() {} }\n"), ("app/main.php", "<?php\nrequire \"../right/svc.php\";\nrequire \"../wrong/other.php\";\nfunction make(): Svc { return new Svc(); }\nfunction go() { $h = make(); $h->run(); }\n")], "run"),
    (&[("right/svc.py", "class Svc:\n    def run(self):\n        pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("app/main.py", "from right.svc import Svc\nfrom wrong.other import Other\ndef make() -> Svc:\n    return Svc()\ndef go():\n    h = make()\n    h.run()\n")], "run"),
    (&[("right/svc.py", "class Svc:\n    def run(self):\n        pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("app/main.py", "from right.svc import Svc\nfrom wrong.other import Other\ndef make(x: int) -> Svc:\n    return Svc()\ndef go():\n    h = make(1)\n    h.run()\n")], "run"),
    (&[("right/svc.kt", "package right\nclass Svc { fun run() {} }\n"), ("wrong/other.kt", "package wrong\nclass Other { fun run() {} }\n"), ("app/Main.kt", "package app\nimport right.Svc\nimport wrong.Other\nfun make() : Svc = Svc()\nfun go() { val h = make(); h.run() }\n")], "run"),
    (&[("right/svc.py", "class Svc:\n    def run(self):\n        pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("app/main.py", "from right.svc import Svc\nfrom wrong.other import Other\ndef make(x: int) -> Svc:\n    return Svc()\ndef go():\n    h = make(1)\n    def inner():\n        h.run()\n    inner()\n")], "run"),
    (&[("right/base.py", "class RightBase:\n    def run(self):\n        pass\n"), ("wrong/base.py", "class WrongBase:\n    def run(self):\n        pass\n"), ("app/child.py", "from right.base import RightBase\nclass Child(RightBase):\n    def go(self):\n        self.run()\n")], "run"),
    (&[("right/svc.ex", "defmodule Right.Svc do\n  def run(x), do: x\nend\n"), ("wrong/other.ex", "defmodule Wrong.Other do\n  def run(x), do: x\nend\n"), ("app/main.ex", "defmodule App.Main do\n  alias Right.Svc\n  def go(y), do: Svc.run(y)\nend\n")], "run"),
    (&[("right/svc.java", "public class Svc { public void run() {} }\n"), ("wrong/other.java", "public class Other { public void run() {} }\n"), ("app/Main.java", "public class Main { static Svc make() { return new Svc(); } void go() { var h = make(); h.run(); } }\n")], "run"),
    (&[("right/svc.cs", "public class Svc { public void Run() {} }\n"), ("wrong/other.cs", "public class Other { public void Run() {} }\n"), ("app/Main.cs", "public class Main { static Svc Make() { return new Svc(); } void Go() { var h = Make(); h.Run(); } }\n")], "Run"),
    (&[("right/svc.scala", "class Svc { def run(): Unit = () }\n"), ("wrong/other.scala", "class Other { def run(): Unit = () }\n"), ("app/Main.scala", "object Main { def make(): Svc = new Svc(); def go(): Unit = { val h = make(); h.run() } }\n")], "run"),
    (&[("right/svc.cpp", "class Svc { public: void run() {} };\n"), ("wrong/other.cpp", "class Other { public: void run() {} };\n"), ("app/main.cpp", "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nSvc* make() { return nullptr; }\nvoid go() { auto h = make(); h->run(); }\n")], "run"),
    (&[("right/svc.py", "class Svc:\n    def run(self):\n        pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("app/main.py", "from typing import Optional\nfrom right.svc import Svc\nfrom wrong.other import Other\ndef go(s: Optional[Svc]):\n    s.run()\n")], "run"),
    (&[("right/svc.py", "class Svc:\n    def run(self):\n        pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("app/main.py", "from typing import Optional\nfrom right.svc import Svc\nfrom wrong.other import Other\ndef go():\n    s: Optional[Svc] = None\n    s.run()\n")], "run"),
    (&[("right/svc.php", "<?php\nclass Svc { function run() {} }\n"), ("wrong/other.php", "<?php\nclass Other { function run() {} }\n"), ("app/main.php", "<?php\nrequire \"../right/svc.php\";\nrequire \"../wrong/other.php\";\nclass App { function __construct(private Svc $s) {} function go() { $this->s->run(); } }\n")], "run"),
    (&[("right/svc.cpp", "class Svc { public: void run() {} };\n"), ("wrong/other.cpp", "class Other { public: void run() {} };\n"), ("app/main.cpp", "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nvoid go() { Svc h; h.run(); }\n")], "run"),
    (&[("right/svc.py", "class Svc:\n    def run(self):\n        pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("app/factory.py", "from right.svc import Svc\ndef make() -> Svc:\n    return Svc()\n"), ("app/main.py", "from app.factory import make\nfrom wrong.other import Other\ndef go():\n    h = make()\n    h.run()\n")], "run"),
    (&[("right/svc.ts", "export class Svc { run() {} }\n"), ("wrong/other.ts", "export class Other { run() {} }\n"), ("app/factory.ts", "import { Svc } from '../right/svc'\nexport async function make(): Promise<Svc> { return new Svc() }\n"), ("app/main.ts", "import * as f from './factory'\nimport { Other } from '../wrong/other'\nexport async function go() { const h = await f.make(); h.run() }\n")], "run"),
    (&[("right/svc.go", "package right\ntype Svc struct{}\nfunc (s Svc) Run() {}\n"), ("wrong/other.go", "package wrong\ntype Other struct{}\nfunc (o Other) Run() {}\n"), ("app/factory/f.go", "package factory\nimport \"demo/right\"\nfunc Make() (*right.Svc, error) { return nil, nil }\n"), ("app/main.go", "package app\nimport \"demo/app/factory\"\nfunc Go() {\n\th, _ := factory.Make()\n\th.Run()\n}\n")], "Run"),
    (&[("src/right.rs", "pub struct Svc;\nimpl Svc { pub fn run(&self) {} }\n"), ("src/wrong.rs", "pub struct Other;\nimpl Other { pub fn run(&self) {} }\n"), ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.0.0\"\n"), ("src/lib.rs", "pub mod right;\npub mod wrong;\npub mod factory;\npub mod app;\n"), ("src/factory.rs", "use crate::right::Svc;\npub fn make() -> Result<Svc, ()> { Ok(Svc) }\n"), ("src/app.rs", "use crate::factory;\nuse crate::wrong::Other;\npub fn go() -> Result<(), ()> { let h = factory::make()?; h.run(); Ok(()) }\n")], "run"),
    (&[("right/svc.java", "public class Svc { public void run() {} }\n"), ("wrong/other.java", "public class Other { public void run() {} }\n"), ("app/Factory.java", "public class Factory { public static Svc make() { return new Svc(); } }\n"), ("app/Main.java", "public class Main { void go() { var h = Factory.make(); h.run(); } }\n")], "run"),
    // A class that extends a namesake, reached through a facade, still finds what it inherits.
    (&[("right/base.py", "class Root:\n    def run(self):\n        pass\nclass Node(Root):\n    pass\n"), ("wrong/other.py", "class Other:\n    def run(self):\n        pass\n"), ("right/facade.py", "from right.base import Node\n"), ("app/child.py", "from right import facade\nclass Node(facade.Node):\n    def go(self):\n        self.run()\n")], "run"),
    // TypeScript `as` and `satisfies` preserve the concrete receiver type.
    (&[("right/svc.ts", "export class Svc { run() {} }\n"), ("wrong/other.ts", "export class Other { run() {} }\n"), ("app/main.ts", "import { Svc } from '../right/svc'\nimport { Other } from '../wrong/other'\ndeclare function make(): unknown\nexport function go() { const h = make() as Svc; h.run() }\n")], "run"),
    (&[("right/svc.ts", "export class Svc { run() {} }\n"), ("wrong/other.ts", "export class Other { run() {} }\n"), ("app/main.ts", "import { Svc } from '../right/svc'\nimport { Other } from '../wrong/other'\ndeclare function make(): unknown\nexport function go() { const h = make() as unknown as Svc; h.run() }\n")], "run"),
    (&[("right/svc.ts", "export class Svc { run() {} }\n"), ("wrong/other.ts", "export class Other { run() {} }\n"), ("app/main.ts", "import { Svc } from '../right/svc'\nimport { Other } from '../wrong/other'\nexport function go() { const h = new Svc() satisfies Svc; h.run() }\n")], "run"),
];

#[test]
fn a_typed_receiver_reaches_its_own_class() {
    let mut failed = Vec::new();
    for &(files, method) in CASES {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("go.mod"), GO_MOD).unwrap();
        for &(rel, content) in files {
            let full = dir.path().join(rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, content).unwrap();
        }
        let engine = Engine::open(dir.path()).unwrap();
        engine.sync().unwrap();
        let [(right, _), (wrong, _), .., (caller, source)] = files else {
            panic!("a case needs a right file, a wrong one and a caller");
        };
        let calls = |file: &str| {
            let target = format!("{file}#{method}");
            let (hits, _) = engine
                .impact(&target, ImpactDirection::Callers, 1, true)
                .unwrap();
            hits.iter().any(|hit| hit.file_path == *caller)
        };
        if !calls(right) || calls(wrong) {
            failed.push(format!("{caller}:\n{source}"));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn a_local_export_alias_reaches_its_own_symbol() {
    let dir = tempdir().unwrap();
    let files = [
        (
            "right/svc.ts",
            "function realFn() {}\nexport { realFn as aliasFn };\n",
        ),
        ("wrong/other.ts", "export function aliasFn() {}\n"),
        (
            "app/main.ts",
            "import { aliasFn } from '../right/svc';\nimport { aliasFn as decoy } from '../wrong/other';\nexport function go() { aliasFn(); }\n",
        ),
    ];
    for (rel, content) in files {
        let full = dir.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();

    let (right_hits, _) = engine
        .impact("right/svc.ts#realFn", ImpactDirection::Callers, 1, true)
        .unwrap();
    let (wrong_hits, _) = engine
        .impact("wrong/other.ts#aliasFn", ImpactDirection::Callers, 1, true)
        .unwrap();
    assert!(
        right_hits.iter().any(|hit| hit.file_path == "app/main.ts"
            && hit.symbol == "go"
            && hit.edge_kind == "CALLS"),
        "expected app/main.ts#go to call right/svc.ts#realFn, got {right_hits:?}"
    );
    assert!(
        !wrong_hits
            .iter()
            .any(|hit| hit.file_path == "app/main.ts" && hit.edge_kind == "CALLS"),
        "expected app/main.ts not to call wrong/other.ts#aliasFn, got {wrong_hits:?}"
    );
}

fn build_fixture(files: &[(&str, &str)]) -> (tempfile::TempDir, Engine) {
    let dir = tempdir().unwrap();
    for &(rel, content) in files {
        let full = dir.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();
    (dir, engine)
}

fn has_call_edge(engine: &Engine, target: &str, caller_file: &str) -> bool {
    let (hits, _) = engine
        .impact(target, ImpactDirection::Callers, 1, true)
        .unwrap();
    hits.iter()
        .any(|hit| hit.file_path == caller_file && hit.edge_kind == "CALLS")
}

#[test]
fn ts_container_types_do_not_produce_false_callers_unless_awaited() {
    let no_edge_cases = [
        (
            "return Box[]",
            "import { Box } from '../right/box'\nimport { Other } from '../wrong/other'\nfunction makeAll(): Box[] { return [] }\nexport function go() { const xs = makeAll(); xs.push(1) }\n",
            "push",
        ),
        (
            "annotation Box[]",
            "import { Box } from '../right/box'\nimport { Other } from '../wrong/other'\nexport function go() { const xs: Box[] = []; xs.push(1) }\n",
            "push",
        ),
        (
            "as Box[]",
            "import { Box } from '../right/box'\nimport { Other } from '../wrong/other'\nfunction load(): unknown { return null }\nexport function go() { const xs = load() as Box[]; xs.push(1) }\n",
            "push",
        ),
        (
            "unawaited return Promise<Box>",
            "import { Box } from '../right/box'\nimport { Other } from '../wrong/other'\nfunction makeAsync(): Promise<Box> { return Promise.resolve(new Box()) }\nexport function go() { const p = makeAsync(); p.then() }\n",
            "then",
        ),
        (
            "unawaited as Promise<Box>",
            "import { Box } from '../right/box'\nimport { Other } from '../wrong/other'\nfunction load(): unknown { return null }\nexport function go() { const p = load() as Promise<Box>; p.run() }\n",
            "run",
        ),
    ];
    for (label, caller_src, method) in no_edge_cases {
        let (_dir, engine) = build_fixture(&[
            (
                "right/box.ts",
                "export class Box { push(x: number) {} then() {} run() {} }\n",
            ),
            (
                "wrong/other.ts",
                "export class Other { push(x: number) {} then() {} run() {} }\n",
            ),
            ("app/main.ts", caller_src),
        ]);
        assert!(
            !has_call_edge(&engine, &format!("right/box.ts#{method}"), "app/main.ts"),
            "{label}: unexpected edge to right/box.ts#{method}"
        );
        assert!(
            !has_call_edge(&engine, &format!("wrong/other.ts#{method}"), "app/main.ts"),
            "{label}: unexpected edge to wrong/other.ts#{method}"
        );
    }

    let awaited_cases = [
        (
            "await return Promise<Box>",
            "import { Box } from '../right/box'\nimport { Other } from '../wrong/other'\nfunction makeAsync(): Promise<Box> { return Promise.resolve(new Box()) }\nexport async function go() { const b = await makeAsync(); b.run() }\n",
        ),
        (
            "await parenthesized as Promise<Box>",
            "import { Box } from '../right/box'\nimport { Other } from '../wrong/other'\nfunction load(): unknown { return null }\nexport async function go() { const b = await (load() as Promise<Box>); b.run() }\n",
        ),
    ];
    for (label, caller_src) in awaited_cases {
        let (_dir, engine) = build_fixture(&[
            ("right/box.ts", "export class Box { run() {} }\n"),
            ("wrong/other.ts", "export class Other { run() {} }\n"),
            ("app/main.ts", caller_src),
        ]);
        assert!(
            has_call_edge(&engine, "right/box.ts#run", "app/main.ts"),
            "{label}: expected edge to right/box.ts#run"
        );
        assert!(
            !has_call_edge(&engine, "wrong/other.ts#run", "app/main.ts"),
            "{label}: unexpected edge to wrong/other.ts#run"
        );
    }
}

#[test]
fn imported_then_reexported_barrel_bindings_reach_original_symbol() {
    let (_dir, engine) = build_fixture(&[
        (
            "right/a.ts",
            "export function helper() {}\nexport function other() {}\nexport default function mainDef() {}\n",
        ),
        (
            "wrong/decoy.ts",
            "export function helper() {}\nexport function renamed() {}\nexport function renamedDef() {}\n",
        ),
        (
            "barrel/index.ts",
            "import { helper } from '../right/a';\nimport { other } from '../right/a';\nimport def from '../right/a';\nimport * as ns from '../right/a';\nexport { helper };\nexport { other as renamed };\nexport { def as renamedDef };\nexport { ns };\n",
        ),
        (
            "app/main.ts",
            "import { helper, renamed, renamedDef, ns } from '../barrel';\nimport { helper as d1, renamed as d2, renamedDef as d3 } from '../wrong/decoy';\nexport function go() { helper(); renamed(); renamedDef(); ns.other(); }\n",
        ),
    ]);

    for orig in ["helper", "other", "mainDef"] {
        assert!(
            has_call_edge(&engine, &format!("right/a.ts#{orig}"), "app/main.ts"),
            "expected app/main.ts to call right/a.ts#{orig}"
        );
    }
    for decoy in ["helper", "renamed", "renamedDef"] {
        assert!(
            !has_call_edge(&engine, &format!("wrong/decoy.ts#{decoy}"), "app/main.ts"),
            "expected app/main.ts not to call wrong/decoy.ts#{decoy}"
        );
    }
}

#[test]
fn cpp_header_declarations_link_free_and_qualified_calls_only_when_included() {
    let (_dir, engine) = build_fixture(&[
        (
            "include/right.hpp",
            "void right_helper();\nnamespace right_ns {\nvoid ns_helper();\n}\n",
        ),
        (
            "src/right.cpp",
            "#include \"../include/right.hpp\"\nvoid right_helper() {}\nnamespace right_ns {\nvoid ns_helper() {}\n}\n",
        ),
        (
            "include/wrong.hpp",
            "void only_in_wrong();\nnamespace wrong_ns {\nvoid ns_helper();\n}\n",
        ),
        (
            "src/wrong.cpp",
            "#include \"../include/wrong.hpp\"\nvoid only_in_wrong() {}\nnamespace wrong_ns {\nvoid ns_helper() {}\n}\n",
        ),
        (
            "app/main.cpp",
            "#include \"../include/right.hpp\"\nvoid go() { right_helper(); right_ns::ns_helper(); only_in_wrong(); }\n",
        ),
    ]);

    assert!(
        has_call_edge(&engine, "src/right.cpp#right_helper", "app/main.cpp"),
        "expected app/main.cpp to call src/right.cpp#right_helper"
    );
    assert!(
        has_call_edge(&engine, "src/right.cpp#ns_helper", "app/main.cpp"),
        "expected app/main.cpp to call src/right.cpp#ns_helper"
    );
    assert!(
        !has_call_edge(&engine, "src/wrong.cpp#ns_helper", "app/main.cpp"),
        "expected app/main.cpp not to call src/wrong.cpp#ns_helper"
    );
    assert!(
        !has_call_edge(&engine, "src/wrong.cpp#only_in_wrong", "app/main.cpp"),
        "expected app/main.cpp not to call un-included src/wrong.cpp#only_in_wrong"
    );
}

#[test]
fn cpp_member_fields_ptr_returns_auto_templates_and_lowercase_types() {
    type CppCase = (
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static str,
        &'static str,
    );
    let cases: &[CppCase] = &[
        (
            "member field",
            &[
                ("right/svc.cpp", "class Svc { public: void run() {} };\n"),
                ("wrong/other.cpp", "class Other { public: void run() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nclass App { Svc svc_; public: void go() { this->svc_.run(); } };\n",
                ),
            ],
            "right/svc.cpp#run",
            "wrong/other.cpp#run",
            "app/main.cpp",
        ),
        (
            "pointer return hiding param type",
            &[
                ("right/svc.cpp", "class Svc { public: void run() {} };\n"),
                ("wrong/other.cpp", "class Other { public: void run() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nint* go(Svc* s) { s->run(); return nullptr; }\n",
                ),
            ],
            "right/svc.cpp#run",
            "wrong/other.cpp#run",
            "app/main.cpp",
        ),
        (
            "auto pointer",
            &[
                ("right/svc.cpp", "class Svc { public: void run() {} };\n"),
                ("wrong/other.cpp", "class Other { public: void run() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nSvc* make() { return nullptr; }\nvoid go() { auto* h = make(); h->run(); }\n",
                ),
            ],
            "right/svc.cpp#run",
            "wrong/other.cpp#run",
            "app/main.cpp",
        ),
        (
            "const auto ref",
            &[
                ("right/svc.cpp", "class Svc { public: void run() {} };\n"),
                ("wrong/other.cpp", "class Other { public: void run() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nSvc& make_ref() { static Svc s; return s; }\nvoid go() { const auto& r = make_ref(); r.run(); }\n",
                ),
            ],
            "right/svc.cpp#run",
            "wrong/other.cpp#run",
            "app/main.cpp",
        ),
        (
            "static auto",
            &[
                ("right/svc.cpp", "class Svc { public: void run() {} };\n"),
                ("wrong/other.cpp", "class Other { public: void run() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nSvc* make() { return nullptr; }\nvoid go() { static auto h = make(); h->run(); }\n",
                ),
            ],
            "right/svc.cpp#run",
            "wrong/other.cpp#run",
            "app/main.cpp",
        ),
        (
            "template class method definition",
            &[
                (
                    "right/box.cpp",
                    "template<typename T> class Box { public: void put(); };\ntemplate<typename T> void Box<T>::put() {}\n",
                ),
                ("wrong/other.cpp", "class Other { public: void put() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/box.cpp\"\n#include \"../wrong/other.cpp\"\nvoid go() { Box<int> b; b.put(); }\n",
                ),
            ],
            "right/box.cpp#put",
            "wrong/other.cpp#put",
            "app/main.cpp",
        ),
        (
            "unique_ptr smart pointer unwrap",
            &[
                ("right/svc.cpp", "class Svc { public: void run() {} };\n"),
                ("wrong/other.cpp", "class Other { public: void run() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nvoid go(std::unique_ptr<Svc> s) { s->run(); }\n",
                ),
            ],
            "right/svc.cpp#run",
            "wrong/other.cpp#run",
            "app/main.cpp",
        ),
        (
            "lowercase struct type",
            &[
                ("right/svc.cpp", "struct svc_t { void run() {} };\n"),
                ("wrong/other.cpp", "struct other_t { void run() {} };\n"),
                (
                    "app/main.cpp",
                    "#include \"../right/svc.cpp\"\n#include \"../wrong/other.cpp\"\nvoid go(svc_t* s) { s->run(); }\n",
                ),
            ],
            "right/svc.cpp#run",
            "wrong/other.cpp#run",
            "app/main.cpp",
        ),
    ];

    for &(label, files, right_target, wrong_target, caller) in cases {
        let (_dir, engine) = build_fixture(files);
        assert!(
            has_call_edge(&engine, right_target, caller),
            "{label}: expected {caller} to call {right_target}"
        );
        assert!(
            !has_call_edge(&engine, wrong_target, caller),
            "{label}: expected {caller} not to call {wrong_target}"
        );
    }

    // Primitive/builtin names like size_t must not be treated as receiver class types.
    let (_dir, engine) = build_fixture(&[
        ("wrong/fake.cpp", "struct size_t { void run() {} };\n"),
        (
            "app/main.cpp",
            "#include \"../wrong/fake.cpp\"\nvoid go() { size_t n = 0; n.run(); }\n",
        ),
    ]);
    assert!(
        !has_call_edge(&engine, "wrong/fake.cpp#run", "app/main.cpp"),
        "size_t must not be treated as a receiver type"
    );
}

#[test]
fn java_csharp_typed_locals_csharp_using_alias_and_swift_annotations() {
    type CaseItem = (
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static str,
        &'static str,
    );
    let cases: &[CaseItem] = &[
        (
            "java typed local",
            &[
                (
                    "right/Svc.java",
                    "public class Svc { public void run() {} }\n",
                ),
                (
                    "wrong/Other.java",
                    "public class Other { public void run() {} }\n",
                ),
                (
                    "app/Main.java",
                    "public class Main { void go() { Svc s = null; s.run(); } }\n",
                ),
            ],
            "right/Svc.java#run",
            "wrong/Other.java#run",
            "app/Main.java",
        ),
        (
            "csharp typed local",
            &[
                (
                    "right/Svc.cs",
                    "public class Svc { public void Run() {} }\n",
                ),
                (
                    "wrong/Other.cs",
                    "public class Other { public void Run() {} }\n",
                ),
                (
                    "app/Main.cs",
                    "public class Main { void Go() { Svc s = null; s.Run(); } }\n",
                ),
            ],
            "right/Svc.cs#Run",
            "wrong/Other.cs#Run",
            "app/Main.cs",
        ),
        (
            "csharp using alias",
            &[
                (
                    "right/Svc.cs",
                    "namespace Right { public class Svc { public static void Run() {} } }\n",
                ),
                (
                    "wrong/Other.cs",
                    "namespace Wrong { public class Other { public static void Run() {} } }\n",
                ),
                (
                    "app/Main.cs",
                    "using Alias = Right.Svc;\npublic class Main { void Go() { Alias.Run(); } }\n",
                ),
            ],
            "right/Svc.cs#Run",
            "wrong/Other.cs#Run",
            "app/Main.cs",
        ),
        (
            "swift annotated local",
            &[
                ("right/svc.swift", "class Svc { func run() {} }\n"),
                ("wrong/other.swift", "class Other { func run() {} }\n"),
                (
                    "app/main.swift",
                    "func go() {\n    let s: Svc = make()\n    s.run()\n}\n",
                ),
            ],
            "right/svc.swift#run",
            "wrong/other.swift#run",
            "app/main.swift",
        ),
    ];

    for &(label, files, right_target, wrong_target, caller) in cases {
        let (_dir, engine) = build_fixture(files);
        assert!(
            has_call_edge(&engine, right_target, caller),
            "{label}: expected {caller} to call {right_target}"
        );
        assert!(
            !has_call_edge(&engine, wrong_target, caller),
            "{label}: expected {caller} not to call {wrong_target}"
        );
    }
}

#[test]
fn java_and_csharp_var_new_locals_reach_their_own_class() {
    type CaseItem = (
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static str,
        &'static str,
    );
    let cases: &[CaseItem] = &[
        (
            "java var new",
            &[
                (
                    "right/Svc.java",
                    "public class Svc { public void run() {} }\n",
                ),
                (
                    "wrong/Other.java",
                    "public class Other { public void run() {} }\n",
                ),
                (
                    "app/Main.java",
                    "public class Main { void go() { var s = new Svc(); s.run(); } }\n",
                ),
            ],
            "right/Svc.java#run",
            "wrong/Other.java#run",
            "app/Main.java",
        ),
        (
            "csharp var new",
            &[
                (
                    "right/Svc.cs",
                    "public class Svc { public void Run() {} }\n",
                ),
                (
                    "wrong/Other.cs",
                    "public class Other { public void Run() {} }\n",
                ),
                (
                    "app/Main.cs",
                    "public class Main { void Go() { var s = new Svc(); s.Run(); } }\n",
                ),
            ],
            "right/Svc.cs#Run",
            "wrong/Other.cs#Run",
            "app/Main.cs",
        ),
    ];

    for &(label, files, right_target, wrong_target, caller) in cases {
        let (_dir, engine) = build_fixture(files);
        let (hits, _) = engine
            .impact(right_target, ImpactDirection::Callers, 1, true)
            .unwrap();
        let hit = hits
            .iter()
            .find(|h| h.file_path == caller && h.edge_kind == "CALLS");
        assert!(
            hit.is_some_and(|h| h.score >= 0.5),
            "{label}: expected resolved edge from {caller} to {right_target}, got {hits:?}"
        );
        assert!(
            !has_call_edge(&engine, wrong_target, caller),
            "{label}: expected {caller} not to call {wrong_target}"
        );
    }
}

#[test]
fn a_new_expression_types_a_local_only_by_what_it_yields() {
    let (_dir, engine) = build_fixture(&[
        ("Builder.java", "public class Builder { public Product build() { return null; } public void run() {} }\n"),
        ("Product.java", "public class Product { public void run() {} }\n"),
        ("Main.java", "public class Main { void go() { var b = new Builder().build(); b.run(); } }\n"),
        ("Outer.cs", "public class Outer<T> { public void Ping() {} }\n"),
        ("Inner.cs", "public class Inner { public void Ping() {} }\n"),
        ("Host.cs", "public class Host { void Go() { var n = new Outer<int>.Inner(f(1)) { X = 2 }; n.Ping(); } }\n"),
    ]);
    let resolved = |target: &str, caller: &str| {
        let (hits, _) = engine
            .impact(target, ImpactDirection::Callers, 1, true)
            .unwrap();
        hits.iter()
            .any(|h| h.file_path == caller && h.edge_kind == "CALLS" && h.score >= 0.5)
    };
    assert!(!resolved("Builder.java#run", "Main.java"));
    assert!(resolved("Inner.cs#Ping", "Host.cs"));
    assert!(!resolved("Outer.cs#Ping", "Host.cs"));
}

#[test]
fn cpp_dot_h_headers_and_bare_member_calls_resolve_without_decoy_edges() {
    let (_dir, engine) = build_fixture(&[
        (
            "include/svc.h",
            "namespace demo {\nclass API_EXPORT Svc {\n public:\n  void run() {}\n};\nvoid free_helper();\nAPI_EXPORT void exported_free_helper();\n}\n",
        ),
        (
            "src/svc.cc",
            "#include \"../include/svc.h\"\nnamespace demo {\nvoid free_helper() {}\nvoid exported_free_helper() {}\n}\n",
        ),
        (
            "include/base.h",
            "namespace demo {\nclass Base {\n public:\n  void base_helper() {}\n};\n}\n",
        ),
        (
            "include/worker.h",
            "#include \"base.h\"\n#include \"svc.h\"\nnamespace demo {\nclass Worker : public Base {\n public:\n  void inline_helper() {}\n  void work();\n private:\n  Svc* svc_;\n};\n}\n",
        ),
        (
            "src/worker.cc",
            "#include \"../include/worker.h\"\nnamespace demo {\nvoid Worker::work() {\n  inline_helper();\n  base_helper();\n  svc_->run();\n  free_helper();\n  exported_free_helper();\n}\n}\n",
        ),
        (
            "wrong/decoy.h",
            "namespace other {\nclass Decoy {\n public:\n  void run() {}\n  void inline_helper() {}\n  void base_helper() {}\n};\nvoid free_helper();\nAPI_EXPORT void exported_free_helper();\n}\n",
        ),
        (
            "wrong/decoy.cc",
            "#include \"decoy.h\"\nnamespace other {\nvoid free_helper() {}\nvoid exported_free_helper() {}\n}\n",
        ),
    ]);

    for (label, right, wrong) in [
        (
            "inline sibling in .h",
            "include/worker.h#inline_helper",
            "wrong/decoy.h#inline_helper",
        ),
        (
            "inherited base in .h",
            "include/base.h#base_helper",
            "wrong/decoy.h#base_helper",
        ),
        (
            "member field in .h",
            "include/svc.h#run",
            "wrong/decoy.h#run",
        ),
        (
            "namespace free fn in .h",
            "src/svc.cc#free_helper",
            "wrong/decoy.cc#free_helper",
        ),
        (
            "exported free fn in .h",
            "src/svc.cc#exported_free_helper",
            "wrong/decoy.cc#exported_free_helper",
        ),
    ] {
        assert!(
            has_call_edge(&engine, right, "src/worker.cc"),
            "{label}: expected src/worker.cc to call {right}"
        );
        assert!(
            !has_call_edge(&engine, wrong, "src/worker.cc"),
            "{label}: expected src/worker.cc not to call decoy {wrong}"
        );
    }
}

#[test]
fn pure_c_header_with_extern_c_guard_links_to_c_definition() {
    let (_dir, engine) = build_fixture(&[
        (
            "include/right.h",
            "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint c_helper(int x);\n#ifdef __cplusplus\n}\n#endif\n",
        ),
        (
            "src/right.c",
            "#include \"../include/right.h\"\nint c_helper(int x) { return x + 1; }\n",
        ),
        ("wrong/decoy.h", "int c_helper(int x);\n"),
        (
            "wrong/decoy.c",
            "#include \"decoy.h\"\nint c_helper(int x) { return x - 1; }\n",
        ),
        (
            "app/main.c",
            "#include \"../include/right.h\"\nint main(void) { return c_helper(1); }\n",
        ),
    ]);

    assert!(
        has_call_edge(&engine, "src/right.c#c_helper", "app/main.c"),
        "expected app/main.c to call src/right.c#c_helper"
    );
    assert!(
        !has_call_edge(&engine, "wrong/decoy.c#c_helper", "app/main.c"),
        "expected app/main.c not to call wrong/decoy.c#c_helper"
    );
}

#[test]
fn cpp_test_cc_is_classified_as_test_path() {
    let (_dir, engine) = build_fixture(&[
        (
            "include/calc.h",
            "namespace calc {\nint add(int a, int b);\n}\n",
        ),
        (
            "src/calc.cc",
            "#include \"../include/calc.h\"\nnamespace calc {\nint add(int a, int b) { return a + b; }\n}\n",
        ),
        (
            "src/calc_test.cc",
            "#include \"../include/calc.h\"\nvoid test_add() { calc::add(1, 2); }\n",
        ),
    ]);

    let (hits, _) = engine
        .impact("src/calc.cc#add", ImpactDirection::Callers, 1, true)
        .unwrap();
    assert!(
        hits.iter()
            .any(|h| h.file_path == "src/calc_test.cc" && h.edge_kind == "TESTED_BY"),
        "expected src/calc_test.cc to reach src/calc.cc#add via TESTED_BY, got {hits:?}"
    );
}
