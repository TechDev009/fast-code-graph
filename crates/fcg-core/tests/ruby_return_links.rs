use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

#[test]
fn a_call_on_what_a_method_builds_reaches_that_class() {
    let files = [
        (
            "lib/sanitizer.rb",
            "module Kit\n  class Sanitizer\n    def scrub(x)\n      x\n    end\n  end\nend\n",
        ),
        (
            "lib/other.rb",
            "class Other\n  def scrub(x)\n    x\n  end\nend\n",
        ),
        (
            "lib/helpers.rb",
            "module Helpers\n  def cleaner\n    @cleaner ||= Kit::Sanitizer.new(1)\n  end\nend\n",
        ),
        (
            "app/signup.rb",
            "class Signup\n  def create\n    cleaner.scrub(:x)\n  end\nend\n",
        ),
    ];
    let dir = TempDir::new().expect("tempdir");
    for (name, source) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");
    let callers = |target: &str| -> Vec<String> {
        let (hits, _) = engine
            .impact(target, ImpactDirection::Callers, 1, true)
            .expect("impact");
        hits.iter()
            .filter(|h| h.edge_kind != "IMPORTS")
            .map(|h| format!("{}:{}", h.file_path, h.symbol))
            .collect()
    };
    assert_eq!(callers("lib/sanitizer.rb#scrub"), ["app/signup.rb:create"]);
    assert_eq!(callers("lib/other.rb#scrub"), [""; 0]);
}
