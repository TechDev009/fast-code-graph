use std::collections::HashMap;

use fcg_core::graph::{EnrichSiteKind, HeuristicCallSite};
use fcg_core::sem_cas::{edges_key, SemCasStore, NS_LSP_MISSES};
use fcg_lsp::security::canonicalize_root;

use super::enrich::{
    callee_offset, filter_enrich_sites, find_callee_col_1based, group_enrich_sites,
};

#[test]
fn callee_offset_skips_substrings_and_prefers_calls() {
    let at = |line| callee_offset(line, "get");
    assert_eq!(at("widget.get()"), Some(7));
    assert_eq!(at("let get = map.get(k)"), Some(14));
    assert_eq!(at("forget(x)"), None);
}

#[test]
fn find_callee_col_counts_chars_not_bytes_and_rejects_misses() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = canonicalize_root(dir.path()).expect("root");
    std::fs::write(
        root.join("a.ts"),
        "const s = \"é\"; x.run();\nconst e = \"😀\"; y.run();\nother();\n",
    )
    .expect("write");
    let mut cache = HashMap::new();

    // `é` is 2 bytes but 1 UTF-16 unit, so the 1-based column of `run` is 18.
    assert_eq!(
        find_callee_col_1based(&root, "a.ts", 1, "run", &mut cache),
        Some(18)
    );
    // `😀` is 1 char but 2 UTF-16 units: a char count would give 18.
    assert_eq!(
        find_callee_col_1based(&root, "a.ts", 2, "run", &mut cache),
        Some(19)
    );
    assert_eq!(
        find_callee_col_1based(&root, "a.ts", 3, "run", &mut cache),
        None
    );
    assert_eq!(
        find_callee_col_1based(&root, "a.ts", 99, "run", &mut cache),
        None
    );
    assert_eq!(
        find_callee_col_1based(&root, "../escape.ts", 1, "run", &mut cache),
        None
    );
}

#[test]
fn group_enrich_sites_partitions_by_server_group_and_sorts_by_file_and_line() {
    let mk = |file: &str, line: u32, callee: &str| HeuristicCallSite {
        file_path: file.to_owned(),
        file_hash: [0; 32],
        caller_symbol: "main".to_owned(),
        callee_name: callee.to_owned(),
        line,
        candidate_count: 1,
        kind: EnrichSiteKind::Heuristic,
    };
    let groups = group_enrich_sites(vec![
        mk("src/b.ts", 20, "foo"),
        mk("src/lib.rs", 15, "bar"),
        mk("src/a.js", 5, "baz"),
        mk("src/b.ts", 4, "qux"),
        mk("src/lib.rs", 3, "alpha"),
    ]);
    // `.ts` and `.js` share the TypeScript server group; `.rs` is its own group.
    assert_eq!(groups.len(), 2);
    let ts_group: Vec<(&str, u32)> = groups[0]
        .iter()
        .map(|s| (s.file_path.as_str(), s.line))
        .collect();
    assert_eq!(
        ts_group,
        vec![("src/a.js", 5), ("src/b.ts", 4), ("src/b.ts", 20)]
    );
    let rs_group: Vec<(&str, u32)> = groups[1]
        .iter()
        .map(|s| (s.file_path.as_str(), s.line))
        .collect();
    assert_eq!(rs_group, vec![("src/lib.rs", 3), ("src/lib.rs", 15)]);
}

#[test]
fn cached_misses_do_not_use_up_the_query_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sem_cas = SemCasStore::new(dir.path().to_path_buf());
    let sites: Vec<_> = (1..=2000)
        .map(|line| HeuristicCallSite {
            file_path: "a.rs".to_owned(),
            file_hash: [1; 32],
            caller_symbol: "main".to_owned(),
            callee_name: "run".to_owned(),
            line,
            candidate_count: 1,
            kind: EnrichSiteKind::Heuristic,
        })
        .collect();
    let misses: Vec<(u32, String)> = (1..=1500).map(|line| (line, "run".to_owned())).collect();
    sem_cas
        .put(NS_LSP_MISSES, &edges_key("a.rs", &[1; 32]), &misses)
        .expect("put");

    let (kept, skipped) = filter_enrich_sites(sites, 2, false, &sem_cas);
    assert_eq!(skipped, 1500);
    assert_eq!(
        kept.iter().map(|s| s.line).collect::<Vec<_>>(),
        [1501, 1502]
    );
}
