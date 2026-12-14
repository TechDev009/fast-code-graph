use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FindKind};
use tempfile::TempDir;

#[test]
fn polyglot_extractors_and_generic_fallback_work_end_to_end() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    // Python
    fs::create_dir_all(root.join("py")).expect("mkdir py");
    fs::write(
        root.join("py/calc.py"),
        "def compute_tax(amount):\n    return amount * 0.18\n",
    )
    .expect("write py");
    fs::write(
        root.join("py/service.py"),
        "from .calc import compute_tax\n\ndef invoice_total(x):\n    return compute_tax(x)\n",
    )
    .expect("write py service");

    // Go
    fs::create_dir_all(root.join("go/mathutil")).expect("mkdir go");
    fs::write(
        root.join("go/mathutil/mathutil.go"),
        "package mathutil\n\nfunc DoubleVal(n int) int {\n\treturn n * 2\n}\n",
    )
    .expect("write go");

    // Java
    fs::create_dir_all(root.join("java")).expect("mkdir java");
    fs::write(
        root.join("java/OrderService.java"),
        "public class OrderService {\n  public int checkout() { return 1; }\n}\n",
    )
    .expect("write java");

    // C++
    fs::create_dir_all(root.join("cpp")).expect("mkdir cpp");
    fs::write(
        root.join("cpp/engine.hpp"),
        "class FastEngine {\npublic:\n  int start() { return 0; }\n};\n",
    )
    .expect("write cpp");

    // C#
    fs::create_dir_all(root.join("cs")).expect("mkdir cs");
    fs::write(
        root.join("cs/Worker.cs"),
        "public class Worker {\n  public void RunJob() {}\n}\n",
    )
    .expect("write cs");

    // Ruby
    fs::create_dir_all(root.join("rb")).expect("mkdir rb");
    fs::write(
        root.join("rb/greeter.rb"),
        "class Greeter\n  def say_hi\n    'hi'\n  end\nend\n",
    )
    .expect("write rb");

    // PHP
    fs::create_dir_all(root.join("php")).expect("mkdir php");
    fs::write(
        root.join("php/Billing.php"),
        "<?php\nclass Billing {\n  public function charge() { return true; }\n}\n",
    )
    .expect("write php");

    // Bash
    fs::create_dir_all(root.join("scripts")).expect("mkdir sh");
    fs::write(
        root.join("scripts/deploy.sh"),
        "#!/usr/bin/env bash\nrun_deploy() {\n  echo ok\n}\n",
    )
    .expect("write sh");

    // Generic fallback: Swift + SQL
    fs::create_dir_all(root.join("ios")).expect("mkdir swift");
    fs::write(
        root.join("ios/Router.swift"),
        "public struct AppRouter {\n  public func navigateHome() {}\n}\n",
    )
    .expect("write swift");
    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE audit_events (id INT PRIMARY KEY);\n",
    )
    .expect("write sql");

    let engine = Engine::open(root).expect("open");
    let stats = engine.sync().expect("sync");
    assert_eq!(stats.files_indexed, 11);

    // Python cross-file impact
    let (py_imp, _) = engine
        .impact("compute_tax", ImpactDirection::Callers, 2, false)
        .expect("py impact");
    assert!(
        py_imp.iter().any(|h| h.symbol == "invoice_total"),
        "expected Python cross-file caller invoice_total"
    );

    // Verify symbols extracted across Go, Java, C++, C#, Ruby, PHP, Bash, Swift, SQL
    for (sym, expected_path) in [
        ("DoubleVal", "go/mathutil/mathutil.go"),
        ("OrderService", "java/OrderService.java"),
        ("FastEngine", "cpp/engine.hpp"),
        ("Worker", "cs/Worker.cs"),
        ("Greeter", "rb/greeter.rb"),
        ("Billing", "php/Billing.php"),
        ("run_deploy", "scripts/deploy.sh"),
        ("AppRouter", "ios/Router.swift"),
        ("audit_events", "schema.sql"),
    ] {
        let hits = engine.find(sym, FindKind::Symbol, None).expect("find");
        assert!(
            hits.iter().any(|h| h.path == expected_path),
            "expected symbol {sym} in {expected_path}, got {hits:?}"
        );
    }
}
