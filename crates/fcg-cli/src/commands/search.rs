use std::path::Path;

use fcg_core::budget::estimate_tokens;
use fcg_core::Engine;
use fcg_core::FcgError;
use fcg_core::FindKind;

use crate::commands::index::baseline_tokens_for_paths;

// fcg-allow(unjustifiedAllow): CLI command handler mirrors clap subcommand flags directly
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_explore(
    path: &Path,
    no_sync: bool,
    query: &str,
    path_prefix: Option<&str>,
    max_entries: usize,
    hops: u8,
    include_tests: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(path)?.with_no_sync(no_sync);
    let result = engine.explore(query, path_prefix, max_entries, hops, include_tests)?;
    let rendered = if as_json {
        serde_json::to_string_pretty(&result).unwrap_or_default()
    } else {
        engine.format_explore(&result, max_tokens)
    };
    let baseline = baseline_tokens_for_paths(
        &engine,
        result.entries.iter().map(|e| e.path.as_str()).chain(
            result
                .related
                .iter()
                .chain(&result.callees)
                .map(|r| r.file_path.as_str()),
        ),
    );
    engine.record_stat("explore", estimate_tokens(&rendered), baseline);
    if as_json {
        println!("{rendered}");
    } else {
        print!("{rendered}");
    }
    Ok(())
}

pub(crate) struct FindCliOpts<'a> {
    pub(crate) path: &'a Path,
    pub(crate) no_sync: bool,
    pub(crate) query: &'a str,
    pub(crate) kind_str: &'a str,
    pub(crate) path_prefix: Option<&'a str>,
    pub(crate) limit: Option<usize>,
    pub(crate) exact: bool,
    pub(crate) compact: bool,
    pub(crate) max_tokens: usize,
    pub(crate) as_json: bool,
}

pub(crate) fn run_find(opts: FindCliOpts<'_>) -> Result<(), FcgError> {
    if opts.kind_str.eq_ignore_ascii_case("refs") {
        return run_refs(RefsCliOpts {
            path: opts.path,
            no_sync: opts.no_sync,
            target: opts.query,
            prefix: opts.path_prefix,
            access_str: "all",
            limit: opts.limit.unwrap_or(50),
            max_tokens: opts.max_tokens,
            as_json: opts.as_json,
        });
    }
    let engine = Engine::open(opts.path)?.with_no_sync(opts.no_sync);
    let kind = match opts.kind_str {
        "symbol" => FindKind::Symbol,
        "file" => FindKind::File,
        "text" => FindKind::Text,
        _ => FindKind::All,
    };
    let find_opts = fcg_core::FindOptions {
        exact: opts.exact,
        limit: opts.limit,
    };
    let hits = engine.find_with_options(opts.query, kind, opts.path_prefix, find_opts)?;
    if opts.as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&hits).unwrap_or_default()
        );
    } else {
        print!(
            "{}",
            engine.format_find_with_options(opts.query, &hits, opts.max_tokens, opts.compact)
        );
    }
    Ok(())
}

pub(crate) struct RefsCliOpts<'a> {
    pub(crate) path: &'a Path,
    pub(crate) no_sync: bool,
    pub(crate) target: &'a str,
    pub(crate) prefix: Option<&'a str>,
    pub(crate) access_str: &'a str,
    pub(crate) limit: usize,
    pub(crate) max_tokens: usize,
    pub(crate) as_json: bool,
}

pub(crate) fn run_refs(opts: RefsCliOpts<'_>) -> Result<(), FcgError> {
    let engine = Engine::open(opts.path)?.with_no_sync(opts.no_sync);
    let access = fcg_core::refs::RefAccessFilter::parse(opts.access_str);
    let report = engine.references(opts.target, opts.prefix, access, opts.limit)?;
    if opts.as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        print!(
            "{}",
            fcg_core::refs::format_references(&report, opts.max_tokens)
        );
    }
    Ok(())
}

pub(crate) fn run_outline(
    repo: &Path,
    no_sync: bool,
    paths: &[String],
    depth: u8,
    compact: bool,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let entries = engine.outline(paths, depth)?;
    let rendered = if as_json {
        serde_json::to_string_pretty(&entries).unwrap_or_default()
    } else {
        engine.format_outline_with_options(&entries, max_tokens, compact)
    };
    let missing = engine.missing_note(paths, entries.iter().map(|e| e.path.as_str()));
    let baseline = baseline_tokens_for_paths(&engine, entries.iter().map(|e| e.path.as_str()));
    engine.record_stat("outline", estimate_tokens(&rendered), baseline);
    if as_json {
        println!("{rendered}");
        eprint!("{missing}");
    } else {
        print!("{rendered}{missing}");
    }
    Ok(())
}

pub(crate) fn run_slice(
    repo: &Path,
    no_sync: bool,
    spans: &[String],
    context: u32,
    max_tokens: usize,
    as_json: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?.with_no_sync(no_sync);
    let slices = engine.slice(spans, context)?;
    let rendered = if as_json {
        serde_json::to_string_pretty(&slices).unwrap_or_default()
    } else {
        engine.format_slice(&slices, max_tokens)
    };
    let missing = engine.missing_note(spans, slices.iter().map(|s| s.span.as_str()));
    let baseline = baseline_tokens_for_paths(&engine, slices.iter().map(|s| s.path.as_str()));
    engine.record_stat("slice", estimate_tokens(&rendered), baseline);
    if as_json {
        println!("{rendered}");
        eprint!("{missing}");
    } else {
        print!("{rendered}{missing}");
    }
    Ok(())
}

// 1:1 mapping from CLI trace subcommand flags.
