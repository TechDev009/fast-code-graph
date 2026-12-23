use fcg_core::Engine;
use tempfile::TempDir;

#[test]
fn explore_lists_callers_and_callees_apart() {
    let dir = TempDir::new().expect("tempdir");
    let source = "fn load_settings() {}\n\nfn start_server() {\n    load_settings();\n    bind_listener();\n}\n\nfn bind_listener() {}\n\nfn run_application() {\n    start_server();\n}\n";
    std::fs::write(dir.path().join("main.rs"), source).expect("write");
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let result = engine
        .explore("start_server", None, 4, 1, false)
        .expect("explore");
    let names = |hits: &[fcg_core::graph::ImpactHit]| {
        let mut names: Vec<_> = hits.iter().map(|h| h.symbol.clone()).collect();
        names.sort();
        names
    };
    assert_eq!(names(&result.related), ["run_application"]);
    assert_eq!(names(&result.callees), ["bind_listener", "load_settings"]);

    let out = engine.format_explore(&result, 1000);
    let (callers, callees) = out.split_once("# callees:").expect("callees section");
    assert!(callers.contains("# callers:") && callers.contains("run_application"));
    assert!(callees.contains("load_settings"), "{out}");
}
