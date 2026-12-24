use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use ignore::{ParallelVisitor, ParallelVisitorBuilder, WalkBuilder, WalkState};

use crate::config::{CompiledRules, FcgConfig};
use crate::FcgError;

const BINARY_SNIFF_BYTES: usize = 8192;

/// Dependency/VCS/cache directories pruned BEFORE descending so neither normal walks nor
/// `force_include` passes ever crawl them.
const PRUNED_DIRS: &[&str] = &[
    ".git",
    ".jj",
    "node_modules",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".venv",
    "venv",
    "__pycache__",
    ".code-review-graph",
    ".fcg",
    ".cache",
    ".gradle",
];

/// Build-output names that are also ordinary source directory names (`src/build/`), so they are
/// pruned only at the root or next to a project manifest.
const OUTPUT_DIRS: &[&str] = &["target", "dist", "build", "out", "coverage", "Pods"];

pub(crate) const PROJECT_MANIFESTS: &[&str] = &[
    "package.json",
    "Cargo.toml",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "pyproject.toml",
    "setup.py",
    "go.mod",
    "Podfile",
    "CMakeLists.txt",
    "composer.json",
    "Gemfile",
    "pubspec.yaml",
    "Package.swift",
    "deno.json",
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
        let effective_force = effective_force_glob(rules, &force_patterns, has_fcgignore_negations);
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

fn should_descend_entry(entry: &ignore::DirEntry, repo_root: &Path) -> bool {
    !entry.file_type().is_some_and(|ft| ft.is_dir()) || !is_pruned_dir(repo_root, entry.path())
}

fn is_pruned_dir(repo_root: &Path, dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    PRUNED_DIRS.contains(&name)
        || OUTPUT_DIRS.contains(&name)
            && dir.parent().is_some_and(|parent| {
                parent == repo_root || PROJECT_MANIFESTS.iter().any(|m| parent.join(m).is_file())
            })
            && !(name == "build" && crate::fs_guard::holds_typescript_sources(dir))
}

/// Whether `rel` lies in a directory the walker never descends into.
pub fn is_pruned_rel_path(repo_root: &Path, rel: &Path) -> bool {
    let mut current = repo_root.to_path_buf();
    rel.components().any(|part| {
        current.push(part);
        is_pruned_dir(repo_root, &current)
    })
}

struct WalkCollectorBuilder<'a> {
    repo_root: &'a Path,
    cfg: &'a FcgConfig,
    rules: &'a CompiledRules,
    force_glob: &'a globset::GlobSet,
    force_include_only: bool,
    shared: &'a Mutex<(Vec<WalkedFile>, usize)>,
}

struct WalkCollectorVisitor<'a> {
    repo_root: &'a Path,
    cfg: &'a FcgConfig,
    rules: &'a CompiledRules,
    force_glob: &'a globset::GlobSet,
    force_include_only: bool,
    shared: &'a Mutex<(Vec<WalkedFile>, usize)>,
    local_files: Vec<WalkedFile>,
    local_skipped_size: usize,
}

impl<'s> ParallelVisitorBuilder<'s> for WalkCollectorBuilder<'s> {
    fn build(&mut self) -> Box<dyn ParallelVisitor + 's> {
        Box::new(WalkCollectorVisitor {
            repo_root: self.repo_root,
            cfg: self.cfg,
            rules: self.rules,
            force_glob: self.force_glob,
            force_include_only: self.force_include_only,
            shared: self.shared,
            local_files: Vec::new(),
            local_skipped_size: 0,
        })
    }
}

impl ParallelVisitor for WalkCollectorVisitor<'_> {
    fn visit(&mut self, entry_res: Result<ignore::DirEntry, ignore::Error>) -> WalkState {
        let Ok(entry) = entry_res else {
            return WalkState::Continue;
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            return WalkState::Continue;
        }
        match classify_walked_file(
            self.repo_root,
            entry.path(),
            entry.metadata().ok(),
            self.cfg,
            self.rules,
            self.force_glob,
            self.force_include_only,
        ) {
            ClassifiedFile::Accepted(wf) => self.local_files.push(wf),
            ClassifiedFile::SkippedSize(_) => self.local_skipped_size += 1,
            ClassifiedFile::Ignored => {}
        }
        WalkState::Continue
    }
}

impl Drop for WalkCollectorVisitor<'_> {
    fn drop(&mut self) {
        if self.local_files.is_empty() && self.local_skipped_size == 0 {
            return;
        }
        let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.append(&mut self.local_files);
        guard.1 += self.local_skipped_size;
    }
}

fn effective_force_glob(
    rules: &CompiledRules,
    force_patterns: &[String],
    has_fcgignore_negations: bool,
) -> globset::GlobSet {
    if !has_fcgignore_negations {
        rules.force_include.clone()
    } else {
        let mut b = globset::GlobSetBuilder::new();
        for pat in force_patterns {
            if let Ok(g) = globset::Glob::new(pat) {
                b.add(g);
            }
        }
        b.build().unwrap_or_else(|_| rules.force_include.clone())
    }
}

fn walk_builder(repo_root: &Path, cfg: &FcgConfig, force_include_only: bool) -> WalkBuilder {
    let mut builder = WalkBuilder::new(repo_root);
    builder
        .standard_filters(false)
        .follow_links(cfg.index.follow_symlinks)
        .hidden(if force_include_only {
            false
        } else {
            cfg.index.skip_hidden
        })
        // Parent ignore files still apply when the root is a subdirectory of a repository.
        .parents(!force_include_only)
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
    builder
}

// Reapply current ignore rules only along paths needed for a live source read.
pub(crate) fn readable_paths_with_config<'a>(
    root: &Path,
    cfg: &FcgConfig,
    paths: impl Iterator<Item = &'a str>,
) -> Result<HashSet<String>, FcgError> {
    let mut scope = HashSet::new();
    for path in paths.filter(|p| crate::is_safe_rel_path(p)) {
        scope.extend(Path::new(path).ancestors().map(|p| root.join(p)));
        if cfg.index.follow_symlinks {
            if let Ok(target) = fs::canonicalize(root.join(path)) {
                if let Ok(rel) = target.strip_prefix(root) {
                    scope.extend(rel.ancestors().map(|p| root.join(p)));
                }
            }
        }
    }
    let mut readable = HashSet::new();
    if scope.is_empty() {
        return Ok(readable);
    }
    let scope = std::sync::Arc::new(scope);
    let rules = cfg.compile_rules()?;
    let (patterns, negations) = load_fcgignore_negations(root, cfg);
    let force_glob = effective_force_glob(&rules, &patterns, negations);
    for force in [false, true] {
        if force && patterns.is_empty() {
            break;
        }
        let wanted = scope.clone();
        let mut builder = walk_builder(root, cfg, force);
        let owned_root = root.to_path_buf();
        builder.filter_entry(move |entry| {
            wanted.contains(entry.path()) && should_descend_entry(entry, &owned_root)
        });
        for entry in builder.build().flatten() {
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            if let ClassifiedFile::Accepted(file) = classify_walked_file(
                root,
                entry.path(),
                entry.metadata().ok(),
                cfg,
                &rules,
                &force_glob,
                force,
            ) {
                readable.insert(file.rel_path);
            }
        }
    }
    Ok(readable)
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
    let mut builder = walk_builder(repo_root, cfg, force_include_only);
    if let Some(limit) = crate::worker_thread_limit() {
        builder.threads(limit);
    }
    let owned_root = repo_root.to_path_buf();
    builder
        .filter_entry(move |entry| entry.depth() == 0 || should_descend_entry(entry, &owned_root));

    let shared = Mutex::new((Vec::new(), 0usize));
    let mut visitor_builder = WalkCollectorBuilder {
        repo_root,
        cfg,
        rules,
        force_glob,
        force_include_only,
        shared: &shared,
    };
    builder.build_parallel().visit(&mut visitor_builder);

    let (files, skipped_size) = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    report.skipped_size += skipped_size;
    report.files.reserve(files.len());
    for f in files {
        if seen.insert(f.rel_path.clone()) {
            report.files.push(f);
        }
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
        if trimmed.starts_with('/') || trimmed.contains("..") || trimmed.contains('\0') {
            continue;
        }
        if let Some((first, _)) = trimmed.split_once('/') {
            if first.is_empty() || first == "." || first == ".." || first.contains('\\') {
                continue;
            }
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
            .git_global(false);
        let owned_root = repo_root.to_path_buf();
        builder.filter_entry(move |entry| should_descend_entry(entry, &owned_root));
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
    if let Ok(Some(raw)) = crate::fs_guard::read_repo_config(&path) {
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

enum ClassifiedFile {
    Accepted(WalkedFile),
    SkippedSize(String),
    Ignored,
}

fn classify_walked_file(
    repo_root: &Path,
    abs_path: &Path,
    pre_meta: Option<fs::Metadata>,
    cfg: &FcgConfig,
    rules: &CompiledRules,
    force_glob: &globset::GlobSet,
    force_include_only: bool,
) -> ClassifiedFile {
    let Ok(rel) = abs_path.strip_prefix(repo_root) else {
        return ClassifiedFile::Ignored;
    };
    let rel_path = normalize_rel_path(rel);
    if rel_path.is_empty() || crate::fs_guard::is_sensitive_path(&rel_path) {
        return ClassifiedFile::Ignored;
    }
    if force_include_only {
        if !force_glob.is_match(&rel_path) {
            return ClassifiedFile::Ignored;
        }
    } else if rules.global_exclude.is_match(&rel_path) {
        return ClassifiedFile::Ignored;
    }
    if cfg.index.follow_symlinks
        && !fs::canonicalize(abs_path).is_ok_and(|c| c.starts_with(repo_root))
    {
        return ClassifiedFile::Ignored;
    }
    let meta = match pre_meta {
        Some(m) => m,
        None => {
            let res = if cfg.index.follow_symlinks {
                fs::metadata(abs_path)
            } else {
                fs::symlink_metadata(abs_path)
            };
            let Ok(m) = res else {
                return ClassifiedFile::Ignored;
            };
            m
        }
    };
    if !meta.is_file() {
        return ClassifiedFile::Ignored;
    }
    let size = meta.len();
    if size > cfg.index.max_file_size_bytes {
        return ClassifiedFile::SkippedSize(rel_path);
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let ast_eligible = !rules.ast_exclude.is_match(&rel_path);
    ClassifiedFile::Accepted(WalkedFile {
        rel_path,
        abs_path: abs_path.to_path_buf(),
        size,
        mtime_ns,
        ast_eligible,
    })
}

// Internal walker helper passing pre-compiled rule sets and mutable accumulators without extra struct allocation.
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
    match classify_walked_file(
        repo_root,
        abs_path,
        None,
        cfg,
        rules,
        force_glob,
        force_include_only,
    ) {
        ClassifiedFile::Accepted(wf) => {
            if seen.insert(wf.rel_path.clone()) {
                report.files.push(wf);
            }
        }
        ClassifiedFile::SkippedSize(rel_path) => {
            if seen.insert(rel_path) {
                report.skipped_size += 1;
            }
        }
        ClassifiedFile::Ignored => {}
    }
}

/// Checks the first 8 KiB of a file for NUL bytes to quickly reject binaries.
pub fn is_likely_binary(path: &Path) -> Result<bool, FcgError> {
    let mut file = crate::open_regular_file(path)?;
    let mut buf = [0u8; BINARY_SNIFF_BYTES];
    let n = file.read(&mut buf)?;
    Ok(buf[..n].contains(&0))
}

pub(crate) fn normalize_rel_path(rel: &Path) -> String {
    let s = rel.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '/' {
        s.into_owned()
    } else {
        s.replace(std::path::MAIN_SEPARATOR, "/")
    }
}
