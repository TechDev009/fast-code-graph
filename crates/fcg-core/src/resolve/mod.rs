use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Resolves TypeScript/JS workspace packages, `tsconfig.json` path aliases, relative imports,
/// and Rust Cargo workspace crate/module paths to repo-relative file paths.
#[derive(Debug, Default)]
pub struct WorkspaceResolver {
    /// Known repo-relative file paths -> `FileId`.
    file_ids: HashMap<String, u32>,
    /// Package name (e.g. `@nifrajs/core` or `@nifrajs/core/server`) -> repo-relative target path.
    ts_package_exports: HashMap<String, String>,
    /// `tsconfig.json` path alias prefixes: `(prefix, replacement_dir)`.
    ts_path_aliases: Vec<(String, String)>,
    /// Normalized Rust crate name (e.g. `nifra_http`) -> repo-relative root (`.../src/lib.rs`).
    rust_crate_roots: HashMap<String, String>,
    /// Repo-relative crate dir prefix -> crate root file path.
    rust_crate_dirs: Vec<(String, String)>,
}

impl WorkspaceResolver {
    pub fn build(repo_root: &Path, files: &[String]) -> Self {
        let mut resolver = Self::default();
        for (idx, rel) in files.iter().enumerate() {
            if let Ok(id) = u32::try_from(idx) {
                resolver.file_ids.insert(rel.clone(), id);
            }
        }

        resolver.load_ts_packages(repo_root, files);
        resolver.load_tsconfig_paths(repo_root);
        resolver.load_rust_crates(repo_root, files);
        resolver
    }

    pub fn file_id(&self, rel_path: &str) -> Option<u32> {
        self.file_ids.get(rel_path).copied()
    }

    /// Resolves a TypeScript/JS import specifier from `from_file` to a target `FileId`.
    pub fn resolve_ts_import(&self, from_file: &str, specifier: &str) -> Option<u32> {
        if specifier.starts_with('.') {
            let base_dir = Path::new(from_file)
                .parent()
                .unwrap_or_else(|| Path::new(""));
            let joined = normalize_joined_path(base_dir, specifier);
            return self.probe_ts_candidates(&joined);
        }

        // Exact package or subpath export match (e.g. `@nifrajs/core` or `@nifrajs/core/server`).
        if let Some(target) = self.ts_package_exports.get(specifier) {
            if let Some(id) = self.probe_ts_candidates(target) {
                return Some(id);
            }
        }

        // tsconfig path aliases (e.g. `@/*` -> `src/*`).
        for (prefix, repl) in &self.ts_path_aliases {
            if let Some(rest) = specifier.strip_prefix(prefix) {
                let candidate = format!("{repl}{rest}");
                if let Some(id) = self.probe_ts_candidates(&candidate) {
                    return Some(id);
                }
            }
        }

        None
    }

    /// Resolves a Rust `mod::name` or `use` path prefix from `from_file` to a target `FileId`.
    pub fn resolve_rust_import(&self, from_file: &str, specifier: &str) -> Option<u32> {
        // External `mod foo;` declaration emitted as `mod::foo`.
        if let Some(mod_name) = specifier.strip_prefix("mod::") {
            return self.resolve_rust_child_mod(from_file, mod_name);
        }

        let segments: Vec<&str> = specifier.split("::").filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return None;
        }

        match segments[0] {
            "crate" => {
                let root = self.owning_rust_crate_root(from_file)?;
                self.walk_rust_segments(root, &segments[1..])
            }
            "self" => self.walk_rust_segments(from_file, &segments[1..]),
            "super" => {
                let parent = self.rust_parent_mod(from_file)?;
                self.walk_rust_segments(&parent, &segments[1..])
            }
            crate_name => {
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
    pub fn resolve_polyglot_import(
        &self,
        lang: crate::ir::Lang,
        from_file: &str,
        specifier: &str,
    ) -> Option<u32> {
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
                    vec![tail.clone(), normalize_joined_path(base_dir, &tail)]
                };
                for b in bases {
                    let b = b.trim_matches('/');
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
                    .or_else(|| self.find_suffix_match(&format!("/{leaf}{ext}")))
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
            Lang::Yaml | Lang::Text => {
                let cleaned = specifier.trim_start_matches("./");
                let rel = normalize_joined_path(base_dir, specifier);
                self.file_id(cleaned)
                    .or_else(|| self.file_id(&rel))
                    .or_else(|| self.file_id(specifier))
            }
            _ => None,
        }
    }

    fn find_suffix_match(&self, suffix: &str) -> Option<u32> {
        self.file_ids
            .iter()
            .filter(|(path, _)| path.ends_with(suffix))
            .min_by_key(|(path, _)| path.as_str())
            .map(|(_, &id)| id)
    }

    fn find_dir_ext_match(&self, dir_needle: &str, ext: &str) -> Option<u32> {
        self.file_ids
            .iter()
            .filter(|(path, _)| path.contains(dir_needle) && path.ends_with(ext))
            .min_by_key(|(path, _)| path.as_str())
            .map(|(_, &id)| id)
    }

    fn probe_ts_candidates(&self, raw: &str) -> Option<u32> {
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

    fn load_ts_packages(&mut self, repo_root: &Path, files: &[String]) {
        for rel in files {
            if !rel.ends_with("package.json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(repo_root.join(rel)) else {
                continue;
            };
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let Some(pkg_name) = json.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let pkg_dir = Path::new(rel).parent().unwrap_or_else(|| Path::new(""));

            // Prefer `src/index.ts` when present, else `exports` / `main` / `module`.
            let default_src = normalize_joined_path(pkg_dir, "src/index.ts");
            if self.file_id(&default_src).is_some() {
                self.ts_package_exports
                    .insert(pkg_name.to_owned(), default_src);
            } else if let Some(main) = json
                .get("module")
                .or_else(|| json.get("main"))
                .and_then(serde_json::Value::as_str)
            {
                let mapped = map_dist_to_src(&normalize_joined_path(pkg_dir, main));
                self.ts_package_exports.insert(pkg_name.to_owned(), mapped);
            }

            if let Some(exports) = json.get("exports").and_then(serde_json::Value::as_object) {
                for (subpath, val) in exports {
                    let target_str = extract_export_target(val);
                    let Some(target_raw) = target_str else {
                        continue;
                    };
                    let joined = normalize_joined_path(pkg_dir, target_raw);
                    let mapped = map_dist_to_src(&joined);
                    let full_spec = if subpath == "." {
                        pkg_name.to_owned()
                    } else if let Some(rest) = subpath.strip_prefix("./") {
                        format!("{pkg_name}/{rest}")
                    } else {
                        continue;
                    };
                    self.ts_package_exports.insert(full_spec, mapped);
                }
            }
        }
    }

    fn load_tsconfig_paths(&mut self, repo_root: &Path) {
        let Ok(canon_root) = fs::canonicalize(repo_root) else {
            return;
        };
        let mut current = Some(repo_root.join("tsconfig.json"));
        let mut depth = 0usize;
        while let Some(path) = current {
            if depth >= 6 || !path.is_file() {
                break;
            }
            // Prevent malicious `tsconfig.json` `extends` from escaping the repository root.
            let Ok(canon_path) = fs::canonicalize(&path) else {
                break;
            };
            if !canon_path.starts_with(&canon_root) {
                break;
            }
            depth += 1;
            let Ok(text) = fs::read_to_string(&path) else {
                break;
            };
            let cleaned = strip_json_comments(&text);
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&cleaned) else {
                break;
            };
            let base_dir = path.parent().unwrap_or(repo_root);
            let rel_base = base_dir
                .strip_prefix(repo_root)
                .unwrap_or_else(|_| Path::new(""));

            if let Some(opts) = json
                .get("compilerOptions")
                .and_then(serde_json::Value::as_object)
            {
                let base_url = opts
                    .get("baseUrl")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(".");
                if let Some(paths) = opts.get("paths").and_then(serde_json::Value::as_object) {
                    for (alias, targets) in paths {
                        let Some(first) = targets
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(serde_json::Value::as_str)
                        else {
                            continue;
                        };
                        let alias_prefix = alias.trim_end_matches('*');
                        let target_prefix = first.trim_end_matches('*');
                        let joined = normalize_joined_path(&rel_base.join(base_url), target_prefix);
                        self.ts_path_aliases.push((alias_prefix.to_owned(), joined));
                    }
                }
            }

            current = json
                .get("extends")
                .and_then(serde_json::Value::as_str)
                .map(|ext| base_dir.join(ext));
        }
    }

    fn load_rust_crates(&mut self, repo_root: &Path, files: &[String]) {
        for rel in files {
            if !rel.ends_with("Cargo.toml") {
                continue;
            }
            let Ok(text) = fs::read_to_string(repo_root.join(rel)) else {
                continue;
            };
            let Ok(val) = toml::from_str::<toml::Value>(&text) else {
                continue;
            };
            let Some(name) = val
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(toml::Value::as_str)
            else {
                continue;
            };
            let crate_dir = Path::new(rel).parent().unwrap_or_else(|| Path::new(""));
            let lib_rs = normalize_joined_path(crate_dir, "src/lib.rs");
            let main_rs = normalize_joined_path(crate_dir, "src/main.rs");
            let root_file = if self.file_id(&lib_rs).is_some() {
                lib_rs
            } else if self.file_id(&main_rs).is_some() {
                main_rs
            } else {
                continue;
            };
            let norm_name = name.replace('-', "_");
            let dir_str = normalize_joined_path(crate_dir, "");
            self.rust_crate_roots.insert(norm_name, root_file.clone());
            self.rust_crate_dirs.push((dir_str, root_file));
        }
        // Sort longest crate dir first so nested crates match before parent dirs.
        self.rust_crate_dirs
            .sort_by_key(|a| std::cmp::Reverse(a.0.len()));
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

    fn resolve_rust_child_mod(&self, from_file: &str, mod_name: &str) -> Option<u32> {
        let search_dir = Self::rust_search_dir(from_file);
        let file_cand = normalize_joined_path(&search_dir, &format!("{mod_name}.rs"));
        if let Some(id) = self.file_id(&file_cand) {
            return Some(id);
        }
        let mod_cand = normalize_joined_path(&search_dir, &format!("{mod_name}/mod.rs"));
        self.file_id(&mod_cand)
    }

    fn rust_parent_mod(&self, from_file: &str) -> Option<String> {
        let p = Path::new(from_file);
        let parent_dir = p.parent()?;
        [
            normalize_joined_path(parent_dir, "mod.rs"),
            normalize_joined_path(parent_dir, "lib.rs"),
            normalize_joined_path(parent_dir, "main.rs"),
        ]
        .into_iter()
        .find(|cand| cand != from_file && self.file_id(cand).is_some())
    }

    fn walk_rust_segments(&self, start_file: &str, segments: &[&str]) -> Option<u32> {
        let mut cur_file = start_file.to_owned();
        let mut last_id = self.file_id(&cur_file);
        for seg in segments {
            if let Some(next_id) = self.resolve_rust_child_mod(&cur_file, seg) {
                last_id = Some(next_id);
                // Advance cur_file to the matched child module.
                let search_dir = Self::rust_search_dir(&cur_file);
                let c1 = normalize_joined_path(&search_dir, &format!("{seg}.rs"));
                if self.file_id(&c1) == Some(next_id) {
                    cur_file = c1;
                } else {
                    cur_file = normalize_joined_path(&search_dir, &format!("{seg}/mod.rs"));
                }
            } else {
                break;
            }
        }
        last_id
    }
}

fn extract_export_target(val: &serde_json::Value) -> Option<&str> {
    if let Some(s) = val.as_str() {
        return Some(s);
    }
    let obj = val.as_object()?;
    for key in ["source", "bun", "import", "default", "types"] {
        if let Some(v) = obj.get(key) {
            if let Some(s) = extract_export_target(v) {
                return Some(s);
            }
        }
    }
    None
}

fn map_dist_to_src(path: &str) -> String {
    if let Some(rest) = path.replace("/dist/", "/src/").strip_suffix(".d.ts") {
        return format!("{rest}.ts");
    }
    let swapped = path.replace("/dist/", "/src/");
    if let Some(rest) = swapped.strip_suffix(".js") {
        format!("{rest}.ts")
    } else {
        swapped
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

fn strip_json_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for line in input.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}
