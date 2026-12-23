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

#[test]
fn a_global_table_path_names_the_module_file() {
    let files = [
        (
            "lua/kit/util/init.lua",
            "local M = {}\nfunction M.tongue(x) return x end\nreturn M\n",
        ),
        (
            "lua/kit/health.lua",
            "local M = {}\nfunction M.check()\n  return Kit.util.tongue(1)\nend\nreturn M\n",
        ),
        (
            "lua/kit/other.lua",
            "local M = {}\nfunction M.stray(opts)\n  return vim.util.tongue(1) + opts.util.tongue(2)\nend\nreturn M\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lua/kit/util/init.lua#tongue"),
        ["lua/kit/health.lua:check"]
    );
}
