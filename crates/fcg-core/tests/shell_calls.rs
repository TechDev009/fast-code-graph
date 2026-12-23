//! Shell calls across folders, and `source` paths built at run time.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// The files that call each `file#function` target. Imports are left out.
fn caller_files(files: &[(&str, &str)], targets: &[&str]) -> Vec<Vec<String>> {
    let dir = tempdir().unwrap();
    for (rel, content) in files {
        let full = dir.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let engine = Engine::open(dir.path()).unwrap();
    engine.sync().unwrap();
    targets
        .iter()
        .map(|target| {
            let (hits, _) = engine
                .impact(target, ImpactDirection::Callers, 1, true)
                .unwrap();
            let mut found: Vec<String> = hits
                .into_iter()
                .filter(|hit| hit.edge_kind != "IMPORTS")
                .map(|hit| hit.file_path)
                .collect();
            found.sort();
            found.dedup();
            found
        })
        .collect()
}

#[test]
fn a_function_defined_once_is_called_from_any_folder() {
    let found = caller_files(
        &[
            ("core.sh", "shared_log() { echo \"$1\"; }\n"),
            ("plugins/a.sh", "plugin_run() { shared_log a; }\n"),
            ("hooks/deep/b.sh", "x=\"$(shared_log b)\"\n"),
        ],
        &["core.sh#shared_log"],
    );
    assert_eq!(found[0], ["hooks/deep/b.sh", "plugins/a.sh"]);
}

#[test]
fn a_name_defined_twice_is_not_guessed_across_folders() {
    let found = caller_files(
        &[
            ("one/lib.sh", "setup_env() { :; }\n"),
            ("two/lib.sh", "setup_env() { :; }\n"),
            ("app/main.sh", "start() { setup_env; }\n"),
        ],
        &["one/lib.sh#setup_env", "two/lib.sh#setup_env"],
    );
    assert_eq!(found, [Vec::<String>::new(), Vec::new()]);
}

#[test]
fn a_function_named_like_a_command_is_not_guessed_across_folders() {
    let found = caller_files(
        &[
            ("test/mock.sh", "curl() { :; }\necho() { :; }\n"),
            ("app/main.sh", "start() { curl -s x; echo done; }\n"),
        ],
        &["test/mock.sh#curl", "test/mock.sh#echo"],
    );
    assert_eq!(found, [Vec::<String>::new(), Vec::new()]);
}

#[test]
fn a_shell_command_does_not_reach_another_language() {
    let found = caller_files(
        &[
            ("tools/gen.py", "def build_docs():\n    pass\n"),
            ("app/main.sh", "start() { build_docs; }\n"),
        ],
        &["tools/gen.py#build_docs"],
    );
    assert_eq!(found[0], Vec::<String>::new());
}

#[test]
fn a_source_path_built_at_run_time_is_followed_by_its_literal_end() {
    for line in [
        ". \"$(dirname \"$0\")/../lib/util.sh\"",
        "source \"$SCRIPT_DIR/../lib/util.sh\"",
        ". \"${ROOT}/lib/util.sh\"",
        ". \"$(cd \"$(dirname \"$0\")/..\" && pwd)/lib/util.sh\"",
        "source ../lib/util.sh",
    ] {
        let main = format!("{line}\nstart() {{ helper_fn; }}\n");
        // Two definitions, so only the `source` line can say which one is meant.
        let found = caller_files(
            &[
                ("lib/util.sh", "helper_fn() { :; }\n"),
                ("other/util.sh", "helper_fn() { :; }\n"),
                ("app/main.sh", &main),
            ],
            &["lib/util.sh#helper_fn", "other/util.sh#helper_fn"],
        );
        assert_eq!(found[0], ["app/main.sh"], "{line}");
        assert_eq!(found[1], Vec::<String>::new(), "{line}");
    }
}

#[test]
fn a_source_path_in_the_home_directory_is_not_read_as_a_repository_file() {
    let found = caller_files(
        &[
            ("profile.sh", "greet_user() { :; }\n"),
            ("other/profile.sh", "greet_user() { :; }\n"),
            (
                "app/main.sh",
                ". \"$HOME/profile.sh\"\nstart() { greet_user; }\n",
            ),
        ],
        &["profile.sh#greet_user"],
    );
    assert_eq!(found[0], Vec::<String>::new());
}
