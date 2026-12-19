use super::types::{
    WorkspaceAffectedResult, WorkspaceFindHit, WorkspaceImpactResult, WorkspaceStatus,
    WorkspaceTraceResult,
};

pub fn format_workspace_status_text(st: &WorkspaceStatus) -> String {
    let mut out = format!(
        "WORKSPACE ({} repos, {} cross-repo bridges)\n",
        st.repos.len(),
        st.bridges.len()
    );
    for r in &st.repos {
        out.push_str(&format!(
            "  [{}] {} files, {} symbols, {} edges ({})\n",
            r.name, r.files, r.symbols, r.edges, r.path
        ));
    }
    if !st.bridges.is_empty() {
        out.push_str("\nBRIDGES\n");
        for b in st.bridges.iter().take(20) {
            out.push_str(&format!("  {} <-> [{}]\n", b.contract, b.repos.join(", ")));
        }
    }
    out
}

pub fn format_workspace_find_text(query: &str, hits: &[WorkspaceFindHit]) -> String {
    let mut out = format!("WORKSPACE FIND \"{}\" ({} hits)\n", query, hits.len());
    for h in hits {
        out.push_str(&format!(
            "  [{}] {}:{} {} {} ({:.2})\n",
            h.repo, h.hit.path, h.hit.line, h.hit.kind, h.hit.label, h.hit.score
        ));
    }
    out
}

pub fn format_workspace_impact_text(res: &WorkspaceImpactResult) -> String {
    let mut out = format!(
        "WORKSPACE IMPACT \"{}\" (origins=[{}], bridges=[{}], {} hits)\n",
        res.target,
        res.origin_repos.join(", "),
        res.crossed_bridges.join(", "),
        res.hits.len()
    );
    for h in res.hits.iter().take(40) {
        let via = h
            .via_bridge
            .as_deref()
            .map_or(String::new(), |b| format!(" via {b}"));
        out.push_str(&format!(
            "  [hop={}][{}] {}:{} {} ({}){}\n",
            h.hop, h.repo, h.path, h.line_start, h.name, h.edge_kind, via
        ));
    }
    out
}

pub fn format_workspace_trace_text(res: &WorkspaceTraceResult) -> String {
    let mut out = format!(
        "WORKSPACE TRACE \"{}\" -> \"{}\" ({} paths)\n",
        res.from,
        res.to,
        res.paths.len()
    );
    if res.paths.is_empty() {
        out.push_str("  (no path found)\n");
        return out;
    }
    for (idx, p) in res.paths.iter().enumerate() {
        out.push_str(&format!("  Path {}:\n", idx + 1));
        for hop in &p.hops {
            out.push_str(&format!("    {hop}\n"));
        }
    }
    out
}

pub fn format_workspace_affected_text(res: &WorkspaceAffectedResult) -> String {
    let mut out = format!("WORKSPACE AFFECTED \"{}\"\n", res.target);
    if res.repos.is_empty() {
        out.push_str("  (no affected tests)\n");
        return out;
    }
    for r in &res.repos {
        let via = r
            .via_bridge
            .as_deref()
            .map_or(String::new(), |b| format!(" via {b}"));
        out.push_str(&format!(
            "  [{}]{} ({} tests)\n",
            r.repo,
            via,
            r.tests.len()
        ));
        for t in &r.tests {
            out.push_str(&format!("    {t}\n"));
        }
    }
    out
}
