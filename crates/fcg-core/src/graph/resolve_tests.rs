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
