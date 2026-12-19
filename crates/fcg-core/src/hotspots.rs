use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::Serialize;

use crate::budget::BudgetedWriter;
use crate::error::FcgError;
use crate::fs_guard::is_safe_rel_path;
use crate::git::run_git_bounded;
use crate::graph::CodeGraph;
use crate::health::build_import_adjacency;

const MAX_COMMITS_CAP: usize = 500;
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BLAME_BYTES: u64 = 2 * 1024 * 1024;
const MAX_HOTSPOT_TOKENS: usize = 6_000;

/// Single file hotspot combining git commit churn with graph fan-in.
#[derive(Debug, Clone, Serialize)]
pub struct HotspotEntry {
    pub path: String,
    pub churn: usize,
    pub callers: usize,
    pub score: f64,
}

/// Ranked churn * fan-in hotspot report.
#[derive(Debug, Clone, Serialize)]
pub struct HotspotsResult {
    pub max_commits: usize,
    pub total_files: usize,
    pub entries: Vec<HotspotEntry>,
}

/// Aggregated blame ownership entry for a single author.
#[derive(Debug, Clone, Serialize)]
pub struct BlameAuthorSummary {
    pub author: String,
    pub lines: usize,
    pub commits: usize,
}

/// Compact per-file blame summary.
#[derive(Debug, Clone, Serialize)]
pub struct BlameSummaryResult {
    pub file: String,
    pub total_lines: usize,
    pub authors: Vec<BlameAuthorSummary>,
}

fn score_hotspot(churn: usize, callers: usize) -> f64 {
    (churn as f64) * (1.0 + (1.0 + callers as f64).log2())
}

fn rank_hotspots(
    churn_map: HashMap<String, usize>,
    caller_map: &HashMap<String, usize>,
    limit: usize,
) -> Vec<HotspotEntry> {
    let mut entries: Vec<HotspotEntry> = churn_map
        .into_iter()
        .filter(|(_, churn)| *churn > 0)
        .map(|(path, churn)| {
            let callers = caller_map.get(&path).copied().unwrap_or(0);
            let score = (score_hotspot(churn, callers) * 100.0).round() / 100.0;
            HotspotEntry {
                path,
                churn,
                callers,
                score,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.churn.cmp(&a.churn))
            .then_with(|| a.path.cmp(&b.path))
    });
    entries.truncate(limit.clamp(1, 200));
    entries
}

/// Computes ranked churn x fan-in hotspots over indexed files from recent git history.
pub fn compute_hotspots(
    repo_root: &Path,
    graph: &CodeGraph,
    max_commits: usize,
    limit: usize,
) -> Result<HotspotsResult, FcgError> {
    let capped_commits = max_commits.clamp(1, MAX_COMMITS_CAP);
    let count_arg = capped_commits.to_string();
    let stdout = run_git_bounded(
        repo_root,
        &[
            "log",
            "--no-renames",
            "--pretty=format:",
            "--name-only",
            "-z",
            "-n",
            &count_arg,
            "--",
        ],
        MAX_LOG_BYTES,
    )
    .ok_or_else(|| FcgError::InvalidInput("git log failed or exceeded 4 MiB output cap".into()))?;

    let adj = build_import_adjacency(graph);
    let mut in_degree = vec![0usize; adj.len()];
    for targets in &adj {
        for &t in targets {
            if let Some(slot) = in_degree.get_mut(t as usize) {
                *slot += 1;
            }
        }
    }

    let mut indexed_callers: HashMap<String, usize> = HashMap::new();
    for (fid, path) in graph.files_iter() {
        let deg = in_degree.get(fid.index()).copied().unwrap_or(0);
        indexed_callers.insert(path.to_owned(), deg);
    }

    let mut churn_map: HashMap<String, usize> = HashMap::new();
    for raw in stdout.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let rel = String::from_utf8_lossy(raw)
            .trim_matches(|c| c == '\n' || c == '\r')
            .replace('\\', "/");
        if !rel.is_empty() && indexed_callers.contains_key(&rel) {
            *churn_map.entry(rel).or_insert(0) += 1;
        }
    }

    let total_files = churn_map.len();
    let entries = rank_hotspots(churn_map, &indexed_callers, limit);
    Ok(HotspotsResult {
        max_commits: capped_commits,
        total_files,
        entries,
    })
}

fn parse_blame_porcelain(raw: &[u8], limit: usize) -> (usize, Vec<BlameAuthorSummary>) {
    let mut per_author: HashMap<String, (usize, HashSet<String>)> = HashMap::new();
    let mut cur_sha = String::new();
    let mut cur_author = String::new();
    let mut total_lines = 0usize;

    for line in String::from_utf8_lossy(raw).lines() {
        if let Some(author) = line.strip_prefix("author ") {
            cur_author = author.trim().to_owned();
        } else if line.starts_with('\t') {
            if !cur_author.is_empty() {
                total_lines += 1;
                let entry = per_author
                    .entry(cur_author.clone())
                    .or_insert_with(|| (0, HashSet::new()));
                entry.0 += 1;
                if !cur_sha.is_empty() {
                    entry.1.insert(cur_sha.clone());
                }
            }
        } else if line.len() >= 40 && line.bytes().take(40).all(|b| b.is_ascii_hexdigit()) {
            cur_sha = line[..40].to_owned();
            cur_author.clear();
        }
    }

    let mut authors: Vec<BlameAuthorSummary> = per_author
        .into_iter()
        .map(|(author, (lines, commits))| BlameAuthorSummary {
            author,
            lines,
            commits: commits.len(),
        })
        .collect();
    authors.sort_by(|a, b| b.lines.cmp(&a.lines).then_with(|| a.author.cmp(&b.author)));
    authors.truncate(limit.clamp(1, 50));
    (total_lines, authors)
}

/// Computes a bounded author/commit blame ownership summary for a single workspace-relative file.
pub fn compute_blame_summary(
    repo_root: &Path,
    rel_path: &str,
    limit: usize,
) -> Result<BlameSummaryResult, FcgError> {
    let clean = rel_path.trim().replace('\\', "/");
    if !is_safe_rel_path(&clean) {
        return Err(FcgError::InvalidInput(format!(
            "unsafe file path rejected: {clean}"
        )));
    }
    let stdout = run_git_bounded(
        repo_root,
        &["blame", "--line-porcelain", "--", &clean],
        MAX_BLAME_BYTES,
    )
    .ok_or_else(|| {
        FcgError::InvalidInput(format!(
            "git blame failed or exceeded 2 MiB cap for {clean}"
        ))
    })?;
    let (total_lines, authors) = parse_blame_porcelain(&stdout, limit);
    Ok(BlameSummaryResult {
        file: clean,
        total_lines,
        authors,
    })
}

/// Formats a `HotspotsResult` within a strict token budget.
pub fn format_hotspots(res: &HotspotsResult, max_tokens: usize) -> String {
    let ceiling = max_tokens.clamp(128, MAX_HOTSPOT_TOKENS);
    let header = format!(
        "HOTSPOTS (last {} commits, {} active files, top {})",
        res.max_commits,
        res.total_files,
        res.entries.len()
    );
    if res.entries.is_empty() {
        return format!("{header}\n  (no indexed churn found)\n");
    }
    let mut w = BudgetedWriter::new(&header, ceiling);
    for e in &res.entries {
        let line = format!(
            "  {:.1} | churn={} | callers={} | {}",
            e.score, e.churn, e.callers, e.path
        );
        if !w.push_line(&line) {
            break;
        }
    }
    w.finish(None)
}

/// Formats a `BlameSummaryResult` within a strict token budget.
pub fn format_blame_summary(res: &BlameSummaryResult, max_tokens: usize) -> String {
    let ceiling = max_tokens.clamp(128, MAX_HOTSPOT_TOKENS);
    let header = format!("BLAME {} ({} lines)", res.file, res.total_lines);
    if res.authors.is_empty() {
        return format!("{header}\n  (no blame entries)\n");
    }
    let mut w = BudgetedWriter::new(&header, ceiling);
    for a in &res.authors {
        let line = format!("  {} lines | {} commits | {}", a.lines, a.commits, a.author);
        if !w.push_line(&line) {
            break;
        }
    }
    w.finish(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_hotspots_prioritizes_churn_and_callers() {
        let mut churn = HashMap::new();
        churn.insert("low.rs".into(), 5);
        churn.insert("hot.rs".into(), 5);
        churn.insert("cold.rs".into(), 1);
        let mut callers = HashMap::new();
        callers.insert("low.rs".into(), 0);
        callers.insert("hot.rs".into(), 15);
        callers.insert("cold.rs".into(), 0);

        let ranked = rank_hotspots(churn, &callers, 10);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].path, "hot.rs");
        assert!(ranked[0].score > ranked[1].score);
        assert_eq!(ranked[2].path, "cold.rs");
    }

    #[test]
    fn parse_blame_porcelain_aggregates_authors_and_commits() {
        let sample = concat!(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1 1 1\n",
            "author Alice\n",
            "\tlet a = 1;\n",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 2 2 1\n",
            "author Alice\n",
            "\tlet b = 2;\n",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb 3 3 1\n",
            "author Bob\n",
            "\tlet c = 3;\n"
        );
        let (total, authors) = parse_blame_porcelain(sample.as_bytes(), 10);
        assert_eq!(total, 3);
        assert_eq!(authors.len(), 2);
        assert_eq!(authors[0].author, "Alice");
        assert_eq!(authors[0].lines, 2);
        assert_eq!(authors[0].commits, 1);
        assert_eq!(authors[1].author, "Bob");
        assert_eq!(authors[1].lines, 1);
        assert_eq!(authors[1].commits, 1);
    }

    #[test]
    fn compute_blame_summary_rejects_unsafe_path() {
        assert!(compute_blame_summary(Path::new("."), "../etc/passwd", 10).is_err());
        assert!(compute_blame_summary(Path::new("."), "/etc/passwd", 10).is_err());
    }
}
