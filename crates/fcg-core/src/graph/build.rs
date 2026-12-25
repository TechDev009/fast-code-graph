use crate::graph::dispatch::TraitDispatch;
use crate::graph::producers::Producers;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::ids::{FileId, SymbolId};
use crate::ir::{
    Lang, ParsedFile, SymbolKind, SYM_FLAG_DEFAULT_EXPORT, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST,
    SYM_FLAG_TAURI_CMD,
};
use crate::resolve::WorkspaceResolver;

use super::ambient::{
    is_a_lone_name, is_on_an_object, is_the_one_ambient, lua_module_export, Declarations,
};
use super::codec::{build_csr, encode_fcgcsr03};
use super::cpp_headers::CppIncludes;
use super::csharp::{constructs, may_extend, CSharp};
use super::inherit::{base_names, Inheritance};
use super::kotlin::KotlinPackages;
use super::lookup::{drop_uncallable, exported_namespace, glob_hits, hidden_local, ScopedLookup};
use super::overlay::apply_overlay_edges;
use super::resolve::{
    bare_call_skips_methods, build_canonical_route_map, build_reexport_edges, calls_outside_repo,
    file_stem, is_package_specifier, is_schema_or_text, langs_compatible_for_heuristic,
    may_guess_member, push_dispatch_edges, push_resolved_edges, resolve_canonical_route_targets,
    resolve_exported_symbol, resolve_import_for_lang, tauri_targets, CallerScope,
};
use super::ruby;
use super::trait_scope::TraitScope;
use super::types::{
    BuildSymbol, EdgeKind, PackedEdge, CONF_EXACT, CONF_HEURISTIC, CONF_RESOLVED,
    EDGE_FLAG_IS_TEST, MAX_HEURISTIC_CANDIDATES, MAX_HEURISTIC_TARGETS,
};
use super::CodeGraph;
use crate::sem_cas::EdgeOverlayMap;

impl CodeGraph {
    pub fn build(repo_root: &Path, parsed_files: &[(String, ParsedFile)]) -> Self {
        Self::build_with_overlay(repo_root, parsed_files, &HashMap::new())
    }

    pub fn build_with_overlay(
        repo_root: &Path,
        parsed_files: &[(String, ParsedFile)],
        edge_overlays: &EdgeOverlayMap,
    ) -> Self {
        Self::build_with_overlays(
            repo_root,
            parsed_files,
            edge_overlays,
            &HashMap::new(),
            &HashMap::new(),
        )
    }

    pub fn build_with_overlays(
        repo_root: &Path,
        parsed_files: &[(String, ParsedFile)],
        edge_overlays: &EdgeOverlayMap,
        override_overlays: &EdgeOverlayMap,
        file_hashes: &HashMap<&str, [u8; 32]>,
    ) -> Self {
        let files: Vec<String> = parsed_files.iter().map(|(p, _)| p.clone()).collect();
        let file_id_by_rel: HashMap<&str, FileId> = files
            .iter()
            .enumerate()
            .map(|(idx, p)| (p.as_str(), FileId::from_index(idx)))
            .collect();
        let mut dir_files: HashMap<&str, Vec<FileId>> = HashMap::new();
        for (idx, p) in files.iter().enumerate() {
            let dir = p.rsplit_once('/').map_or("", |(d, _)| d);
            dir_files
                .entry(dir)
                .or_default()
                .push(FileId::from_index(idx));
        }
        let file_langs: Vec<Lang> = parsed_files.iter().map(|(_, pf)| pf.lang).collect();
        let resolver = WorkspaceResolver::build(repo_root, &files);

        let mut symbols: Vec<BuildSymbol> = Vec::new();
        let mut file_root_sym: Vec<SymbolId> = Vec::with_capacity(files.len());
        let mut local_to_global: Vec<Vec<SymbolId>> = Vec::with_capacity(files.len());
        let mut file_exports: HashMap<(FileId, String), SymbolId> = HashMap::new();
        // Allocated only when two symbols share the same `(file_id, name)`.
        let mut file_export_collisions: HashMap<(FileId, String), Vec<SymbolId>> = HashMap::new();
        let mut global_by_name: HashMap<String, Vec<SymbolId>> = HashMap::new();
        let mut by_parent_name: HashMap<(String, String), Vec<SymbolId>> = HashMap::new();
        let mut tauri_commands: HashMap<String, Vec<SymbolId>> = HashMap::new();

        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = FileId::from_index(fidx);
            let file_is_test = Lang::is_test_path(rel_path);
            let root_id = SymbolId::from_index(symbols.len());
            file_root_sym.push(root_id);
            symbols.push(BuildSymbol {
                id: root_id,
                file_id,
                name: rel_path.clone(),
                parent: None,
                kind: SymbolKind::File,
                line_start: 1,
                line_end: pf.line_count.max(1),
                signature: rel_path.clone(),
                flags: if file_is_test { SYM_FLAG_IS_TEST } else { 0 },
            });

            let mut local_map = Vec::with_capacity(pf.symbols.len());
            for raw in &pf.symbols {
                let sym_id = SymbolId::from_index(symbols.len());
                let flags = raw.flags | if file_is_test { SYM_FLAG_IS_TEST } else { 0 };
                symbols.push(BuildSymbol {
                    id: sym_id,
                    file_id,
                    name: raw.name.clone(),
                    parent: raw.parent.clone(),
                    kind: raw.kind,
                    line_start: raw.line_start,
                    line_end: raw.line_end,
                    signature: raw.signature.clone(),
                    flags,
                });
                local_map.push(sym_id);

                // `mod read_dir;` beside `pub use read_dir::read_dir;`: the name means the item.
                let shadowed = raw.kind == SymbolKind::Module
                    && pf
                        .reexports
                        .iter()
                        .any(|r| r.names.iter().any(|(local, _)| *local == raw.name));
                if !shadowed {
                    let key = (file_id, raw.name.clone());
                    if (flags & SYM_FLAG_DEFAULT_EXPORT) != 0 {
                        file_exports
                            .entry((file_id, "default".to_owned()))
                            .or_insert(sym_id);
                    }
                    if let Some(&prev) = file_exports.get(&key) {
                        let list = file_export_collisions.entry(key.clone()).or_default();
                        if list.is_empty() {
                            list.push(prev);
                        }
                        list.push(sym_id);
                        if (flags & SYM_FLAG_EXPORTED) != 0 {
                            file_exports.insert(key, sym_id);
                        }
                    } else {
                        file_exports.insert(key, sym_id);
                    }
                }
                global_by_name
                    .entry(raw.name.clone())
                    .or_default()
                    .push(sym_id);
                if let Some(parent) = &raw.parent {
                    by_parent_name
                        .entry((parent.clone(), raw.name.clone()))
                        .or_default()
                        .push(sym_id);
                }
                if (flags & SYM_FLAG_TAURI_CMD) != 0 {
                    tauri_commands
                        .entry(raw.name.clone())
                        .or_default()
                        .push(sym_id);
                }
            }
            local_to_global.push(local_map);
        }

        let canonical_routes = build_canonical_route_map(&symbols);

        let (implementors_by_base, file_bases) =
            base_names(parsed_files, &symbols, &global_by_name, &local_to_global);

        let reexport_edges = build_reexport_edges(&resolver, parsed_files);

        let mut raw_edges: Vec<(SymbolId, PackedEdge)> = Vec::new();

        let mut dispatch = TraitDispatch::new(&implementors_by_base, &by_parent_name);
        let kotlin = KotlinPackages::new(parsed_files, &symbols, &by_parent_name, &local_to_global);
        let csharp = CSharp::new(parsed_files);
        let inheritance = Inheritance::new(&implementors_by_base, &by_parent_name, &file_bases)
            .with_php_traits(&symbols, &files);
        let mut cpp = CppIncludes::new(&resolver, parsed_files);
        let ruby_builders = ruby::builders(parsed_files);
        for (fidx, (rel_path, pf)) in parsed_files.iter().enumerate() {
            let file_id = FileId::from_index(fidx);
            let file_sym = file_root_sym[fidx];
            let file_is_test = Lang::is_test_path(rel_path);
            let mut imported_bindings: HashMap<String, SymbolId> = HashMap::new();
            // A Go package spans files.
            let mut namespace_bindings: HashMap<String, Vec<FileId>> = HashMap::new();
            let mut imported_fids: HashSet<FileId> = HashSet::new();
            let mut glob_fids: Vec<FileId> = Vec::new();
            // Names bound to a module outside the repository: nothing here defines them.
            let mut external_names: HashSet<&str> = HashSet::new();

            // 1. Imports
            for imp in &pf.imports {
                // `from pkg import util` binds the module, with or without a `pkg/__init__.py`.
                for (local, name) in &imp.names {
                    let module = resolver.resolve_module(pf.lang, rel_path, &imp.specifier, name);
                    if let Some(module) = module {
                        namespace_bindings.insert(local.clone(), vec![module]);
                        imported_fids.insert(module);
                    }
                }
                if pf.lang == Lang::Go {
                    let package = resolver.go_package_files(&imp.specifier);
                    imported_fids.extend(package);
                    if !package.is_empty() {
                        if imp.namespace.as_deref() == Some(".") {
                            glob_fids.extend(package.iter().copied());
                        } else if let Some(ns) = imp.namespace.as_ref() {
                            namespace_bindings.insert(ns.clone(), package.to_vec());
                        }
                    }
                }
                if pf.lang == Lang::Kotlin {
                    imported_fids.extend(kotlin.imported_files(&imp.specifier, &symbols));
                }
                let Some(target_fid) =
                    resolve_import_for_lang(&resolver, pf.lang, rel_path, &imp.specifier)
                else {
                    if is_package_specifier(pf.lang, &imp.specifier) {
                        external_names.extend(imp.names.iter().map(|(local, _)| local.as_str()));
                        external_names.extend(imp.namespace.as_deref());
                    }
                    continue;
                };
                imported_fids.insert(target_fid);
                // Only JavaScript has `export * as ns`.
                let barrel_names = matches!(
                    pf.lang,
                    Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::Vue | Lang::Svelte
                );
                for (local, name) in imp.names.iter().filter(|_| barrel_names) {
                    let mut seen = HashMap::new();
                    if let Some(module) =
                        exported_namespace(target_fid, name, &reexport_edges, 0, &mut seen)
                    {
                        namespace_bindings.insert(local.clone(), vec![module]);
                        imported_fids.insert(module);
                    }
                }
                if matches!(
                    pf.lang,
                    Lang::Rust | Lang::Python | Lang::Java | Lang::Kotlin | Lang::Scala
                ) && imp.names.is_empty()
                    && imp.namespace.is_none()
                {
                    glob_fids.push(target_fid);
                }
                let target_file_sym = file_root_sym[target_fid.index()];
                let edge_flags = if file_is_test { EDGE_FLAG_IS_TEST } else { 0 };
                raw_edges.push((
                    file_sym,
                    PackedEdge {
                        target: target_file_sym,
                        line: imp.line,
                        kind: if imp.is_type_only {
                            EdgeKind::ImportsType
                        } else {
                            EdgeKind::Imports
                        },
                        confidence: CONF_EXACT,
                        flags: edge_flags,
                    },
                ));

                if let Some(ns) = &imp.namespace {
                    namespace_bindings
                        .entry(ns.clone())
                        .or_insert_with(|| vec![target_fid]);
                }
                for (local_name, exported_name) in &imp.names {
                    if let Some(target_sym) = resolve_exported_symbol(
                        target_fid,
                        exported_name,
                        &file_exports,
                        &reexport_edges,
                        0,
                    ) {
                        imported_bindings.insert(local_name.clone(), target_sym);
                        // Through a barrel, the file that defines it is what is in scope.
                        imported_fids.insert(symbols[target_sym.index()].file_id);
                        raw_edges.push((
                            file_sym,
                            PackedEdge {
                                target: target_sym,
                                line: imp.line,
                                kind: if imp.is_type_only {
                                    EdgeKind::ImportsType
                                } else {
                                    EdgeKind::Imports
                                },
                                confidence: CONF_EXACT,
                                flags: edge_flags,
                            },
                        ));
                    }
                }
            }

            let traits = TraitScope {
                file_id,
                imported: &imported_bindings,
                globs: &glob_fids,
                file_exports: &file_exports,
                file_export_collisions: &file_export_collisions,
                reexports: &reexport_edges,
            };
            let lookup = ScopedLookup {
                dir_files: &dir_files,
                file_exports: &file_exports,
                file_export_collisions: &file_export_collisions,
            };
            let scope = CallerScope {
                file_id,
                rel_path,
                is_test: file_is_test,
                imported: &imported_fids,
                files: &files,
            };

            let producers = Producers {
                scope: &scope,
                lang: pf.lang,
                imported: &imported_bindings,
                namespaces: &namespace_bindings,
                file_exports: &file_exports,
                reexports: &reexport_edges,
                by_name: &global_by_name,
                symbols: &symbols,
                files: parsed_files,
            };

            // 2. Calls (Tier 0 Exact -> Tier 1 Resolved -> Tier 2 Heuristic capped at <= 8)
            for call in &pf.calls {
                let mut call = producers.settle(call);
                if pf.lang == Lang::Ruby {
                    call = ruby::settle(call, &ruby_builders);
                }
                let caller_sym = call
                    .caller_sym_idx
                    .and_then(|idx| local_to_global[fidx].get(idx as usize).copied())
                    .unwrap_or(file_sym);
                let caller_class = symbols[caller_sym.index()].parent.as_deref();
                let call = cpp.settle_field(file_id, call, caller_class);
                let (call, is_value) = csharp.settle(
                    file_id,
                    call,
                    caller_class,
                    &inheritance,
                    &scope,
                    &global_by_name,
                );
                let call = &call;
                let is_test = (symbols[caller_sym.index()].flags & SYM_FLAG_IS_TEST) != 0;
                let edge_flags = if is_test { EDGE_FLAG_IS_TEST } else { 0 };
                let edge_kind = if is_test {
                    EdgeKind::TestedBy
                } else {
                    EdgeKind::Calls
                };

                // A Kotlin lambda's receiver is nearer than anything the file or its class declares.
                let received = kotlin.lambda_member(
                    file_id,
                    call,
                    caller_class,
                    &inheritance,
                    &symbols,
                    &scope,
                );
                if !received.is_empty() {
                    push_resolved_edges(
                        &mut raw_edges,
                        caller_sym,
                        &received,
                        call.line,
                        edge_kind,
                        edge_flags,
                    );
                    continue;
                }

                let bare_skips_methods =
                    call.receiver.is_none() && bare_call_skips_methods(pf.lang);
                if call.receiver.is_none() {
                    // A Java member shadows a static import of the same name.
                    let shadowed = pf.lang == Lang::Java
                        && file_exports.contains_key(&(file_id, call.callee.clone()));
                    if let Some(&target_sym) =
                        imported_bindings.get(&call.callee).filter(|_| !shadowed)
                    {
                        raw_edges.push((
                            caller_sym,
                            PackedEdge {
                                target: target_sym,
                                line: call.line,
                                kind: edge_kind,
                                confidence: CONF_EXACT,
                                flags: edge_flags,
                            },
                        ));
                        continue;
                    }
                    let local_key = (file_id, call.callee.clone());
                    let local_hits: Vec<SymbolId> = file_export_collisions
                        .get(&local_key)
                        .map_or_else(
                            || file_exports.get(&local_key).copied().into_iter().collect(),
                            |dups| dups.clone(),
                        )
                        .into_iter()
                        .filter(|&sid| {
                            let kind = symbols[sid.index()].kind;
                            kind != SymbolKind::Route
                                && !(bare_skips_methods && kind == SymbolKind::Method)
                        })
                        .collect();
                    if !local_hits.is_empty() {
                        for local_sym in local_hits {
                            if local_sym != caller_sym {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: local_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence: CONF_EXACT,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                        }
                        continue;
                    }
                }

                // Opt-in LSP overrides written by `fcg enrich --verify-resolved` (empty by default).
                if !override_overlays.is_empty()
                    && apply_overlay_edges(
                        override_overlays,
                        rel_path,
                        caller_sym,
                        call.line,
                        &call.callee,
                        edge_kind,
                        edge_flags,
                        &file_id_by_rel,
                        &local_to_global,
                        &symbols,
                        file_hashes,
                        &mut raw_edges,
                    )
                {
                    continue;
                }

                if call.receiver.is_none() && pf.lang != Lang::Rust && !glob_fids.is_empty() {
                    let hits = glob_hits(
                        &glob_fids,
                        &call.callee,
                        &file_export_collisions,
                        &file_exports,
                        &reexport_edges,
                    );
                    if !hits.is_empty() && hits.len() <= MAX_HEURISTIC_TARGETS {
                        push_resolved_edges(
                            &mut raw_edges,
                            caller_sym,
                            &hits,
                            call.line,
                            edge_kind,
                            edge_flags,
                        );
                        continue;
                    }
                }

                if let Some(targets) = tauri_targets(call, &tauri_commands) {
                    push_dispatch_edges(
                        &mut raw_edges,
                        caller_sym,
                        targets,
                        call.line,
                        edge_kind,
                        edge_flags,
                    );
                    continue;
                }

                if pf.lang == Lang::Ruby {
                    let class = symbols[caller_sym.index()].parent.as_deref();
                    let by = (&global_by_name, &by_parent_name);
                    let found = ruby::targets(call, class, &inheritance, by, &scope, &symbols);
                    if !found.is_empty() {
                        let to = (call.line, edge_kind, edge_flags);
                        push_dispatch_edges(&mut raw_edges, caller_sym, &found, to.0, to.1, to.2);
                        continue;
                    }
                }

                if let Some(recv) = &call.receiver {
                    let mut ns_targets: Vec<SymbolId> = Vec::new();
                    if let Some(ns_files) = namespace_bindings.get(recv) {
                        let mut key = (file_id, call.callee.clone());
                        for &file in ns_files {
                            key.0 = file;
                            if let Some(dups) = file_export_collisions.get(&key) {
                                ns_targets.extend(dups.iter().copied());
                            } else if let Some(target_sym) = resolve_exported_symbol(
                                file,
                                &call.callee,
                                &file_exports,
                                &reexport_edges,
                                0,
                            ) {
                                ns_targets.push(target_sym);
                            }
                        }
                    }
                    if ns_targets.is_empty() && pf.lang == Lang::Lua {
                        let by = (&file_exports, &reexport_edges);
                        ns_targets.extend(lua_module_export(
                            &resolver,
                            rel_path,
                            recv,
                            &call.callee,
                            by,
                        ));
                    }
                    if !ns_targets.is_empty() && ns_targets.len() <= MAX_HEURISTIC_TARGETS {
                        push_resolved_edges(
                            &mut raw_edges,
                            caller_sym,
                            &ns_targets,
                            call.line,
                            edge_kind,
                            edge_flags,
                        );
                        continue;
                    }

                    let caller_type = symbols[caller_sym.index()].parent.as_deref();
                    let inherited =
                        inheritance.targets(recv, &call.callee, caller_type, &scope, &symbols);
                    if !inherited.is_empty() {
                        push_dispatch_edges(
                            &mut raw_edges,
                            caller_sym,
                            &inherited,
                            call.line,
                            edge_kind,
                            edge_flags,
                        );
                        continue;
                    }

                    // Tier 1b: Type-aware parent-scoped method dispatch (`svc.run()` where `svc: BillingService`)
                    let mut targets =
                        scope.parent_scoped(recv, &call.callee, &by_parent_name, &symbols);
                    if !targets.is_empty() {
                        // A trait's own declaration does not stand in for its implementors.
                        let mut implementors = dispatch.others(recv, &call.callee, caller_sym);
                        implementors.retain(|t| {
                            pf.lang == Lang::Rust
                                && !targets.contains(t)
                                && scope.may_call(symbols[t.index()].file_id)
                        });
                        if implementors.len() <= MAX_HEURISTIC_TARGETS {
                            targets.append(&mut implementors);
                        }
                        push_dispatch_edges(
                            &mut raw_edges,
                            caller_sym,
                            &targets,
                            call.line,
                            edge_kind,
                            edge_flags,
                        );
                        continue;
                    }

                    // Tier 1c: Interface / trait polymorphic dispatch (`runner.run()` -> concrete implementors)
                    let declared = global_by_name.get(recv).map_or(&[][..], Vec::as_slice);
                    let resolved_impls = dispatch.others_scoped(
                        recv,
                        &call.callee,
                        caller_sym,
                        &scope,
                        &symbols,
                        declared,
                    );
                    if !resolved_impls.is_empty() && resolved_impls.len() <= MAX_HEURISTIC_TARGETS {
                        push_dispatch_edges(
                            &mut raw_edges,
                            caller_sym,
                            &resolved_impls,
                            call.line,
                            edge_kind,
                            edge_flags,
                        );
                        continue;
                    }
                }

                let declarations = Declarations {
                    named: &global_by_name,
                    members: &by_parent_name,
                    inheritance: &inheritance,
                    symbols: &symbols,
                    parsed: parsed_files,
                    scope: &scope,
                };
                let settled = declarations.settled(pf, &symbols[caller_sym.index()], call);
                if !settled.is_empty() && settled.len() <= MAX_HEURISTIC_TARGETS {
                    let to = (call.line, edge_kind, edge_flags);
                    push_dispatch_edges(&mut raw_edges, caller_sym, &settled, to.0, to.1, to.2);
                    continue;
                }

                // Tier 1d: LSP-verified semantic edge overlay (from `cas-sem` via `fcg enrich`).
                if apply_overlay_edges(
                    edge_overlays,
                    rel_path,
                    caller_sym,
                    call.line,
                    &call.callee,
                    edge_kind,
                    edge_flags,
                    &file_id_by_rel,
                    &local_to_global,
                    &symbols,
                    file_hashes,
                    &mut raw_edges,
                ) {
                    continue;
                }

                // A member of the caller's class comes before a Kotlin top-level function.
                let caller_class = symbols[caller_sym.index()].parent.as_deref();
                let has_member = call.receiver.is_none()
                    && caller_class.is_some_and(|class| {
                        by_parent_name.contains_key(&(class.to_owned(), call.callee.clone()))
                    });
                let declared = kotlin.targets(file_id, call, &symbols, &scope);
                if !has_member && !declared.is_empty() {
                    push_resolved_edges(
                        &mut raw_edges,
                        caller_sym,
                        &declared,
                        call.line,
                        edge_kind,
                        edge_flags,
                    );
                    continue;
                }

                // C#: an inherited or `partial` method by its bare name, or an extension of the receiver.
                if pf.lang == Lang::CSharp {
                    let class = symbols[caller_sym.index()].parent.as_deref();
                    let named = global_by_name.get(&call.callee);
                    let targets =
                        csharp.targets(call, class, &inheritance, named, &symbols, &scope);
                    if !targets.is_empty() || constructs(call) {
                        push_resolved_edges(
                            &mut raw_edges,
                            caller_sym,
                            &targets,
                            call.line,
                            edge_kind,
                            edge_flags,
                        );
                        continue;
                    }
                }

                let header_targets = cpp.targets(
                    file_id,
                    call,
                    symbols[caller_sym.index()].parent.as_deref(),
                    &global_by_name,
                    &inheritance,
                    &symbols,
                    &scope,
                );
                if !header_targets.is_empty() {
                    push_resolved_edges(
                        &mut raw_edges,
                        caller_sym,
                        &header_targets,
                        call.line,
                        edge_kind,
                        edge_flags,
                    );
                    continue;
                }

                // Tier 1e: Canonical parameterized HTTP route matching (`/api/users/${id}` <-> `/api/users/{id}`).
                if let Some(targets) =
                    resolve_canonical_route_targets(&call.callee, &canonical_routes)
                {
                    push_resolved_edges(
                        &mut raw_edges,
                        caller_sym,
                        targets,
                        call.line,
                        edge_kind,
                        edge_flags,
                    );
                    continue;
                }

                let provided = match global_by_name.get(&call.callee) {
                    Some(cands) if pf.lang == Lang::Rust && call.receiver.is_some() => {
                        traits.targets(&call.callee, cands, &symbols)
                    }
                    _ => Vec::new(),
                };
                if !provided.is_empty() && provided.len() <= MAX_HEURISTIC_TARGETS {
                    push_dispatch_edges(
                        &mut raw_edges,
                        caller_sym,
                        &provided,
                        call.line,
                        edge_kind,
                        edge_flags,
                    );
                    continue;
                }

                if let Some(cands) = global_by_name.get(&call.callee) {
                    // For large ambiguous buckets, still probe the current file, imported files,
                    // and same-directory siblings (checking collision-only duplicates too).
                    let scoped_cands: Vec<SymbolId>;
                    let cands_slice: &[SymbolId] = if cands.len() > MAX_HEURISTIC_CANDIDATES {
                        scoped_cands =
                            lookup.candidates(file_id, rel_path, &call.callee, &imported_fids);
                        if scoped_cands.is_empty() {
                            continue;
                        }
                        &scoped_cands
                    } else {
                        cands.as_slice()
                    };
                    let caller_parent = symbols[caller_sym.index()].parent.as_deref();
                    if caller_parent.is_some() && call.receiver.as_deref() == caller_parent {
                        continue;
                    }
                    let caller_is_route = symbols[caller_sym.index()].kind == SymbolKind::Route;
                    let is_schema_or_text = is_schema_or_text(pf.lang);
                    let receiver = call.receiver.as_deref();
                    let outside = !is_value
                        && calls_outside_repo(
                            receiver,
                            &call.callee,
                            &external_names,
                            &global_by_name,
                        );
                    // An outside type can still carry this repository's C# extension methods.
                    if !outside || pf.lang == Lang::CSharp {
                        let mut guessed = receiver.map_or_else(Vec::new, |recv| {
                            inheritance.one_method(
                                recv,
                                (call.callee.as_str(), pf.lang),
                                &symbols,
                                &global_by_name,
                                &scope,
                            )
                        });
                        guessed.extend(declarations.named_after_its_class(pf.lang, call));
                        let mut filtered: Vec<(SymbolId, u8)> = Vec::new();
                        for &target_sym in cands_slice {
                            if filtered.len() > MAX_HEURISTIC_TARGETS {
                                break;
                            }
                            if target_sym == caller_sym
                                || outside && !may_extend(&symbols[target_sym.index()], call)
                            {
                                continue;
                            }
                            let target = &symbols[target_sym.index()];
                            if target.kind == SymbolKind::Route {
                                filtered.push((target_sym, CONF_RESOLVED));
                                continue;
                            }
                            if matches!(target.kind, SymbolKind::File | SymbolKind::Heading) {
                                continue;
                            }
                            let target_lang = parsed_files[target.file_id.index()].1.lang;
                            if !langs_compatible_for_heuristic(pf.lang, target_lang) {
                                continue;
                            }
                            if is_schema_or_text || caller_is_route {
                                filtered.push((target_sym, CONF_HEURISTIC));
                                continue;
                            }
                            let target_path = &files[target.file_id.index()];
                            if !scope.may_call(target.file_id)
                                || (bare_skips_methods && target.kind == SymbolKind::Method)
                                || (call.receiver.is_none()
                                    && hidden_local(target, file_id, pf.lang))
                            {
                                continue;
                            }
                            let is_local_or_imported = scope.is_near(target.file_id);

                            let lone = !is_local_or_imported
                                && is_a_lone_name(
                                    pf.lang,
                                    call.receiver.as_deref(),
                                    target,
                                    cands,
                                    &symbols,
                                    parsed_files,
                                );
                            let carried =
                                is_on_an_object(call.receiver.as_deref(), target, cands, &symbols);
                            if let Some(recv) = call.receiver.as_deref() {
                                let known = is_local_or_imported || guessed.contains(&target_sym);
                                if !known && !lone && !carried {
                                    continue;
                                }
                                if target.parent.is_none() && !carried {
                                    // Allow module-qualified calls like `views.list_users` -> `views.py`,
                                    // but block arbitrary `obj.foo()` from matching free functions.
                                    let stem_matches = target.file_id != file_id
                                        && file_stem(target_path).is_some_and(|stem| stem == recv);
                                    if !stem_matches {
                                        continue;
                                    }
                                } else if !may_guess_member(
                                    recv,
                                    &call.callee,
                                    target.parent.as_deref(),
                                    &imported_bindings,
                                ) || (matches!(recv, "this" | "self" | "super" | "cls")
                                    && target.parent.as_deref() != caller_parent)
                                {
                                    continue;
                                }
                            } else if !is_local_or_imported
                                && !lone
                                && !is_the_one_ambient(
                                    pf.lang,
                                    target,
                                    cands,
                                    &symbols,
                                    parsed_files,
                                )
                            {
                                continue;
                            }
                            filtered.push((target_sym, CONF_HEURISTIC));
                        }
                        if filtered.len() <= MAX_HEURISTIC_TARGETS {
                            for (target_sym, confidence) in filtered {
                                raw_edges.push((
                                    caller_sym,
                                    PackedEdge {
                                        target: target_sym,
                                        line: call.line,
                                        kind: edge_kind,
                                        confidence,
                                        flags: edge_flags,
                                    },
                                ));
                            }
                        }
                    }
                }
            }

            // 3. Type refs (extends / implements / impl Trait for Type)
            for tref in &pf.type_refs {
                let src_sym = tref
                    .source_sym_idx
                    .and_then(|idx| local_to_global[fidx].get(idx as usize).copied())
                    .unwrap_or(file_sym);
                let separator = if pf.lang == Lang::Ruby { "." } else { "::" };
                let target_lookup = tref
                    .target_name
                    .rsplit(separator)
                    .next()
                    .unwrap_or(&tref.target_name);
                let edge_kind = if tref.is_implements {
                    EdgeKind::Implements
                } else {
                    EdgeKind::Inherits
                };
                let ns_sym = tref
                    .target_name
                    .rsplit_once('.')
                    .or_else(|| tref.target_name.rsplit_once("::"))
                    .and_then(|(ns, leaf)| {
                        namespace_bindings.get(ns)?.iter().find_map(|&fid| {
                            file_export_collisions
                                .get(&(fid, leaf.to_owned()))
                                .and_then(|dups| {
                                    dups.iter().copied().find(|id| {
                                        matches!(
                                            symbols[id.index()].kind,
                                            SymbolKind::Class
                                                | SymbolKind::Trait
                                                | SymbolKind::Interface
                                                | SymbolKind::Struct
                                                | SymbolKind::Enum
                                        )
                                    })
                                })
                                .or_else(|| {
                                    resolve_exported_symbol(
                                        fid,
                                        leaf,
                                        &file_exports,
                                        &reexport_edges,
                                        0,
                                    )
                                })
                        })
                    });
                if let Some(&target_sym) = ns_sym
                    .as_ref()
                    .or_else(|| imported_bindings.get(target_lookup))
                {
                    raw_edges.push((
                        src_sym,
                        PackedEdge {
                            target: target_sym,
                            line: tref.line,
                            kind: edge_kind,
                            confidence: CONF_EXACT,
                            flags: 0,
                        },
                    ));
                } else if let Some(cands) = global_by_name.get(target_lookup) {
                    let scoped: Vec<SymbolId>;
                    let slice: &[SymbolId] = if cands.len() > MAX_HEURISTIC_CANDIDATES {
                        scoped =
                            lookup.candidates(file_id, rel_path, target_lookup, &imported_fids);
                        if scoped.is_empty() {
                            continue;
                        }
                        &scoped
                    } else {
                        cands.as_slice()
                    };
                    let compat: Vec<SymbolId> = slice
                        .iter()
                        .copied()
                        .filter(|&target_sym| {
                            if target_sym == src_sym {
                                return false;
                            }
                            let target_lang = parsed_files
                                [symbols[target_sym.index()].file_id.index()]
                            .1
                            .lang;
                            langs_compatible_for_heuristic(pf.lang, target_lang)
                        })
                        .collect();
                    if compat.len() <= 4 {
                        for target_sym in compat {
                            raw_edges.push((
                                src_sym,
                                PackedEdge {
                                    target: target_sym,
                                    line: tref.line,
                                    kind: edge_kind,
                                    confidence: CONF_HEURISTIC,
                                    flags: 0,
                                },
                            ));
                        }
                    }
                }
            }
        }

        let num_syms = symbols.len();
        drop_uncallable(&mut raw_edges, &symbols, parsed_files);
        let (fwd_offsets, fwd_edges) = build_csr(num_syms, &raw_edges, false);
        let (rev_offsets, rev_edges) = build_csr(num_syms, &raw_edges, true);

        encode_fcgcsr03(
            &files,
            &file_langs,
            &file_root_sym,
            &symbols,
            &fwd_offsets,
            &fwd_edges,
            &rev_offsets,
            &rev_edges,
        )
    }
}
