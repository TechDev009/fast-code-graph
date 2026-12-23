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
