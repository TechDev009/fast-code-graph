mod manifests;
mod modules;

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use crate::ids::FileId;

/// Resolves TypeScript/JS workspace packages, `tsconfig.json` path aliases, relative imports,
/// and Rust Cargo workspace crate/module paths to repo-relative file paths.
#[derive(Debug, Default)]
pub struct WorkspaceResolver {
    /// A folder's `package.json` `main`, which `require('..')` of the folder loads.
    ts_dir_mains: std::collections::HashMap<String, String>,
    /// Known repo-relative file paths -> `FileId`.
    file_ids: HashMap<String, FileId>,
    /// File name -> paths carrying it, sorted, so suffix lookups avoid scanning every file.
    by_file_name: HashMap<String, Vec<(String, FileId)>>,
    /// Non-leading directory name -> paths beneath it, sorted.
    by_dir_name: HashMap<String, Vec<(String, FileId)>>,
    /// Go package directory -> its non-test files.
    go_dirs: HashMap<String, Vec<FileId>>,
    /// Package name (e.g. `@nifrajs/core` or `@nifrajs/core/server`) -> repo-relative target path.
    ts_package_exports: HashMap<String, String>,
    /// `tsconfig.json` path aliases: `(directory they hold in, alias, target)`.
    ts_path_aliases: Vec<(String, String, String)>,
    /// Normalized Rust crate name (e.g. `nifra_http`) -> repo-relative root (`.../src/lib.rs`).
    rust_crate_roots: HashMap<String, String>,
    /// Repo-relative crate dir prefix -> crate root file path.
    rust_crate_dirs: Vec<(String, String)>,
    /// `(crate root, name it gives another crate)` -> that crate's root.
    rust_renames: HashMap<(String, String), String>,
}

impl WorkspaceResolver {
    pub fn build(repo_root: &Path, files: &[String]) -> Self {
        let mut resolver = Self::default();
        resolver.index_go_dirs(files);
        for (idx, rel) in files.iter().enumerate() {
            resolver
                .file_ids
                .insert(rel.clone(), FileId::from_index(idx));
        }

        resolver.index_names();
        resolver.load_ts_packages(repo_root, files);
        resolver.load_tsconfig_paths(repo_root, files);
        // Most specific alias first, as TypeScript does.
        resolver.ts_path_aliases.sort_by_key(|(scope, alias, _)| {
            let exact = alias.trim_end_matches('*').len();
            let wildcard = alias.ends_with('*');
            (Reverse(scope.len()), Reverse(exact), wildcard)
        });
        resolver.load_rust_crates(repo_root, files);
        resolver.load_go_modules(repo_root, files);
        resolver
    }

    fn index_names(&mut self) {
        let mut sorted: Vec<(&String, FileId)> =
            self.file_ids.iter().map(|(p, &id)| (p, id)).collect();
        sorted.sort_unstable();
        for (path, id) in sorted {
            let mut parts: Vec<&str> = path.split('/').collect();
            let Some(name) = parts.pop() else {
                continue;
            };
            self.by_file_name
                .entry(name.to_owned())
                .or_default()
                .push((path.clone(), id));
            let mut dirs: Vec<&str> = parts.into_iter().skip(1).collect();
            dirs.sort_unstable();
            dirs.dedup();
            for dir in dirs {
                self.by_dir_name
                    .entry(dir.to_owned())
                    .or_default()
                    .push((path.clone(), id));
            }
        }
    }

    pub fn file_id(&self, rel_path: &str) -> Option<FileId> {
        self.file_ids.get(rel_path).copied()
    }

    /// Resolves a TypeScript/JS import specifier from `from_file` to a target `FileId`.
    pub fn resolve_ts_import(&self, from_file: &str, specifier: &str) -> Option<FileId> {
        if specifier.starts_with('.') {
            let base_dir = Path::new(from_file)
                .parent()
                .unwrap_or_else(|| Path::new(""));
            let joined = normalize_joined_path(base_dir, specifier);
            let main = || self.probe_ts_candidates(self.ts_dir_mains.get(&joined)?);
            return self.probe_ts_candidates(&joined).or_else(main);
        }

        // Exact package or subpath export match (e.g. `@nifrajs/core` or `@nifrajs/core/server`).
        if let Some(target) = self.ts_package_exports.get(specifier) {
            if let Some(id) = self.probe_ts_candidates(target) {
                return Some(id);
            }
        }
        if let Some(target) = self.ts_pattern_target(specifier) {
            if let Some(id) = self.probe_ts_candidates(&target) {
                return Some(id);
            }
        }

        // tsconfig path aliases (e.g. `@/*` -> `src/*`).
        let holding = self.ts_path_aliases.iter();
        for (_, alias, target) in holding.filter(|(scope, ..)| from_file.starts_with(scope)) {
            let matched = match alias.strip_suffix('*') {
                Some(prefix) => specifier.strip_prefix(prefix),
                None => (specifier == alias).then_some(""),
            };
            if let Some(rest) = matched {
                let candidate = target.replacen('*', rest, 1);
                if let Some(id) = self.probe_ts_candidates(&candidate) {
                    return Some(id);
                }
            }
        }

        None
    }

    /// Resolves a Rust `mod::name` or `use` path prefix from `from_file` to a target `FileId`.
    pub fn resolve_rust_import(&self, from_file: &str, specifier: &str) -> Option<FileId> {
        // External `mod foo;` declaration emitted as `mod::foo`.
        if let Some(mod_name) = specifier.strip_prefix("mod::") {
            return self
                .resolve_rust_child_mod(from_file, mod_name)
                .map(|(_, id)| id);
        }

        let segments: Vec<&str> = specifier.split("::").filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return None;
        }

        match segments[0] {
            "crate" => {
                let module = segments.get(1);
                if let Some(path) = module.and_then(|m| self.test_target_mod(from_file, m)) {
                    return self.walk_rust_segments(&path, &segments[2..]);
                }
                let root = self.owning_rust_crate_root(from_file)?;
                self.walk_rust_segments(root, &segments[1..])
            }
            "self" => self.walk_rust_segments(from_file, &segments[1..]),
            "super" => {
                let mut parent = self.rust_parent_mod(from_file)?;
                let mut rest = &segments[1..];
                while let Some(("super", tail)) = rest.split_first().map(|(s, t)| (*s, t)) {
                    parent = self.rust_parent_mod(&parent)?;
                    rest = tail;
                }
                self.walk_rust_segments(&parent, rest)
            }
            crate_name => {
                // `use semaphore::Semaphore;` names a child module of this file.
                if self.resolve_rust_child_mod(from_file, crate_name).is_some() {
                    return self.walk_rust_segments(from_file, &segments);
                }
                let norm = crate_name.replace('-', "_");
                let root = self.rust_crate_roots.get(&norm)?;
                if segments.len() == 1 {
                    return self.file_id(root);
                }
                self.walk_rust_segments(root, &segments[1..])
                    .or_else(|| self.file_id(root))
            }
        }
    }

    /// Resolves imports for Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, and generic code.
    /// `import static a.b.Owner.member;` names a member, so the file is the owner class's. Only
    /// its full package path counts: another package's `Owner` is a different class.
    fn java_member_owner(&self, specifier: &str) -> Option<FileId> {
        let (owner, _) = specifier.rsplit_once('.')?;
        let class = owner.rsplit('.').next()?;
        if !class.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let path = format!("{}.java", owner.replace('.', "/"));
        self.file_id(&path)
            .or_else(|| self.find_suffix_match(&format!("/{path}")))
    }

    pub fn resolve_polyglot_import(
        &self,
        lang: crate::ir::Lang,
        from_file: &str,
        specifier: &str,
    ) -> Option<FileId> {
        use crate::ir::Lang;
        let base_dir = Path::new(from_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        match lang {
            Lang::Python => {
                // Relative Python imports: `.utils`, `..core.math`
                let dots = specifier.bytes().take_while(|&b| b == b'.').count();
                let tail = specifier[dots..].replace('.', "/");
                let mut dir = base_dir.to_path_buf();
                if dots > 1 {
                    for _ in 1..dots {
                        if let Some(p) = dir.parent() {
                            dir = p.to_path_buf();
                        }
                    }
                }
                let bases: Vec<String> = if dots > 0 {
                    vec![normalize_joined_path(&dir, &tail)]
                } else {
                    vec![
                        tail.clone(),
                        format!("src/{tail}"),
                        format!("lib/{tail}"),
                        normalize_joined_path(base_dir, &tail),
                    ]
                };
                for b in bases {
                    let b = b.trim_matches('/');
                    if b.is_empty() {
                        continue;
                    }
                    for cand in [
                        format!("{b}.py"),
                        format!("{b}/__init__.py"),
                        format!("{b}.pyi"),
                    ] {
                        if let Some(id) = self.file_id(&cand) {
                            return Some(id);
                        }
                    }
                }
                // Only dotted names: `import typing` must not land on a repository's `util/typing.py`.
                if dots == 0 && tail.contains('/') && !tail.contains("..") {
                    for suffix in [
                        format!("/{tail}.py"),
                        format!("/{tail}/__init__.py"),
                        format!("/{tail}.pyi"),
                    ] {
                        if let Some(id) = self.find_suffix_match(&suffix) {
                            return Some(id);
                        }
                    }
                }
                None
            }
            Lang::C | Lang::Cpp => {
                let rel = normalize_joined_path(base_dir, specifier);
                if let Some(id) = self.file_id(&rel) {
                    return Some(id);
                }
                self.file_id(specifier)
                    .or_else(|| self.find_suffix_match(&format!("/{specifier}")))
            }
            Lang::Ruby => {
                let rel = normalize_joined_path(base_dir, specifier);
                for cand in [
                    rel.clone(),
                    format!("{rel}.rb"),
                    specifier.to_owned(),
                    format!("{specifier}.rb"),
                ] {
                    if let Some(id) = self.file_id(&cand) {
                        return Some(id);
                    }
                }
                None
            }
            Lang::Bash => {
                let rel = normalize_joined_path(base_dir, specifier);
                self.file_id(&rel).or_else(|| self.file_id(specifier))
            }
            Lang::Go => {
                let pkg = specifier.rsplit('/').next().unwrap_or(specifier);
                if pkg.is_empty() || pkg.contains("..") {
                    return None;
                }
                self.find_suffix_match(&format!("/{pkg}/{pkg}.go"))
                    .or_else(|| self.find_dir_ext_match(&format!("/{pkg}/"), ".go"))
            }
            Lang::Java | Lang::CSharp | Lang::Kotlin => {
                if specifier.is_empty() || specifier.contains("..") || specifier.contains('/') {
                    return None;
                }
                let ext = match lang {
                    Lang::Java => ".java",
                    Lang::Kotlin => ".kt",
                    _ => ".cs",
                };
                let leaf = specifier.rsplit('.').next().unwrap_or(specifier);
                let stem = specifier.replace('.', "/");
                let as_path = format!("{stem}{ext}");
                self.file_id(&as_path)
                    .or_else(|| self.find_suffix_match(&format!("/{as_path}")))
                    .or_else(|| (lang == Lang::Java).then(|| self.java_member_owner(specifier))?)
                    .or_else(|| {
                        // `java.util.List` must not bind to whatever `List.java` the repo has.
                        (!is_platform_namespace(specifier))
                            .then(|| self.find_suffix_match(&format!("/{leaf}{ext}")))?
                    })
                    .or_else(|| {
                        (lang == Lang::Kotlin).then(|| {
                            let kts_path = format!("{stem}.kts");
                            self.file_id(&kts_path)
                                .or_else(|| self.find_suffix_match(&format!("/{kts_path}")))
                                .or_else(|| self.find_suffix_match(&format!("/{leaf}.kts")))
                        })?
                    })
            }
            Lang::Swift => {
                let leaf = specifier.rsplit('.').next().unwrap_or(specifier);
                if leaf.is_empty() || leaf.contains("..") || leaf.contains('/') {
                    return None;
                }
                self.find_suffix_match(&format!("/{leaf}.swift"))
                    .or_else(|| self.find_dir_ext_match(&format!("/{leaf}/"), ".swift"))
            }
            Lang::Php => {
                let leaf = specifier.rsplit('/').next().unwrap_or(specifier);
                let as_path = format!("{specifier}.php");
                self.file_id(&as_path)
                    .or_else(|| self.find_suffix_match(&format!("/{leaf}.php")))
            }
            Lang::GenericCode => {
                let rel = normalize_joined_path(base_dir, specifier);
                self.file_id(&rel)
                    .or_else(|| self.file_id(specifier))
                    .or_else(|| self.find_suffix_match(&format!("/{specifier}")))
            }
            Lang::Lua => {
                let stem = specifier.replace('.', "/");
                for cand in [format!("{stem}.lua"), format!("{stem}/init.lua")] {
                    if let Some(id) = self.file_id(&cand) {
                        return Some(id);
                    }
                    if let Some(id) = self.find_suffix_match(&format!("/{cand}")) {
                        return Some(id);
                    }
                }
                None
            }
            Lang::Scala | Lang::Haskell => {
                let ext = if lang == Lang::Scala { ".scala" } else { ".hs" };
                let cleaned = specifier.trim_end_matches("._").trim_end_matches(".*");
                if cleaned.is_empty() || cleaned.contains("..") || cleaned.contains('/') {
                    return None;
                }
                let as_path = format!("{}{ext}", cleaned.replace('.', "/"));
                self.file_id(&as_path)
                    .or_else(|| self.find_suffix_match(&format!("/{as_path}")))
            }
            Lang::Elixir => {
                let parts: Vec<String> = specifier
                    .split('.')
                    .filter(|s| !s.is_empty())
                    .map(crate::graph::resolve::camel_to_snake)
                    .collect();
                if parts.is_empty() {
                    return None;
                }
                let as_path = format!("{}.ex", parts.join("/"));
                self.file_id(&as_path)
                    .or_else(|| self.find_suffix_match(&format!("/{as_path}")))
            }
            Lang::Yaml | Lang::Text | Lang::Zig | Lang::Html | Lang::Css | Lang::Blood => {
                let cleaned = specifier.trim_start_matches("./");
                let rel = normalize_joined_path(base_dir, specifier);
                self.file_id(cleaned)
                    .or_else(|| self.file_id(&rel))
                    .or_else(|| self.file_id(specifier))
            }
            _ => None,
        }
    }

    /// `suffix` starts with `/`; the alphabetically first matching path wins.
    fn find_suffix_match(&self, suffix: &str) -> Option<FileId> {
        let name = suffix.rsplit('/').next()?;
        self.by_file_name
            .get(name)?
            .iter()
            .find(|(path, _)| path.ends_with(suffix))
            .map(|&(_, id)| id)
    }

    /// `dir_needle` is one directory wrapped in slashes, e.g. `/pkg/`.
    fn find_dir_ext_match(&self, dir_needle: &str, ext: &str) -> Option<FileId> {
        self.by_dir_name
            .get(dir_needle.trim_matches('/'))?
            .iter()
            .find(|(path, _)| path.ends_with(ext))
            .map(|&(_, id)| id)
    }

    fn probe_ts_candidates(&self, raw: &str) -> Option<FileId> {
        let base = raw.trim_start_matches("./");
        if let Some(id) = self.file_id(base) {
            return Some(id);
        }

        // ESM-in-TS remapping: `.js`/`.mjs`/`.jsx` -> `.ts`/`.tsx`/`.mts` first.
        for (js_ext, ts_exts) in [
            (".js", &[".ts", ".tsx", ".mts"][..]),
            (".mjs", &[".mts", ".ts"][..]),
            (".jsx", &[".tsx", ".ts"][..]),
            (".cjs", &[".cts", ".ts"][..]),
        ] {
            if let Some(stem) = base.strip_suffix(js_ext) {
                for ts_ext in ts_exts {
                    let cand = format!("{stem}{ts_ext}");
                    if let Some(id) = self.file_id(&cand) {
                        return Some(id);
                    }
                }
            }
        }

        // Extensionless probing.
        for suffix in [
            ".ts",
            ".tsx",
            ".mts",
            ".js",
            ".jsx",
            ".mjs",
            ".svelte",
            ".vue",
            "/index.ts",
            "/index.tsx",
            "/index.js",
            "/index.mjs",
        ] {
            let cand = format!("{base}{suffix}");
            if let Some(id) = self.file_id(&cand) {
                return Some(id);
            }
        }

        None
    }

    fn owning_rust_crate_root(&self, from_file: &str) -> Option<&str> {
        for (dir, root) in &self.rust_crate_dirs {
            if dir.is_empty() || from_file.starts_with(dir) {
                return Some(root.as_str());
            }
        }
        None
    }

    fn rust_search_dir(from_file: &str) -> PathBuf {
        let p = Path::new(from_file);
        let dir = p.parent().unwrap_or_else(|| Path::new(""));
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(stem, "lib" | "main" | "mod") {
            dir.to_path_buf()
        } else {
            dir.join(stem)
        }
    }

    /// `crate::name` from an integration test, bench or example: the module sits in that folder,
    /// the target there being a crate of its own.
    fn test_target_mod(&self, from_file: &str, name: &str) -> Option<String> {
        let folder = Path::new(from_file).ancestors().skip(1).find(|dir| {
            let last = dir.file_name().and_then(|n| n.to_str());
            matches!(last, Some("tests" | "benches" | "examples"))
        })?;
        // `src/tests/` is an ordinary module of the library.
        if folder.components().any(|c| c.as_os_str() == "src") {
            return None;
        }
        [format!("{name}.rs"), format!("{name}/mod.rs")]
            .into_iter()
            .map(|file| normalize_joined_path(folder, &file))
            .find(|path| self.file_id(path).is_some())
    }

    fn resolve_rust_child_mod(&self, from_file: &str, mod_name: &str) -> Option<(String, FileId)> {
        let at = |path: String| self.file_id(&path).map(|id| (path, id));
        let in_dir = |dir: &Path| {
            at(normalize_joined_path(dir, &format!("{mod_name}.rs")))
                .or_else(|| at(normalize_joined_path(dir, &format!("{mod_name}/mod.rs"))))
        };
        // Cargo also makes each file directly under these a crate root, whose modules sit beside it.
        let beside = || {
            let dir = Path::new(from_file).parent()?;
            let name = dir.file_name()?.to_str()?;
            matches!(name, "examples" | "tests" | "benches" | "bin")
                .then(|| in_dir(dir))
                .flatten()
        };
        in_dir(&Self::rust_search_dir(from_file)).or_else(beside)
    }

    fn rust_parent_mod(&self, from_file: &str) -> Option<String> {
        let p = Path::new(from_file);
        let name = p.file_name()?.to_str()?;
        if matches!(name, "lib.rs" | "main.rs") {
            return None;
        }
        let mut dir = p.parent()?;
        // `a/b/mod.rs` is module `b`, so its parent lives beside `b/`, not inside it.
        if name == "mod.rs" {
            dir = dir.parent()?;
        }
        [
            normalize_joined_path(dir, "mod.rs"),
            normalize_joined_path(dir, "lib.rs"),
            normalize_joined_path(dir, "main.rs"),
            format!("{}.rs", normalize_joined_path(dir, "")),
        ]
        .into_iter()
        .find(|cand| self.file_id(cand).is_some())
    }

    fn walk_rust_segments(&self, start_file: &str, segments: &[&str]) -> Option<FileId> {
        let mut cur_file = start_file.to_owned();
        let mut last_id = self.file_id(&cur_file);
        for seg in segments {
            let renamed = || {
                let root = self
                    .rust_renames
                    .get(&(cur_file.clone(), (*seg).to_owned()))?;
                Some((root.clone(), self.file_id(root)?))
            };
            let child = self.resolve_rust_child_mod(&cur_file, seg);
            let Some((path, next_id)) = child.or_else(renamed) else {
                break;
            };
            // The child may sit beside a crate root rather than under it, so take its own path.
            (cur_file, last_id) = (path, Some(next_id));
        }
        last_id
    }
}

fn normalize_joined_path(base: &Path, rel: &str) -> String {
    let combined: PathBuf = if rel.is_empty() {
        base.to_path_buf()
    } else {
        base.join(rel)
    };
    let mut parts: Vec<String> = Vec::new();
    for comp in combined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(os) => parts.push(os.to_string_lossy().into_owned()),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    parts.join("/")
}

fn is_platform_namespace(specifier: &str) -> bool {
    let root = specifier.split('.').next().unwrap_or(specifier);
    matches!(
        root,
        "java" | "javax" | "jakarta" | "kotlin" | "kotlinx" | "android" | "androidx" | "System"
    )
}
