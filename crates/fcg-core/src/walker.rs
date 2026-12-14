use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;

use crate::config::{CompiledRules, FcgConfig};
use crate::FcgError;

const BINARY_SNIFF_BYTES: usize = 8192;

/// Heavy build/dependency/VCS directories pruned BEFORE descending so neither normal
/// walks nor `force_include` passes ever crawl `node_modules/`, `.git/`, or `target/`.
const PRUNED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".venv",
    "venv",
    "__pycache__",
    ".code-review-graph",
    ".fcg",
    "coverage",
    ".cache",
    ".gradle",
    "Pods",
];

#[derive(Debug, Clone)]
pub struct WalkedFile {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub size: u64,
    pub mtime_ns: u64,
    pub ast_eligible: bool,
}

#[derive(Debug, Default, Clone)]
pub struct WalkReport {
    pub files: Vec<WalkedFile>,
    pub skipped_size: usize,
    pub skipped_binary: usize,
}

/// Walks the repository honoring `.gitignore`, `.fcgignore`, and `.fcg.toml` rules, plus a fast
/// prefix-scoped pass for `[include].force_include` globs and `.fcgignore` `!negation` rules
/// that override `.gitignore` and `skip_hidden` without crawling excluded directories.
pub fn walk_repository(
    repo_root: &Path,
    cfg: &FcgConfig,
    rules: &CompiledRules,
) -> Result<WalkReport, FcgError> {
    let mut report = WalkReport::default();
    let mut seen: HashSet<String> = HashSet::new();

    collect_pass(
        repo_root,
        cfg,
        rules,
        &rules.force_include,
        false,
        &mut seen,
        &mut report,
    )?;

    let (force_patterns, has_fcgignore_negations) = load_fcgignore_negations(repo_root, cfg);
    if !force_patterns.is_empty() {
        let effective_force = if !has_fcgignore_negations {
            rules.force_include.clone()
        } else {
            let mut b = globset::GlobSetBuilder::new();
            for pat in &force_patterns {
                if let Ok(g) = globset::Glob::new(pat) {
                    b.add(g);
                }
            }
            b.build().unwrap_or_else(|_| rules.force_include.clone())
        };
        collect_force_include(
            repo_root,
            cfg,
            rules,
            &force_patterns,
            &effective_force,
            &mut seen,
            &mut report,
        )?;
    }

    report
        .files
        .sort_unstable_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(report)
}

fn is_pruned_dir_name(name: &str) -> bool {
    PRUNED_DIRS.contains(&name)
}

fn collect_pass(
    repo_root: &Path,
    cfg: &FcgConfig,
    rules: &CompiledRules,
    force_glob: &globset::GlobSet,
    force_include_only: bool,
    seen: &mut HashSet<String>,
    report: &mut WalkReport,
) -> Result<(), FcgError> {
    let mut builder = WalkBuilder::new(repo_root);
    builder
        .standard_filters(false)
        .follow_links(cfg.index.follow_symlinks)
        .hidden(if force_include_only {
            false
        } else {
            cfg.index.skip_hidden
        })
        .git_ignore(if force_include_only {
            false
        } else {
            cfg.index.respect_gitignore
        })
        .git_exclude(if force_include_only {
            false
        } else {
            cfg.index.respect_gitignore
        })
        .git_global(if force_include_only {
            false
        } else {
            cfg.index.respect_gitignore
        });
    if !force_include_only {
        builder.add_custom_ignore_filename(".fcgignore");
    }
    builder.filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            if let Some(name) = entry.file_name().to_str() {
                if is_pruned_dir_name(name) {
                    return false;
                }
            }
        }
        true
    });

    for entry_res in builder.build() {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => continue,
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        record_walked_file(
            repo_root,
            entry.path(),
            cfg,
            rules,
            force_glob,
            force_include_only,
            seen,
            report,
        );
    }

    Ok(())
}

/// Fast path for `[include].force_include` and `.fcgignore` `!negation` overrides:
/// only visits top-level directories/files that could match a pattern, falling back
/// to a pruned full walk only if a pattern starts with a wildcard (`*` or `**`).
fn collect_force_include(
    repo_root: &Path,
    cfg: &FcgConfig,
    rules: &CompiledRules,
    patterns: &[String],
    force_glob: &globset::GlobSet,
    seen: &mut HashSet<String>,
    report: &mut WalkReport,
) -> Result<(), FcgError> {
    let mut literal_roots: Vec<String> = Vec::new();
    let mut root_file_globs = false;
    let mut needs_full_scan = false;

    for pat in patterns {
        let trimmed = pat.trim_start_matches("./");
        if let Some((first, _)) = trimmed.split_once('/') {
            if first.contains('*') || first.contains('?') || first.contains('[') {
                needs_full_scan = true;
                break;
            }
            if !literal_roots.iter().any(|r| r == first) {
                literal_roots.push(first.to_owned());
            }
        } else {
            // Pattern has no `/` (e.g. `.env.example`, `.prettierrc*`): only matches root-level files.
            root_file_globs = true;
        }
    }

    if needs_full_scan {
        return collect_pass(repo_root, cfg, rules, force_glob, true, seen, report);
    }

    if root_file_globs {
        if let Ok(rd) = fs::read_dir(repo_root) {
            for ent in rd.flatten() {
                if ent.file_type().is_ok_and(|ft| ft.is_file()) {
                    record_walked_file(
                        repo_root,
                        &ent.path(),
                        cfg,
                        rules,
                        force_glob,
                        true,
                        seen,
                        report,
                    );
                }
            }
        }
    }

    for sub in literal_roots {
        let sub_path = repo_root.join(&sub);
        let meta = if cfg.index.follow_symlinks {
            fs::metadata(&sub_path)
        } else {
            fs::symlink_metadata(&sub_path)
        };
        let Ok(meta) = meta else {
            continue;
        };
        if meta.is_file() {
            record_walked_file(
                repo_root, &sub_path, cfg, rules, force_glob, true, seen, report,
            );
            continue;
        }
        let mut builder = WalkBuilder::new(&sub_path);
        builder
            .standard_filters(false)
            .follow_links(cfg.index.follow_symlinks)
            .hidden(false)
            .git_ignore(false)
            .git_exclude(false)
            .git_global(false)
            .filter_entry(|entry| {
                if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    if let Some(name) = entry.file_name().to_str() {
                        if is_pruned_dir_name(name) {
                            return false;
                        }
                    }
                }
                true
            });
        for entry_res in builder.build() {
            let Ok(entry) = entry_res else { continue };
            if entry.file_type().is_some_and(|ft| ft.is_file()) {
                record_walked_file(
                    repo_root,
                    entry.path(),
                    cfg,
                    rules,
                    force_glob,
                    true,
                    seen,
                    report,
                );
            }
        }
    }

    Ok(())
}

fn load_fcgignore_negations(repo_root: &Path, cfg: &FcgConfig) -> (Vec<String>, bool) {
    let mut combined = cfg.include.force_include.clone();
    let mut has_negations = false;
    let path = repo_root.join(".fcgignore");
    if let Ok(raw) = fs::read_to_string(&path) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(neg) = trimmed.strip_prefix('!') {
                let pat = neg.trim().trim_start_matches('/');
                if pat.is_empty() {
                    continue;
                }
                let expanded = if let Some(dir) = pat.strip_suffix('/') {
                    format!("{dir}/**")
                } else if !pat.contains('*') && !pat.contains('.') {
                    format!("{pat}/**")
                } else {
                    pat.to_owned()
                };
                has_negations = true;
                combined.push(expanded);
            }
        }
    }
    (combined, has_negations)
}

#[allow(clippy::too_many_arguments)]
fn record_walked_file(
    repo_root: &Path,
    abs_path: &Path,
    cfg: &FcgConfig,
    rules: &CompiledRules,
    force_glob: &globset::GlobSet,
    force_include_only: bool,
    seen: &mut HashSet<String>,
    report: &mut WalkReport,
) {
    let Ok(rel) = abs_path.strip_prefix(repo_root) else {
        return;
    };
    let rel_path = normalize_rel_path(rel);
    if rel_path.is_empty() || seen.contains(&rel_path) {
        return;
    }

    if force_include_only {
        if !force_glob.is_match(&rel_path) {
            return;
        }
    } else if rules.global_exclude.is_match(&rel_path) {
        return;
    }

    let meta = if cfg.index.follow_symlinks {
        fs::metadata(abs_path)
    } else {
        fs::symlink_metadata(abs_path)
    };
    let Ok(meta) = meta else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    let size = meta.len();
    if size > cfg.index.max_file_size_bytes {
        report.skipped_size += 1;
        seen.insert(rel_path);
        return;
    }

    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));

    let ast_eligible = !rules.ast_exclude.is_match(&rel_path);
    seen.insert(rel_path.clone());
    report.files.push(WalkedFile {
        rel_path,
        abs_path: abs_path.to_path_buf(),
        size,
        mtime_ns,
        ast_eligible,
    });
}

/// Checks the first 8 KiB of a file for NUL bytes to quickly reject binaries.
pub fn is_likely_binary(path: &Path) -> Result<bool, FcgError> {
    let mut file = File::open(path)?;
    let mut buf = [0u8; BINARY_SNIFF_BYTES];
    let n = file.read(&mut buf)?;
    Ok(buf[..n].contains(&0))
}

fn normalize_rel_path(rel: &Path) -> String {
    let s = rel.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '/' {
        s.into_owned()
    } else {
        s.replace(std::path::MAIN_SEPARATOR, "/")
    }
}
