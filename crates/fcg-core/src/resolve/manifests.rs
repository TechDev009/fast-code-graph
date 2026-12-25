//! Reads `package.json`, `tsconfig.json` and `Cargo.toml` into the resolver's tables.

use super::normalize_joined_path;
use super::WorkspaceResolver;
use crate::ids::FileId;
use std::fs;
use std::path::Path;

impl WorkspaceResolver {
    pub(super) fn load_ts_packages(&mut self, repo_root: &Path, files: &[String]) {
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
            let pkg_dir = Path::new(rel).parent().unwrap_or_else(|| Path::new(""));
            if let Some(main) = json.get("main").and_then(serde_json::Value::as_str) {
                self.ts_dir_mains.insert(
                    pkg_dir.to_string_lossy().into_owned(),
                    self.written_or_source(normalize_joined_path(pkg_dir, main)),
                );
            }
            let Some(pkg_name) = json.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };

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
                let mapped = self.written_or_source(normalize_joined_path(pkg_dir, main));
                self.ts_package_exports.insert(pkg_name.to_owned(), mapped);
            }

            if let Some(exports) = json.get("exports").and_then(serde_json::Value::as_object) {
                for (subpath, val) in exports {
                    let target_str = extract_export_target(val);
                    let Some(target_raw) = target_str else {
                        continue;
                    };
                    let joined = normalize_joined_path(pkg_dir, target_raw);
                    let mut mapped = map_dist_to_src(&joined);
                    // `./react` built into `dist/` is `src/react` in the repository.
                    if let Some(rest) = subpath.strip_prefix("./") {
                        let source = normalize_joined_path(pkg_dir, &format!("src/{rest}"));
                        if self.probe_ts_candidates(&mapped).is_none()
                            && self.probe_ts_candidates(&source).is_some()
                        {
                            mapped = source;
                        }
                    }
                    let full_spec = if subpath == "." {
                        pkg_name.to_owned()
                    } else if let Some(rest) = subpath.strip_prefix("./") {
                        format!("{pkg_name}/{rest}")
                    } else {
                        continue;
                    };
                    // An unbuilt `dist/` target must not replace the source entry found above.
                    if self.probe_ts_candidates(&mapped).is_some()
                        || !self.ts_package_exports.contains_key(&full_spec)
                    {
                        self.ts_package_exports.insert(full_spec, mapped);
                    }
                }
            }
        }
    }

    /// `path` if the repository holds it, else the source it would be built from.
    fn written_or_source(&self, path: String) -> String {
        if self.probe_ts_candidates(&path).is_some() {
            path
        } else {
            map_dist_to_src(&path)
        }
    }

    /// A package's `tsconfig.json` names aliases for the files under it.
    pub(super) fn load_tsconfig_paths(&mut self, repo_root: &Path, files: &[String]) {
        let Ok(canon_root) = fs::canonicalize(repo_root) else {
            return;
        };
        self.load_tsconfig_chain(repo_root, &canon_root, "");
        for scope in files
            .iter()
            .filter_map(|rel| rel.strip_suffix("tsconfig.json"))
            .filter(|dir| dir.ends_with('/'))
        {
            self.load_tsconfig_chain(repo_root, &canon_root, scope);
        }
    }

    fn load_tsconfig_chain(&mut self, repo_root: &Path, canon_root: &Path, scope: &str) {
        let mut current = Some(repo_root.join(scope).join("tsconfig.json"));
        let mut depth = 0usize;
        while let Some(path) = current {
            if depth >= 6 || !path.is_file() {
                break;
            }
            // Prevent malicious `tsconfig.json` `extends` from escaping the repository root.
            let Ok(canon_path) = fs::canonicalize(&path) else {
                break;
            };
            if !canon_path.starts_with(canon_root) {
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
                        // Normalizing keeps `*`, which may stand anywhere in the target.
                        let target = normalize_joined_path(&rel_base.join(base_url), first);
                        self.ts_path_aliases
                            .push((scope.to_owned(), alias.clone(), target));
                    }
                }
            }

            current = json
                .get("extends")
                .and_then(serde_json::Value::as_str)
                .map(|ext| base_dir.join(ext));
        }
    }

    /// `go.mod` names the package in its own folder, which no directory suffix of an import
    /// path can reach when that folder is the repository root.
    pub(super) fn load_go_modules(&mut self, repo_root: &Path, files: &[String]) {
        for rel in files {
            let folder = match rel.strip_suffix("go.mod") {
                Some(folder) if folder.is_empty() || folder.ends_with('/') => folder,
                _ => continue,
            };
            let Ok(text) = fs::read_to_string(repo_root.join(rel)) else {
                continue;
            };
            let Some(module) = text.lines().find_map(|l| l.strip_prefix("module ")) else {
                continue;
            };
            let package: Vec<FileId> = files
                .iter()
                .enumerate()
                .filter(|(_, path)| {
                    path.strip_prefix(folder).is_some_and(|name| {
                        !name.contains('/') && name.ends_with(".go") && !name.ends_with("_test.go")
                    })
                })
                .map(|(idx, _)| FileId::from_index(idx))
                .collect();
            if !package.is_empty() {
                let module = module.trim().trim_matches('"').to_owned();
                self.go_dirs.insert(module, package);
            }
        }
    }

    pub(super) fn load_rust_crates(&mut self, repo_root: &Path, files: &[String]) {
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
        self.load_rust_renames(repo_root);
        // Sort longest crate dir first so nested crates match before parent dirs.
        self.rust_crate_dirs
            .sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    }
}

impl WorkspaceResolver {
    /// `pub extern crate grep_cli as cli;` and `pub use grep_cli as cli;` in a crate root make
    /// `grep::cli` that other crate.
    fn load_rust_renames(&mut self, repo_root: &Path) {
        for (_, root) in &self.rust_crate_dirs {
            let Ok(text) = fs::read_to_string(repo_root.join(root)) else {
                continue;
            };
            for line in text.lines().map(str::trim) {
                let renamed = line
                    .strip_prefix("pub extern crate ")
                    .or_else(|| line.strip_prefix("pub use "))
                    .and_then(|rest| rest.strip_suffix(';'))
                    .and_then(|rest| rest.split_once(" as "));
                let Some((written, alias)) = renamed else {
                    continue;
                };
                let written = written.trim_start_matches("::");
                if let Some(target) = self.rust_crate_roots.get(written) {
                    let key = (root.clone(), alias.trim().to_owned());
                    self.rust_renames.insert(key, target.clone());
                }
            }
        }
    }
}

fn extract_export_target(val: &serde_json::Value) -> Option<&str> {
    if let Some(s) = val.as_str() {
        return Some(s);
    }
    let obj = val.as_object()?;
    // A custom condition pointing at source (`"@zod/source"`, `"development"`) beats built output.
    let written = obj
        .values()
        .filter_map(serde_json::Value::as_str)
        .find(|s| (s.ends_with(".ts") || s.ends_with(".tsx")) && !s.ends_with(".d.ts"));
    if written.is_some() {
        return written;
    }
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

/// Reduces `tsconfig.json`'s JSON-with-comments to JSON: drops comments and trailing commas.
fn strip_json_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('/', Some('/')) => while chars.next_if(|&n| n != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut previous = ' ';
                for n in chars.by_ref() {
                    if previous == '*' && n == '/' {
                        break;
                    }
                    previous = n;
                }
                out.push(' ');
            }
            ('}' | ']', _) => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.remove(kept - 1);
                }
                out.push(c);
            }
            _ => {
                in_string = c == '"';
                out.push(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::strip_json_comments;

    #[test]
    fn jsonc_becomes_json_and_strings_survive() {
        let cleaned =
            strip_json_comments("{ /* a */ \"@/*\": [\"./src/*\"], // b\n \"u\": \"http://x\",\n}");
        let value: serde_json::Value = serde_json::from_str(&cleaned).unwrap();
        assert_eq!(value["@/*"][0], "./src/*");
        assert_eq!(value["u"], "http://x");
    }
}
