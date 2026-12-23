use fcg_core::FcgError;
use serde_json::json;

#[derive(Debug)]
pub(crate) struct EnrichSummary {
    pub(crate) candidates_scanned: usize,
    pub(crate) edges_verified: usize,
    pub(crate) files_updated: usize,
    pub(crate) skipped_cached: usize,
    pub(crate) lsp_errors: usize,
    pub(crate) dry_run: bool,
    pub(crate) sites: Vec<EnrichSiteResult>,
}

#[derive(Debug)]
pub(crate) struct EnrichSiteResult {
    pub(crate) file: String,
    pub(crate) line: u32,
    pub(crate) callee: String,
    pub(crate) candidate_count: usize,
    pub(crate) resolved_target: Option<String>,
    pub(crate) error: Option<String>,
}

pub(crate) fn emit_enrich(summary: &EnrichSummary, as_json: bool) -> Result<(), FcgError> {
    if as_json {
        let sites_json: Vec<serde_json::Value> = summary
            .sites
            .iter()
            .map(|s| {
                json!({
                    "file": s.file,
                    "line": s.line,
                    "callee": s.callee,
                    "candidate_count": s.candidate_count,
                    "resolved_target": s.resolved_target,
                    "error": s.error,
                })
            })
            .collect();
        let payload = json!({
            "candidates_scanned": summary.candidates_scanned,
            "edges_verified": summary.edges_verified,
            "files_updated": summary.files_updated,
            "skipped_cached": summary.skipped_cached,
            "lsp_errors": summary.lsp_errors,
            "dry_run": summary.dry_run,
            "sites": sites_json,
        });
        let out = serde_json::to_string_pretty(&payload)
            .map_err(|e| FcgError::InvalidInput(format!("json encode: {e}")))?;
        println!("{out}");
        return Ok(());
    }
    println!(
        "# fcg_enrich scanned={} verified={} files_updated={} skipped_cached={} lsp_errors={} dry_run={}",
        summary.candidates_scanned,
        summary.edges_verified,
        summary.files_updated,
        summary.skipped_cached,
        summary.lsp_errors,
        summary.dry_run
    );
    for site in &summary.sites {
        let target = site.resolved_target.as_deref().unwrap_or("(unresolved)");
        if let Some(ref err) = site.error {
            println!(
                "  {}:{} {} (cands={}) -> error: {}",
                site.file, site.line, site.callee, site.candidate_count, err
            );
        } else {
            println!(
                "  {}:{} {} (cands={}) -> {}",
                site.file, site.line, site.callee, site.candidate_count, target
            );
        }
    }
    Ok(())
}
