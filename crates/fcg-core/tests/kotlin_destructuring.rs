use fcg_core::Engine;
use tempfile::TempDir;

/// The grammar predates `[a, b]` destructuring and lost everything declared after it.
#[test]
fn square_bracket_destructuring_keeps_the_declarations_after_it() {
    let dir = TempDir::new().expect("tempdir");
    let source = "package kit\n\npublic fun <A, B> Iterable<Pair<A, B>>.split(): Pair<List<A>, List<B>> =\n  fold(emptyList<A>() to emptyList<B>()) { [l, r], x ->\n    l + x.first to r\n  }\n\npublic fun <A> pick(pairs: List<Pair<A, A>>): List<A> =\n  pairs.map { [a, _] -> a }\n\nfun walk(m: Map<Int, Int>) {\n  for ([k, v] in m) println(k + v)\n  val [x, y] = 1 to 2\n  val names = arrayOf(\"a\")[0]\n}\n\npublic fun afterAll(): Int = 1\n";
    std::fs::write(dir.path().join("Kit.kt"), source).expect("write");
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let entries = engine.outline(&["Kit.kt".to_owned()], 3).expect("outline");

    let outline = format!("{entries:?}");
    for name in ["split", "pick", "walk", "afterAll"] {
        assert!(outline.contains(name), "{name}: {outline}");
    }
}
