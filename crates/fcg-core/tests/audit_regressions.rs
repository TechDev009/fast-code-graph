use std::fs;
use std::path::Path;
use std::process::Command;

use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FindKind};
use tempfile::tempdir;

fn write(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?} failed");
}

fn open(root: &Path) -> Engine {
    let engine = Engine::open(root).unwrap();
    engine.sync().unwrap();
    engine
}

fn files_matching(engine: &Engine, query: &str) -> Vec<String> {
    engine
        .find(query, FindKind::All, None)
        .unwrap()
        .into_iter()
        .map(|h| h.path)
        .collect()
}

#[test]
fn subdirectory_root_honors_parent_ignore_and_reports_changes() {
    let dir = tempdir().unwrap();
    git(dir.path(), &["init"]);
    write(dir.path(), ".gitignore", "secret.txt\n");
    write(dir.path(), "pkg/.fcg.toml", "");
    write(dir.path(), "pkg/secret.txt", "PLANTED_VALUE\n");
    write(dir.path(), "pkg/a.ts", "export function a() {}\n");
    write(
        dir.path(),
        "pkg/a.test.ts",
        "import { a } from './a';\na();\n",
    );
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-m", "init"]);
    write(
        dir.path(),
        "pkg/a.ts",
        "export function a() { return 1; }\n",
    );

    let engine = open(&dir.path().join("pkg"));
    assert!(files_matching(&engine, "PLANTED_VALUE").is_empty());
    let result = engine.affected(&["git:HEAD".to_owned()], 4).unwrap();
    assert_eq!(result.changed_files, vec!["a.ts".to_owned()]);
    assert!(result.direct.iter().any(|t| t.file_path == "a.test.ts"));
}

#[test]
fn deleting_an_imported_file_still_selects_its_tests() {
    let dir = tempdir().unwrap();
    git(dir.path(), &["init"]);
    write(dir.path(), "k.ts", "export function k() {}\n");
    write(dir.path(), "k.test.ts", "import { k } from './k';\nk();\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-m", "init"]);
    fs::remove_file(dir.path().join("k.ts")).unwrap();

    let result = open(dir.path())
        .affected(&["git:HEAD".to_owned()], 4)
        .unwrap();
    assert_eq!(result.changed_files, vec!["k.ts".to_owned()]);
    assert!(result.direct.iter().any(|t| t.file_path == "k.test.ts"));
}

#[test]
fn tsconfig_alias_resolves_and_output_dir_names_under_src_are_indexed() {
    let dir = tempdir().unwrap();
    write(dir.path(), "package.json", "{}");
    write(
        dir.path(),
        "tsconfig.json",
        "{ /* c */ \"compilerOptions\": { \"paths\": { \"@/*\": [\"./src/*\"], }, }, }",
    );
    write(
        dir.path(),
        "src/build/h.ts",
        "export function helper() {}\n",
    );
    write(
        dir.path(),
        "dist/bundle.ts",
        "export function bundled() {}\n",
    );
    write(
        dir.path(),
        "app/m.ts",
        "import { helper } from '@/build/h';\nexport function main() { helper(); }\n",
    );

    let engine = open(dir.path());
    let (hits, _) = engine
        .impact("src/build/h.ts", ImpactDirection::Callers, 2, false)
        .unwrap();
    assert!(hits.iter().any(|h| h.file_path == "app/m.ts"), "{hits:?}");
    assert!(files_matching(&engine, "bundled").is_empty());
}

#[test]
fn deeply_nested_sources_do_not_overflow_the_stack() {
    let dir = tempdir().unwrap();
    let chain = format!("var s = \"a\"{};\n", "+\"a\"".repeat(60_000));
    let nested = format!("x = {}1{}\n", "(".repeat(100_000), ")".repeat(100_000));
    let arrays = format!("var a = {}{};\n", "[".repeat(100_000), "]".repeat(100_000));
    // Just inside the cap, so the recursive walkers run at full depth on a worker stack.
    let at_cap = format!(
        "fn f() {{ let _ = {}1{}; }}\n",
        "(".repeat(900),
        ")".repeat(900)
    );
    write(dir.path(), "chain.js", &chain);
    write(dir.path(), "nested.py", &nested);
    write(dir.path(), "arrays.ts", &arrays);
    write(
        dir.path(),
        "view.vue",
        &format!("<script>\n{arrays}</script>\n"),
    );
    write(
        dir.path(),
        "data.json",
        &format!("{}{}", "[".repeat(100_000), "]".repeat(100_000)),
    );
    write(
        dir.path(),
        "data.toml",
        &format!("a = {}{}\n", "[".repeat(100_000), "]".repeat(100_000)),
    );
    write(
        dir.path(),
        "data.yaml",
        &format!("a: {}{}\n", "[".repeat(100_000), "]".repeat(100_000)),
    );
    write(dir.path(), "cap.rs", &at_cap);
    open(dir.path());
}

#[test]
fn damaged_cache_blob_is_parsed_again() {
    let dir = tempdir().unwrap();
    write(dir.path(), "keep.ts", "export function keptSymbol() {}\n");
    write(dir.path(), "other.ts", "export function other() {}\n");
    let engine = open(dir.path());
    let cas = engine.paths().cas_dir.clone();
    for shard in fs::read_dir(cas).unwrap().flatten() {
        for blob in fs::read_dir(shard.path()).unwrap().flatten() {
            let mut bytes = fs::read(blob.path()).unwrap();
            bytes.truncate(8);
            fs::write(blob.path(), bytes).unwrap();
        }
    }
    write(dir.path(), "other.ts", "export function otherEdited() {}\n");
    engine.sync().unwrap();
    assert!(files_matching(&engine, "keptSymbol").contains(&"keep.ts".to_owned()));
}

#[test]
fn interrupted_sync_is_redone() {
    let dir = tempdir().unwrap();
    write(dir.path(), "a.ts", "export function original() {}\n");
    let engine = open(dir.path());
    let paths = engine.paths().clone();
    let marker = paths.manifest_path.with_file_name("sync.pending");
    fs::write(&paths.graph_csr_path, b"stale").unwrap();
    fs::write(&marker, b"").unwrap();
    engine.sync().unwrap();
    assert!(!marker.exists());
    assert!(files_matching(&engine, "original").contains(&"a.ts".to_owned()));
}

#[test]
fn repo_config_cannot_move_the_cache_outside_the_repository() {
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    write(outside.path(), "cas/precious.txt", "keep");
    let target = outside.path().to_string_lossy().replace('\\', "/");
    write(
        dir.path(),
        ".fcg.toml",
        &format!("[worktree]\ncas_dir_override = \"{target}\"\n"),
    );
    assert!(Engine::open(dir.path()).is_err());
    assert!(outside.path().join("cas/precious.txt").is_file());
}

#[test]
fn clean_leaves_files_it_did_not_write() {
    let dir = tempdir().unwrap();
    write(dir.path(), "a.ts", "export function a() {}\n");
    let engine = open(dir.path());
    let stray = engine.paths().cas_dir.join("precious.txt");
    fs::write(&stray, "keep").unwrap();
    engine.clean(true).unwrap();
    assert!(stray.is_file());
}

#[test]
fn qualified_slice_and_late_text_matches() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        "lib.rs",
        "struct A;\nimpl A {\n    fn run(&self) {}\n}\n",
    );
    for i in 0..400 {
        write(dir.path(), &format!("t/{i:04}.txt"), "nothing here\n");
    }
    write(dir.path(), "t/9999.txt", "zq\n");
    let engine = open(dir.path());
    for spec in ["A::run", "lib.rs#A::run"] {
        let spans = engine.slice(&[spec.to_owned()], 0).unwrap();
        assert!(!spans.is_empty(), "{spec}");
    }
    assert!(files_matching(&engine, "zq").contains(&"t/9999.txt".to_owned()));
}

#[cfg(unix)]
#[test]
fn unreadable_file_does_not_force_a_sync_on_every_query() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    write(dir.path(), "ok.ts", "export function readable() {}\n");
    write(dir.path(), "locked.ts", "export function hidden() {}\n");
    let locked = dir.path().join("locked.ts");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&locked).is_ok() {
        return; // Root ignores the mode bits.
    }
    open(dir.path());

    // A new engine has no freshness cache, so this compares the manifest with the disk.
    let engine = Engine::open(dir.path()).unwrap();
    assert!(engine.ensure_fresh().unwrap().is_none());

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
    engine.sync().unwrap();
    assert!(files_matching(&engine, "hidden").contains(&"locked.ts".to_owned()));
}

#[test]
fn dead_code_ignores_symbols_referenced_by_value() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        "a.rs",
        "const LIMIT: u32 = 3;\nfn on_tick() {}\nfn orphan() {}\n\
         pub fn start() {\n    register(on_tick);\n    let _ = LIMIT;\n}\n",
    );
    let dead: Vec<String> = open(dir.path())
        .dead(&[], false, 50)
        .unwrap()
        .symbols
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(dead.contains(&"orphan".to_owned()), "{dead:?}");
    assert!(!dead.contains(&"LIMIT".to_owned()), "{dead:?}");
    assert!(!dead.contains(&"on_tick".to_owned()), "{dead:?}");
}

#[test]
fn java_platform_imports_do_not_bind_to_repository_classes() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        "src/com/acme/List.java",
        "package com.acme;\npublic class List {}\n",
    );
    write(
        dir.path(),
        "src/com/acme/UsesJdk.java",
        "package com.acme;\nimport java.util.List;\npublic class UsesJdk {}\n",
    );
    write(
        dir.path(),
        "src/app/UsesOwn.java",
        "package app;\nimport com.acme.List;\npublic class UsesOwn {}\n",
    );
    let (hits, _) = open(dir.path())
        .impact("src/com/acme/List.java", ImpactDirection::Callers, 1, false)
        .unwrap();
    let files: Vec<&str> = hits.iter().map(|h| h.file_path.as_str()).collect();
    assert!(files.contains(&"src/app/UsesOwn.java"), "{files:?}");
    assert!(!files.contains(&"src/com/acme/UsesJdk.java"), "{files:?}");
}

#[test]
fn concurrent_syncs_from_separate_engines_agree() {
    let dir = tempdir().unwrap();
    for i in 0..40 {
        write(
            dir.path(),
            &format!("src/m{i}.ts"),
            &format!("export function f{i}() {{ return {i}; }}\n"),
        );
    }
    let root = dir.path().to_path_buf();
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let root = root.clone();
            std::thread::spawn(move || Engine::open(&root).unwrap().sync().unwrap())
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap().files_indexed, 40);
    }
    assert!(Engine::open(&root)
        .unwrap()
        .ensure_fresh()
        .unwrap()
        .is_none());
}

#[test]
fn find_alternation_and_unanswered_targets_are_not_silent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir_all(root.join(".github/actions/gate")).expect("mkdir");
    std::fs::write(
        root.join("notes.md"),
        "alpha one\nbeta two\nliteral a|b here\n",
    )
    .expect("write");
    std::fs::write(root.join("m.py"), "def gamma():\n    pass\n").expect("write");
    std::fs::write(
        root.join(".github/actions/gate/action.yml"),
        "name: delta\n",
    )
    .expect("write");
    let engine = fcg_core::Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let lines = |query: &str| {
        let hits = engine
            .find(query, fcg_core::FindKind::Text, None)
            .expect("find");
        hits.iter()
            .map(|h| format!("{}:{}", h.path, h.line))
            .collect::<Vec<_>>()
    };
    assert_eq!(lines("alpha one\\|beta two"), ["notes.md:1", "notes.md:2"]);
    assert_eq!(lines("alpha|delta").len(), 2);
    assert_eq!(lines("a|b"), ["notes.md:3"]);

    let spans: Vec<String> = ["m.py:gamma", "nope.py:1-2", "m.py#nothing"]
        .map(str::to_owned)
        .to_vec();
    let slices = engine.slice(&spans, 0).expect("slice");
    let note = engine.missing_note(&spans, slices.iter().map(|s| s.span.as_str()));
    assert!(
        !note.contains("gamma:") && note.contains("nope.py:1-2: no such file"),
        "{note}"
    );
    assert!(note.contains("m.py#nothing: file is indexed"), "{note}");
}

#[test]
fn typescript_calls_do_not_bind_to_unreachable_targets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).expect("mkdir");
    std::fs::create_dir_all(root.join("test")).expect("mkdir");
    for (rel, body) in [
        (
            "src/box.ts",
            "export class Box {\n  get() { return 1 }\n  draw() { return 2 }\n}\n\
             export class MemoryCache {\n  set() {}\n}\n\
             export const t = { object() {} };\n\
             export interface Sink { drain(): void }\n",
        ),
        (
            "src/use.ts",
            "import { z } from \"some-schema\";\n\
             export function use(map, cache, socket: WebSocket) {\n  map.get();\n  \
             cache.set();\n  z.object();\n  socket.draw();\n}\n\
             export function empty(sink: Sink) {\n  sink.drain();\n}\n",
        ),
        ("src/paint.ts", "export function paint() {}\n"),
        (
            "src/app.ts",
            "import { paint } from \"some-library\";\n\
             export class View {\n  draw() { return 0 }\n  show(deps) {\n    \
             deps.bucket.draw();\n    get();\n    paint();\n    fake.put();\n  }\n}\n",
        ),
        (
            "test/fake.test.ts",
            "export const fake = {\n  put() {},\n};\n\
             export class FakeSink implements Sink {\n  drain() {}\n}\n",
        ),
    ] {
        std::fs::write(root.join(rel), body).expect("write");
    }
    let engine = fcg_core::Engine::open(root).expect("open");
    engine.sync().expect("sync");
    let graph = fcg_core::graph::CodeGraph::load(&engine.paths().worktree_dir.join("graph.csr"))
        .expect("graph");

    let mut calls = Vec::new();
    for (file_id, path) in graph.files_iter() {
        for id in graph.file_symbol_ids(file_id) {
            let caller = graph.symbol(id).expect("symbol");
            for edge in graph.outgoing_edges(id) {
                if edge.kind != fcg_core::graph::EdgeKind::Calls {
                    continue;
                }
                let target = graph.symbol(edge.target).expect("target");
                let target_path = graph.file_path(target.file_id).expect("path");
                calls.push(format!(
                    "{path}#{} -> {target_path}#{}",
                    caller.name, target.name
                ));
            }
        }
    }
    calls.sort();
    // Only the member call on an object of unknown type still reaches methods, as guesses: the
    // bare `get()`, the external `paint()` and the call into a test file link nowhere.
    assert_eq!(
        calls,
        [
            "src/app.ts#show -> src/app.ts#draw",
            "src/app.ts#show -> src/box.ts#draw",
            // `cache` is named after its owner; `map.get()`, `z.object()` and a `WebSocket`
            // are not calls on anything here.
            "src/use.ts#use -> src/box.ts#set"
        ]
    );
}
