use std::io::{self, Read};
use std::path::Path;

use fcg_core::budget::estimate_tokens;
use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use fcg_core::FcgError;

pub(crate) fn run_conflicts(
    path: &Path,
    no_sync: bool,
    paths: &[String],
    context_lines: u32,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let report = engine.conflicts(paths, context_lines)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        print!(
            "{}",
            fcg_core::conflicts::format_conflicts(&report, max_tokens)
        );
    }
    Ok(())
}

// 1:1 mapping from CLI diff subcommand flags.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_diff(
    path: &Path,
    no_sync: bool,
    git_ref: Option<&str>,
    paths: &[String],
    context_lines: u32,
    summary: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let report = engine.diff_hunks(git_ref, paths, context_lines)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else if summary {
        print!(
            "{}",
            fcg_core::diff_slice::format_diff_summary(&report, max_tokens)
        );
    } else {
        print!(
            "{}",
            fcg_core::diff_slice::format_diff_hunks(&report, max_tokens)
        );
    }
    Ok(())
}

pub(crate) fn run_overlap(
    path: &Path,
    no_sync: bool,
    peer: Option<&str>,
    include_tests: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let report = engine.overlap(peer, include_tests)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        print!("{}", fcg_core::overlap::format_overlap(&report, max_tokens));
    }
    Ok(())
}

pub(crate) struct ImpactOpts<'a> {
    pub(crate) path: &'a Path,
    pub(crate) no_sync: bool,
    pub(crate) target: &'a str,
    pub(crate) direction_str: &'a str,
    pub(crate) hops: u8,
    pub(crate) include_tests: bool,
    pub(crate) bundle: bool,
    pub(crate) max_tokens: usize,
    pub(crate) limit: Option<usize>,
    pub(crate) as_json: bool,
}

pub(crate) fn run_impact(opts: ImpactOpts<'_>) -> Result<(), FcgError> {
    let engine = Engine::open(opts.path)?.with_no_sync(opts.no_sync);
    let direction = match opts.direction_str {
        "callees" => ImpactDirection::Callees,
        "both" => ImpactDirection::Both,
        _ => ImpactDirection::Callers,
    };
    let (hits, hidden_tests) =
        engine.impact(opts.target, direction, opts.hops, opts.include_tests)?;
    let json_hits = &hits[..hits.len().min(opts.limit.unwrap_or(usize::MAX))];
    if opts.bundle {
        let slices = if opts.target.starts_with("git:") {
            Vec::new()
        } else {
            engine
                .slice(&[opts.target.to_owned()], 2)
                .unwrap_or_default()
        };
        if opts.as_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "target": opts.target,
                    "slices": slices,
                    "hits": json_hits,
                    "hidden_tests": hidden_tests,
                }))
                .unwrap_or_default()
            );
        } else if slices.is_empty() {
            print!(
                "{}",
                engine.format_impact(
                    opts.target,
                    opts.hops,
                    &hits,
                    hidden_tests,
                    opts.max_tokens,
                    opts.limit
                )
            );
        } else {
            let slice_budget = (opts.max_tokens * 55 / 100).max(128);
            let slice_txt = engine.format_slice(&slices, slice_budget);
            let impact_budget = opts
                .max_tokens
                .saturating_sub(estimate_tokens(&slice_txt))
                .max(128);
            let impact_txt = engine.format_impact(
                opts.target,
                opts.hops,
                &hits,
                hidden_tests,
                impact_budget,
                opts.limit,
            );
            print!("{slice_txt}\n{impact_txt}");
        }
    } else if opts.as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(json_hits).unwrap_or_default()
        );
    } else {
        let mentions = match direction {
            ImpactDirection::Callees => Vec::new(),
            _ => engine.mentions(opts.target, opts.include_tests)?,
        };
        print!(
            "{}",
            engine.format_impact_with_mentions(
                opts.target,
                opts.hops,
                &hits,
                hidden_tests,
                opts.max_tokens,
                opts.limit,
                &mentions,
            )
        );
    }
    Ok(())
}

// fcg-allow(unjustifiedAllow): CLI command handler mirrors clap subcommand flags directly
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_trace(
    path: &Path,
    no_sync: bool,
    from: &str,
    to: &str,
    max_hops: u8,
    max_paths: usize,
    include_tests: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let result = engine.trace(from, to, max_hops, max_paths, include_tests)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_trace(&result, max_tokens));
    }
    Ok(())
}

pub(crate) fn run_affected(
    path: &Path,
    no_sync: bool,
    cli_targets: &[String],
    read_stdin: bool,
    max_hops: u8,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    const MAX_STDIN_BYTES: u64 = 1024 * 1024;
    const MAX_STDIN_TARGETS: usize = 4_096;

    let mut targets: Vec<String> = cli_targets.to_vec();
    let mut stdin_reasons: Vec<String> = Vec::new();
    if read_stdin {
        let stdin = io::stdin();
        let mut buf = Vec::new();
        stdin
            .lock()
            .take(MAX_STDIN_BYTES + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_STDIN_BYTES {
            buf.truncate(MAX_STDIN_BYTES as usize);
            stdin_reasons.push(format!(
                "stdin byte limit exceeded (> {MAX_STDIN_BYTES} bytes)"
            ));
        }
        let text = String::from_utf8_lossy(&buf);
        let mut dropped_targets = 0usize;
        for raw in text.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if targets.len() >= MAX_STDIN_TARGETS {
                dropped_targets += 1;
                continue;
            }
            targets.push(trimmed.to_owned());
        }
        if dropped_targets > 0 {
            stdin_reasons.push(format!(
                "stdin target limit exceeded ({dropped_targets} additional target(s) ignored; max {MAX_STDIN_TARGETS})"
            ));
        }
    }
    if targets.is_empty() {
        return Err(FcgError::InvalidInput(
            "fcg affected requires at least one file path, `git:<ref>`, or `--stdin`".into(),
        ));
    }
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let mut result = engine.affected(&targets, max_hops)?;
    if !stdin_reasons.is_empty() {
        result.input_truncated = true;
        result.truncated = true;
        let joined = stdin_reasons.join("; ");
        result.truncation_reason = Some(match result.truncation_reason.take() {
            Some(existing) => format!("{joined}; {existing}"),
            None => joined,
        });
    }
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    } else {
        print!("{}", engine.format_affected(&result, max_tokens));
    }
    Ok(())
}

pub(crate) fn run_dead(
    path: &Path,
    no_sync: bool,
    ignore: &[String],
    exported_only: bool,
    limit: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let res = engine.dead(ignore, exported_only, limit)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", fcg_core::health::format_dead_text(&res));
    }
    Ok(())
}

pub(crate) fn run_cycles(
    path: &Path,
    no_sync: bool,
    limit: usize,
    fail_on_cycle: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let res = engine.cycles(limit)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", fcg_core::health::format_cycles_text(&res));
    }
    if fail_on_cycle && res.total_cycles > 0 {
        return Err(FcgError::InvalidInput(format!(
            "found {} circular import cycle(s)",
            res.total_cycles
        )));
    }
    Ok(())
}

fn parse_planned_edges(raw: &[String]) -> Result<Vec<(String, String)>, FcgError> {
    let mut edges = Vec::with_capacity(raw.len());
    for item in raw {
        let Some((from, to)) = item.split_once(':') else {
            return Err(FcgError::InvalidInput(format!(
                "invalid --check-edge `{item}`: expected `from:to`"
            )));
        };
        if from.trim().is_empty() || to.trim().is_empty() {
            return Err(FcgError::InvalidInput(format!(
                "invalid --check-edge `{item}`: both `from` and `to` are required"
            )));
        }
        edges.push((from.trim().to_owned(), to.trim().to_owned()));
    }
    Ok(edges)
}

pub(crate) fn run_boundaries(
    path: &Path,
    no_sync: bool,
    check_edge: &[String],
    check_cycles: bool,
    fail_on_violation: bool,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    if !check_edge.is_empty() {
        let planned = parse_planned_edges(check_edge)?;
        let res = engine.check_planned_edges(&planned, check_cycles)?;
        if as_json {
            println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
        } else {
            print!("{}", fcg_core::health::format_edge_check_text(&res));
        }
        if fail_on_violation && (res.total_violations > 0 || res.total_cycles > 0) {
            return Err(FcgError::InvalidInput(format!(
                "planned edges failed: {} violation(s), {} cycle(s)",
                res.total_violations, res.total_cycles
            )));
        }
        return Ok(());
    }
    let res = engine.boundaries()?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", fcg_core::health::format_boundaries_text(&res));
    }
    if fail_on_violation && res.total_violations > 0 {
        return Err(FcgError::InvalidInput(format!(
            "found {} architectural boundary violation(s)",
            res.total_violations
        )));
    }
    Ok(())
}

pub(crate) fn review_exceeds_risk(risk_level: &str, threshold: &str) -> bool {
    let rank = match risk_level.to_ascii_uppercase().as_str() {
        "CRITICAL" => 3,
        "HIGH" => 2,
        "MEDIUM" => 1,
        _ => 0,
    };
    let min_rank = match threshold.to_ascii_lowercase().as_str() {
        "high" => 2,
        "medium" => 1,
        _ => return false,
    };
    rank >= min_rank
}

pub(crate) fn run_review(
    path: &Path,
    no_sync: bool,
    git_ref: &str,
    hops: u8,
    markdown: bool,
    fail_on_risk: Option<&str>,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let res = engine.review(git_ref, hops)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else if markdown {
        print!("{}", fcg_core::review::format_review_markdown(&res));
    } else {
        print!("{}", fcg_core::review::format_review_text(&res));
    }
    if let Some(threshold) = fail_on_risk {
        if review_exceeds_risk(&res.risk_level, threshold) {
            return Err(FcgError::InvalidInput(format!(
                "review failed: risk level `{}` meets or exceeds `--fail-on-risk {threshold}`",
                res.risk_level
            )));
        }
    }
    Ok(())
}

pub(crate) fn run_plan(
    path: &Path,
    no_sync: bool,
    target: &str,
    hops: u8,
    include_tests: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let plan = engine.design_plan(target, hops, include_tests)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan).unwrap_or_default()
        );
    } else {
        print!(
            "{}",
            fcg_core::design::format_design_plan(&plan, max_tokens)
        );
    }
    Ok(())
}

pub(crate) fn run_communities(
    path: &Path,
    no_sync: bool,
    min_size: usize,
    max_communities: usize,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let res = engine.communities(min_size, max_communities)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!(
            "{}",
            fcg_core::health::format_communities_text(&res, max_tokens)
        );
    }
    Ok(())
}

pub(crate) fn run_hotspots(
    path: &Path,
    no_sync: bool,
    max_commits: usize,
    blame: Option<&str>,
    limit: usize,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    if let Some(rel) = blame {
        let res = engine.blame_summary(rel, limit)?;
        if as_json {
            println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
        } else {
            print!(
                "{}",
                fcg_core::hotspots::format_blame_summary(&res, max_tokens)
            );
        }
        return Ok(());
    }
    let res = engine.hotspots(max_commits, limit)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", fcg_core::hotspots::format_hotspots(&res, max_tokens));
    }
    Ok(())
}

pub(crate) fn run_api_diff(
    path: &Path,
    no_sync: bool,
    git_ref: &str,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let res = engine.api_diff(git_ref)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else {
        print!("{}", fcg_core::api_diff::format_api_diff(&res, max_tokens));
    }
    Ok(())
}
