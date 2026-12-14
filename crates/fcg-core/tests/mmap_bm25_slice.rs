use std::fs;

use fcg_core::bm25::{split_identifiers, Bm25Index};
use fcg_core::graph::{CodeGraph, ImpactDirection};
use fcg_core::trigram::TrigramIndex;
use fcg_core::{Engine, FindKind};
use tempfile::tempdir;

#[test]
fn identifier_splitting_handles_camel_snake_and_paths() {
    let toks = split_identifiers("src/auth/refreshAuthSessionWithBackoff.ts");
    assert!(toks.contains(&"auth".to_owned()));
    assert!(toks.contains(&"refresh".to_owned()));
    assert!(toks.contains(&"session".to_owned()));
    assert!(toks.contains(&"backoff".to_owned()));
    // Stopwords and extensions are stripped.
    assert!(!toks.contains(&"src".to_owned()));
    assert!(!toks.contains(&"ts".to_owned()));

    let acronym = split_identifiers("parseHTTPResponse_v2");
    assert!(acronym.contains(&"parse".to_owned()));
    assert!(acronym.contains(&"http".to_owned()));
    assert!(acronym.contains(&"response".to_owned()));
    assert!(acronym.contains(&"v2".to_owned()));
}

#[test]
fn mmap_roundtrip_conceptual_bm25_and_symbol_slicing() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    fs::create_dir_all(root.join("src/auth")).expect("mkdir");
    fs::write(root.join(".gitignore"), ".env\n").expect("gitignore");
    fs::write(root.join(".env"), "API_SECRET=super_secret_value\n").expect("env");
    fs::write(
        root.join("src/auth/retry.ts"),
        r#"export function refreshAuthSessionWithBackoff(token: string): string {
  return token.trim();
}

export function runLoginFlow(token: string): string {
  return refreshAuthSessionWithBackoff(token);
}
"#,
    )
    .expect("write retry.ts");

    // 1. Index on first engine instance.
    {
        let engine = Engine::open(root).expect("open");
        let stats = engine.sync().expect("sync");
        assert!(stats.files_indexed >= 1);
        assert!(stats.symbols_indexed >= 2);
    }

    // 2. Cold open on a brand-new Engine instance (reads mmap'd FCGCSR03, FCGTRIG2, FCGBM251).
    let cold = Engine::open(root).expect("cold open");

    // Multi-word conceptual query that does NOT appear verbatim anywhere in the file.
    let hits = cold
        .find("auth session backoff", FindKind::All, None)
        .expect("bm25 find");
    assert!(
        hits.iter()
            .any(|h| h.label.contains("refreshAuthSessionWithBackoff")),
        "expected conceptual BM25 match, got: {hits:?}"
    );

    // O(log N) impact query via name_index.
    let (imp_hits, _) = cold
        .impact(
            "refreshAuthSessionWithBackoff",
            ImpactDirection::Callers,
            2,
            false,
        )
        .expect("impact");
    assert!(
        imp_hits.iter().any(|h| h.symbol == "runLoginFlow"),
        "expected runLoginFlow caller, got: {imp_hits:?}"
    );

    // Symbol-name slicing: path#SymbolName and bare SymbolName.
    let by_path_sym = cold
        .slice(
            &["src/auth/retry.ts#refreshAuthSessionWithBackoff".to_owned()],
            0,
        )
        .expect("slice path#symbol");
    assert_eq!(by_path_sym.len(), 1);
    assert!(by_path_sym[0]
        .content
        .contains("refreshAuthSessionWithBackoff"));

    let by_bare_sym = cold
        .slice(&["runLoginFlow".to_owned()], 0)
        .expect("slice bare symbol");
    assert_eq!(by_bare_sym.len(), 1);
    assert!(by_bare_sym[0].content.contains("runLoginFlow"));

    // Security confinement: traversal and gitignored `.env` must remain blocked.
    let blocked = cold
        .slice(
            &[
                "../etc/passwd:1-5".to_owned(),
                ".env:1-1".to_owned(),
                ".env#API_SECRET".to_owned(),
            ],
            0,
        )
        .expect("blocked slice");
    assert!(blocked.is_empty());
}

#[test]
fn corrupt_or_truncated_mmap_files_fail_safely_and_auto_recover() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    fs::write(root.join("lib.rs"), "pub fn alpha_fn() -> u32 { 42 }\n").expect("write");
    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // Corrupt all three mmap index files with truncated/bad-magic bytes.
    fs::write(&engine.paths().graph_csr_path, b"FCGCSR02truncated").expect("corrupt graph");
    fs::write(&engine.paths().trigram_idx_path, b"FCGTRIG1bad").expect("corrupt trigram");
    fs::write(&engine.paths().bm25_idx_path, b"FCGBM251\xFF\xFF").expect("corrupt bm25");

    // Direct loads must reject corrupt files cleanly (no panics, no OOB reads).
    assert!(CodeGraph::load(&engine.paths().graph_csr_path).is_err());
    assert!(TrigramIndex::load(&engine.paths().trigram_idx_path).is_err());
    assert!(Bm25Index::load(&engine.paths().bm25_idx_path).is_err());

    // Engine transparently detects CorruptIndex and rebuilds cleanly.
    let fresh = Engine::open(root).expect("reopen");
    let hits = fresh
        .find("alpha_fn", FindKind::Symbol, None)
        .expect("auto-recover find");
    assert!(hits.iter().any(|h| h.path == "lib.rs"));

    // Missing trigram must return Some(empty), NOT None (which would trigger full-repo scan).
    let tri = TrigramIndex::load(&fresh.paths().trigram_idx_path).expect("load trigram");
    assert_eq!(
        tri.query_candidates("zzzz_nonexistent_token"),
        Some(Vec::new())
    );
    assert_eq!(tri.query_candidates("ab"), None);
}
