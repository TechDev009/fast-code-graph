use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

const LIB: &str = "class Writer:\n    def flush_buffer(self):\n        return 1\n\n\nclass Other:\n    def flush_buffer(self):\n        return 2\n";

const APP: &str = "import io\nfrom lib import Writer\n\n\ndef typed(w: Writer):\n    w.flush_buffer()\n\n\ndef untyped(x: io.BytesIO):\n    x.flush_buffer()\n\n\ndef decoys(x):\n    # x.flush_buffer()\n    log(\"flush_buffer()\")\n    x.flush_buffer_now()\n    keep = x.flush_buffer\n";

fn repo() -> (TempDir, Engine) {
    let dir = TempDir::new().expect("tempdir");
    for (name, source) in [("lib.py", LIB), ("app.py", APP), ("test_app.py", APP)] {
        std::fs::write(dir.path().join(name), source).expect("write");
    }
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");
    (dir, engine)
}

fn listed(engine: &Engine, target: &str, include_tests: bool) -> Vec<(String, u32)> {
    let found = engine.mentions(target, include_tests).expect("mentions");
    found.into_iter().map(|m| (m.path, m.line)).collect()
}

#[test]
fn a_call_tied_to_no_definition_is_listed_and_nothing_else_is() {
    let (_dir, engine) = repo();
    let untyped = [("app.py".to_owned(), 10)];
    assert_eq!(listed(&engine, "lib.py#flush_buffer", false), untyped);
    assert_eq!(listed(&engine, "flush_buffer", true).len(), 2);
}

#[test]
fn the_list_is_labelled_and_apart_from_the_callers() {
    let (_dir, engine) = repo();
    let (hits, hidden) = engine
        .impact("flush_buffer", ImpactDirection::Callers, 1, false)
        .expect("impact");
    let found = engine.mentions("flush_buffer", false).expect("mentions");
    let out =
        engine.format_impact_with_mentions("flush_buffer", 1, &hits, hidden, 800, None, &found);
    let (callers, leads) = out.split_once("# unresolved").expect("labelled list");
    assert!(
        callers.contains("typed:5") && !callers.contains("untyped"),
        "{out}"
    );
    assert!(leads.contains("app.py: untyped:10"), "{out}");
}

#[test]
fn a_name_nothing_else_calls_adds_no_list() {
    let (_dir, engine) = repo();
    assert!(listed(&engine, "typed", false).is_empty());
    assert!(listed(&engine, "lib.py", false).is_empty());
}

#[test]
fn a_declaration_or_a_doctest_is_not_a_call() {
    let dir = TempDir::new().expect("tempdir");
    let files = [
        ("closed.cc", "void on_closed(int state) {}\n"),
        (
            "closed.h",
            "class File {\n  void on_closed(int state);\n  const char* on_closed(void);\n  ~on_closed();\n};\n",
        ),
        ("app.cc", "int run(S s) {\n  return std::on_closed(1);\n}\n"),
        (
            "made.cc",
            "void make() {\n  auto a = new on_closed(1);\n}\n",
        ),
        ("store.ts", "export function dump_all() {}\n"),
        (
            "types.ts",
            "export interface Body {\n  dump_all(): Promise<void>\n}\n",
        ),
        ("lib.py", "def render_row():\n    return 1\n"),
        (
            "doc.py",
            "def shown():\n    \"\"\"Example:\n\n    >>> render_row()\n    \"\"\"\n",
        ),
    ];
    for (name, source) in files {
        std::fs::write(dir.path().join(name), source).expect("write");
    }
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    assert_eq!(
        listed(&engine, "on_closed", false),
        [("app.cc".to_owned(), 2)]
    );
    assert!(listed(&engine, "dump_all", false).is_empty());
    assert!(listed(&engine, "render_row", false).is_empty());
}
