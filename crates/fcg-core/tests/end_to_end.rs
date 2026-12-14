use std::fs;

use fcg_core::budget::estimate_tokens;
use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FindKind};
use tempfile::TempDir;

#[test]
fn end_to_end_polyglot_index_find_outline_impact_and_slice() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    // 1. TypeScript workspace package + barrel re-export + caller + test file
    fs::create_dir_all(root.join("packages/core/src")).expect("mkdir core");
    fs::create_dir_all(root.join("apps/web/src")).expect("mkdir web");
    fs::create_dir_all(root.join("apps/web/test")).expect("mkdir web test");
    fs::create_dir_all(root.join("crates/demo/src")).expect("mkdir rust");

    fs::write(
        root.join("packages/core/package.json"),
        r#"{ "name": "@demo/core", "exports": { ".": "./src/index.ts" } }"#,
    )
    .expect("pkg.json");
    fs::write(
        root.join("packages/core/src/math.ts"),
        "export function computeScore(x: number): number {\n  return x * 2;\n}\n",
    )
    .expect("math.ts");
    fs::write(
        root.join("packages/core/src/index.ts"),
        "export { computeScore } from \"./math.ts\";\n",
    )
    .expect("index.ts");
    fs::write(
        root.join("apps/web/src/handler.ts"),
        "import { computeScore } from \"@demo/core\";\nexport function handleReq(n: number) {\n  return computeScore(n);\n}\n",
    )
    .expect("handler.ts");
    fs::write(
        root.join("apps/web/test/handler.test.ts"),
        "import { computeScore } from \"@demo/core\";\ntest(\"score\", () => { computeScore(10); });\n",
    )
    .expect("test.ts");

    // 2. Svelte SFC
    fs::write(
        root.join("apps/web/src/Card.svelte"),
        "<script lang=\"ts\">\nimport { computeScore } from \"@demo/core\";\nexport function formatScore(v: number) { return computeScore(v); }\n</script>\n<Badge />\n",
    )
    .expect("svelte");

    // 3. Rust crate with mod + use
    fs::write(
        root.join("crates/demo/Cargo.toml"),
        "[package]\nname = \"demo-engine\"\nversion = \"0.1.0\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        root.join("crates/demo/src/util.rs"),
        "pub fn fast_hash(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("util.rs");
    fs::write(
        root.join("crates/demo/src/lib.rs"),
        "pub mod util;\nuse crate::util::fast_hash;\npub fn run_engine(s: &str) -> usize {\n    fast_hash(s)\n}\n",
    )
    .expect("lib.rs");

    // 4. Markdown + TOML non-code files (often missed by other graph tools)
    fs::write(
        root.join("README.md"),
        "# Fast Code Graph\n\n## Token Budget Architecture\nSupports zero-bloat indexing.\n",
    )
    .expect("readme");

    let engine = Engine::open(root).expect("open");
    let stats = engine.sync().expect("sync");
    assert_eq!(stats.files_indexed, 10);
    assert!(stats.symbols_indexed >= 10);
    assert!(stats.edges_indexed >= 4);

    // Hybrid find: finds non-code Markdown text & heading via trigram + structured extractor
    let md_hits = engine
        .find("zero-bloat", FindKind::All, None)
        .expect("find md");
    assert!(
        md_hits.iter().any(|h| h.path == "README.md"),
        "expected trigram find to match README.md"
    );

    // Impact cone on `computeScore` chases `@demo/core` barrel -> `packages/core/src/math.ts`
    // and finds `handleReq` + `formatScore` while hiding `handler.test.ts` by default.
    let (impact_no_tests, hidden_tests) = engine
        .impact("computeScore", ImpactDirection::Callers, 2, false)
        .expect("impact");
    assert!(
        impact_no_tests.iter().any(|h| h.symbol == "handleReq"),
        "expected handleReq caller via workspace package + barrel re-export"
    );
    assert!(
        impact_no_tests.iter().any(|h| h.symbol == "formatScore"),
        "expected Svelte SFC caller formatScore"
    );
    assert!(
        hidden_tests >= 1,
        "expected test caller to be hidden by default"
    );

    // Rust cross-module impact
    let (rust_impact, _) = engine
        .impact("fast_hash", ImpactDirection::Callers, 2, false)
        .expect("rust impact");
    assert!(
        rust_impact.iter().any(|h| h.symbol == "run_engine"),
        "expected run_engine caller in crates/demo/src/lib.rs"
    );

    // Outline returns compact skeletons with exact line spans
    let outline = engine
        .outline(&["crates/demo/src/lib.rs".to_owned()], 1)
        .expect("outline");
    assert!(outline.iter().any(|e| e.signature.contains("run_engine")));

    // Slice reads exact lines and enforces token budget
    let slices = engine
        .slice(&["packages/core/src/math.ts:1-3".to_owned()], 0)
        .expect("slice");
    let rendered = engine.format_slice(&slices, 200);
    assert!(rendered.contains("computeScore"));
    assert!(estimate_tokens(&rendered) <= 200);
}
