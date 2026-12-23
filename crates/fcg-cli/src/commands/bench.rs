use std::path::Path;
use std::time::Instant;

use fcg_core::budget::estimate_tokens;
use fcg_core::graph::ImpactDirection;
use fcg_core::FcgError;
use fcg_core::{Engine, FindKind};

pub(crate) fn run_bench(path: &Path, symbol: &str) -> Result<(), FcgError> {
    let engine = Engine::open(path)?;

    let sync1 = engine.sync()?;
    let sync2 = engine.sync()?;
    let status = engine.status()?;

    let t_find = Instant::now();
    let find_hits = engine.find(symbol, FindKind::All, None)?;
    let find_ms = t_find.elapsed().as_secs_f64() * 1000.0;
    let find_out = engine.format_find(symbol, &find_hits, 600);

    let t_imp = Instant::now();
    let (imp_hits, hidden_tests) = engine.impact(symbol, ImpactDirection::Callers, 2, false)?;
    let imp_ms = t_imp.elapsed().as_secs_f64() * 1000.0;
    let imp_out = engine.format_impact(symbol, 2, &imp_hits, hidden_tests, 1000, None);

    let total_mb = (status.cas_db_bytes
        + status.manifest_db_bytes
        + status.graph_csr_bytes
        + status.trigram_idx_bytes
        + status.bm25_idx_bytes) as f64
        / 1_048_576.0;

    println!("=== fcg benchmark: {} ===", status.repo_root);
    println!(
        "sync (pass 1): {} ms | files={} symbols={} edges={} trigrams={}",
        sync1.elapsed_ms,
        sync1.files_indexed,
        sync1.symbols_indexed,
        sync1.edges_indexed,
        sync1.trigrams_indexed
    );
    println!(
        "sync (warm):   {} ms | unchanged_stat={}",
        sync2.elapsed_ms, sync2.files_unchanged_stat
    );
    println!(
        "disk total:    {:.2} MB (cas={:.2} MB, graph={:.2} MB, trigram={:.2} MB, bm25={:.2} MB)",
        total_mb,
        status.cas_db_bytes as f64 / 1_048_576.0,
        status.graph_csr_bytes as f64 / 1_048_576.0,
        status.trigram_idx_bytes as f64 / 1_048_576.0,
        status.bm25_idx_bytes as f64 / 1_048_576.0
    );
    println!(
        "find({symbol}):   {find_ms:.2} ms | hits={} | output={} tok",
        find_hits.len(),
        estimate_tokens(&find_out)
    );
    println!(
        "impact({symbol}): {imp_ms:.2} ms | hits={} (tests_hidden={hidden_tests}) | output={} tok",
        imp_hits.len(),
        estimate_tokens(&imp_out)
    );
    Ok(())
}
