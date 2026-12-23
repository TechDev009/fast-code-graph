use crate::graph::dispatch::TraitDispatch;
use std::collections::{HashMap, HashSet};

use super::resolve::*;
use super::types::{BuildSymbol, ReexportMap};
use crate::ids::{FileId, SymbolId};
use crate::ir::Lang;

#[test]
fn dense_wildcard_reexports_finish() {
    // Every file re-exports every other: unmemoized this is 39^8 visits.
    let ids: Vec<FileId> = (0..40).map(FileId::from_index).collect();
    let reexports: ReexportMap = ids
        .iter()
        .map(|&from| {
            let to = ids.iter().filter(|&&t| t != from);
            (from, to.map(|&t| (t, Vec::new(), true)).collect())
        })
        .collect();
    assert!(resolve_exported_symbol(ids[0], "missing", &HashMap::new(), &reexports, 0).is_none());
}
#[test]
fn python_stdlib_is_detected_as_package_specifier() {
    assert!(is_package_specifier(Lang::Python, "json"));
    assert!(is_package_specifier(Lang::Python, "urllib.parse"));
    assert!(!is_package_specifier(Lang::Python, "my_local_pkg"));
    assert!(!is_package_specifier(Lang::Python, ".relative"));
}

#[test]
fn trait_dispatch_prefers_near_implementors() {
    use crate::ir::SymbolKind;
    let near_fid = FileId::from_index(0);
    let far_fid = FileId::from_index(1);
    let caller_fid = FileId::from_index(2);
    let near_m = SymbolId::from_index(0);
    let far_m = SymbolId::from_index(1);
    let caller_m = SymbolId::from_index(2);
    let symbols = vec![
        BuildSymbol {
            id: near_m,
            file_id: near_fid,
            name: "run".to_owned(),
            parent: Some("NearImpl".to_owned()),
            kind: SymbolKind::Method,
            line_start: 1,
            line_end: 2,
            signature: String::new(),
            flags: 0,
        },
        BuildSymbol {
            id: far_m,
            file_id: far_fid,
            name: "run".to_owned(),
            parent: Some("FarImpl".to_owned()),
            kind: SymbolKind::Method,
            line_start: 1,
            line_end: 2,
            signature: String::new(),
            flags: 0,
        },
        BuildSymbol {
            id: caller_m,
            file_id: caller_fid,
            name: "go".to_owned(),
            parent: None,
            kind: SymbolKind::Function,
            line_start: 1,
            line_end: 2,
            signature: String::new(),
            flags: 0,
        },
    ];
    let implementors = HashMap::from([(
        "Runner".to_owned(),
        vec!["NearImpl".to_owned(), "FarImpl".to_owned()],
    )]);
    let methods = HashMap::from([
        (("NearImpl".to_owned(), "run".to_owned()), vec![near_m]),
        (("FarImpl".to_owned(), "run".to_owned()), vec![far_m]),
    ]);
    let files = vec![
        "app/near.rs".to_owned(),
        "other/far.rs".to_owned(),
        "app/main.rs".to_owned(),
    ];
    let imported = HashSet::from([near_fid]);
    let scope = CallerScope {
        file_id: caller_fid,
        rel_path: "app/main.rs",
        is_test: false,
        imported: &imported,
        files: &files,
    };
    let mut dispatch = TraitDispatch::new(&implementors, &methods);
    // One declaration of `Runner`: a call may land on either implementor.
    assert_eq!(
        dispatch.others_scoped("Runner", "run", caller_m, &scope, &symbols, &[]),
        vec![near_m, far_m]
    );
    let mut symbols = symbols;
    let mut declared = Vec::new();
    for file_id in [near_fid, far_fid] {
        let id = SymbolId::from_index(symbols.len());
        symbols.push(BuildSymbol {
            id,
            file_id,
            name: "Runner".to_owned(),
            parent: None,
            kind: SymbolKind::Trait,
            line_start: 1,
            line_end: 2,
            signature: String::new(),
            flags: 0,
        });
        declared.push(id);
    }
    assert_eq!(
        dispatch.others_scoped("Runner", "run", caller_m, &scope, &symbols, &declared),
        vec![near_m]
    );
}

#[test]
fn resolve_overlay_targets_uses_target_hash_and_survives_line_shifts() {
    use super::overlay::resolve_overlay_targets;
    use crate::ir::SymbolKind;
    use crate::sem_cas::SemanticEdgeRecord;
    let fid = FileId::from_index(0);
    let a = SymbolId::from_index(0);
    let b = SymbolId::from_index(1);
    let symbols = vec![
        BuildSymbol {
            id: a,
            file_id: fid,
            name: "run_a".to_owned(),
            parent: None,
            kind: SymbolKind::Function,
            line_start: 20,
            line_end: 25,
            signature: String::new(),
            flags: 0,
        },
        BuildSymbol {
            id: b,
            file_id: fid,
            name: "real_impl".to_owned(),
            parent: None,
            kind: SymbolKind::Function,
            line_start: 30,
            line_end: 35,
            signature: String::new(),
            flags: 0,
        },
    ];
    let by_rel = HashMap::from([("t.rs", fid)]);
    let local_to_global = vec![vec![a, b]];
    let matching_hash = [7u8; 32];
    let stale_hash = [9u8; 32];
    let hashes = HashMap::from([("t.rs", matching_hash)]);

    // Line-shift survival: stale hash falls back to unique exact-name match.
    let shifted = vec![
        SemanticEdgeRecord {
            line: 5,
            callee: "run_a".to_owned(),
            target_rel_path: "t.rs".to_owned(),
            target_line: 10,
            target_hash: stale_hash,
        },
        SemanticEdgeRecord {
            line: 5,
            callee: "run_a".to_owned(),
            target_rel_path: "t.rs".to_owned(),
            target_line: 22,
            target_hash: stale_hash,
        },
    ];
    assert_eq!(
        resolve_overlay_targets(
            &shifted,
            5,
            "run_a",
            &by_rel,
            &local_to_global,
            &symbols,
            &hashes
        ),
        vec![a]
    );

    // Matching target_hash trusts exact target_line even for aliased symbols (`alias` -> `real_impl`).
    let aliased = vec![SemanticEdgeRecord {
        line: 8,
        callee: "alias".to_owned(),
        target_rel_path: "t.rs".to_owned(),
        target_line: 30,
        target_hash: matching_hash,
    }];
    assert_eq!(
        resolve_overlay_targets(
            &aliased,
            8,
            "alias",
            &by_rel,
            &local_to_global,
            &symbols,
            &hashes
        ),
        vec![b]
    );

    // Stale target_hash refuses to bind an aliased call to whatever shifted onto target_line.
    let aliased_stale = vec![SemanticEdgeRecord {
        line: 8,
        callee: "alias".to_owned(),
        target_rel_path: "t.rs".to_owned(),
        target_line: 32,
        target_hash: stale_hash,
    }];
    assert!(resolve_overlay_targets(
        &aliased_stale,
        8,
        "alias",
        &by_rel,
        &local_to_global,
        &symbols,
        &hashes
    )
    .is_empty());
}

#[test]
fn default_overlay_stays_below_static_tiers_while_override_preempts_resolved() {
    use super::CodeGraph;
    use crate::ir::{ParsedFile, RawCall, RawSymbol, SymbolKind};
    use crate::sem_cas::SemanticEdgeRecord;

    let mut caller_pf = ParsedFile::empty(Lang::Rust, b"");
    caller_pf.line_count = 10;
    caller_pf.symbols.push(RawSymbol {
        name: "go".to_owned(),
        parent: None,
        kind: SymbolKind::Function,
        line_start: 1,
        line_end: 5,
        signature: "fn go()".to_owned(),
        flags: 0,
    });
    caller_pf.calls.push(RawCall {
        caller_sym_idx: Some(0),
        receiver: Some("Svc".to_owned()),
        callee: "run".to_owned(),
        line: 3,
    });

    let mut svc_pf = ParsedFile::empty(Lang::Rust, b"");
    svc_pf.line_count = 10;
    svc_pf.symbols.push(RawSymbol {
        name: "run".to_owned(),
        parent: Some("Svc".to_owned()),
        kind: SymbolKind::Method,
        line_start: 2,
        line_end: 4,
        signature: "fn run(&self)".to_owned(),
        flags: 0,
    });

    let mut alt_pf = ParsedFile::empty(Lang::Rust, b"");
    alt_pf.line_count = 10;
    alt_pf.symbols.push(RawSymbol {
        name: "run".to_owned(),
        parent: Some("Alt".to_owned()),
        kind: SymbolKind::Method,
        line_start: 2,
        line_end: 4,
        signature: "fn run(&self)".to_owned(),
        flags: 0,
    });

    let parsed = vec![
        ("a.rs".to_owned(), caller_pf),
        ("alt.rs".to_owned(), alt_pf),
        ("svc.rs".to_owned(), svc_pf),
    ];
    let alt_hash = [5u8; 32];
    let hashes = HashMap::from([("alt.rs", alt_hash)]);
    let overlay = HashMap::from([(
        "a.rs".to_owned(),
        vec![SemanticEdgeRecord {
            line: 3,
            callee: "run".to_owned(),
            target_rel_path: "alt.rs".to_owned(),
            target_line: 3,
            target_hash: alt_hash,
        }],
    )]);

    // Default `edge_overlays` (Tier 1d) must NOT override Tier 1b static `Svc::run`.
    let g_default = CodeGraph::build_with_overlays(
        std::path::Path::new("."),
        &parsed,
        &overlay,
        &HashMap::new(),
        &hashes,
    );
    let go = g_default.lookup_symbols_by_name_ci("go")[0].id;
    let default_targets: Vec<&str> = g_default
        .outgoing_edges(go)
        .filter_map(|e| g_default.file_path(g_default.symbol(e.target)?.file_id))
        .collect();
    assert_eq!(default_targets, vec!["svc.rs"]);

    // Opt-in `override_overlays` (from `--verify-resolved`) DOES override Tier 1b static `Svc::run`.
    let g_override = CodeGraph::build_with_overlays(
        std::path::Path::new("."),
        &parsed,
        &HashMap::new(),
        &overlay,
        &hashes,
    );
    let go2 = g_override.lookup_symbols_by_name_ci("go")[0].id;
    let override_targets: Vec<&str> = g_override
        .outgoing_edges(go2)
        .filter_map(|e| g_override.file_path(g_override.symbol(e.target)?.file_id))
        .collect();
    assert_eq!(override_targets, vec!["alt.rs"]);
}

#[test]
fn a_definition_inside_a_symbol_is_not_that_symbol() {
    use super::overlay::resolve_overlay_targets;
    use crate::ir::SymbolKind;
    use crate::sem_cas::SemanticEdgeRecord;
    let fid = FileId::from_index(0);
    let sym = |i, name: &str, kind, line_start, line_end| BuildSymbol {
        id: SymbolId::from_index(i),
        file_id: fid,
        name: name.to_owned(),
        parent: None,
        kind,
        line_start,
        line_end,
        signature: String::new(),
        flags: 0,
    };
    let symbols = vec![
        sym(0, "t.rs", SymbolKind::File, 1, 40),
        sym(1, "Handlers", SymbolKind::Struct, 1, 4),
        sym(2, "dispatch", SymbolKind::Function, 10, 20),
    ];
    let by_rel = HashMap::from([("t.rs", fid)]);
    let all = vec![symbols.iter().map(|s| s.id).collect()];
    let hashes = HashMap::from([("t.rs", [7u8; 32])]);
    // A closure or parameter, a function-pointer field, and a line in no symbol at all.
    for target_line in [11, 2, 30] {
        let record = SemanticEdgeRecord {
            line: 5,
            callee: "on_done".to_owned(),
            target_rel_path: "t.rs".to_owned(),
            target_line,
            target_hash: [7u8; 32],
        };
        let found =
            resolve_overlay_targets(&[record], 5, "on_done", &by_rel, &all, &symbols, &hashes);
        assert!(found.is_empty(), "line {target_line} resolved to {found:?}");
    }
}
