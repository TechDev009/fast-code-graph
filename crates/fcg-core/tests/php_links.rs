use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

/// `caller_file:caller` for every caller of `target`.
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
        .map(|h| format!("{}:{}", h.file_path, h.symbol))
        .collect();
    found.sort();
    found
}

const CALLER: &str = "<?php\nnamespace Kit\\Adapter;\nclass Reader {\n  public function read() { stream_from_text('a'); }\n}\n";

#[test]
fn a_global_function_is_reached_from_any_namespace() {
    let files = [
        (
            "lib/helpers.php",
            "<?php\nfunction stream_from_text(string $c) { return $c; }\n",
        ),
        ("src/Reader.php", CALLER),
    ];
    assert_eq!(
        callers(&files, "lib/helpers.php#stream_from_text"),
        ["src/Reader.php:read"]
    );
}

#[test]
fn a_namespaced_function_is_not_taken_for_a_global_one() {
    let files = [
        (
            "lib/helpers.php",
            "<?php\nnamespace Elsewhere;\nfunction stream_from_text(string $c) { return $c; }\n",
        ),
        ("src/Reader.php", CALLER),
    ];
    assert_eq!(callers(&files, "lib/helpers.php#stream_from_text"), [""; 0]);
}

#[test]
fn a_trait_is_inherited_through_an_aliased_parent() {
    let files = [
        (
            "src/Retries.php",
            "<?php\nnamespace Kit;\ntrait Retries { protected function retryScenario($f) {} }\n",
        ),
        (
            "src/AdapterCase.php",
            "<?php\nnamespace Kit;\nuse Vendor\\TestCase;\nabstract class AdapterCase extends TestCase { use Retries; }\n",
        ),
        (
            "tests/azure/AzureTest.php",
            "<?php\nnamespace Kit\\Azure;\nuse Kit\\AdapterCase as TestCase;\nclass AzureTest extends TestCase {\n  public function testIt() { $this->retryScenario(1); }\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/Retries.php#retryScenario"),
        ["tests/azure/AzureTest.php:testIt"]
    );
}
