//! What a default export names, and what `f.call(..)` calls.

use std::fs;

use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::tempdir;

/// The functions that call each `file#symbol` target, as `file:function`. Imports are left out.
fn callers(files: &[(&str, &str)], targets: &[&str]) -> Vec<Vec<String>> {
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
            let Ok((hits, _)) = engine.impact(target, ImpactDirection::Callers, 1, true) else {
                return Vec::new();
            };
            let mut found: Vec<String> = hits
                .into_iter()
                .filter(|hit| !hit.symbol.ends_with(".js"))
                .map(|hit| format!("{}:{}", hit.file_path, hit.symbol))
                .collect();
            found.sort();
            found.dedup();
            found
        })
        .collect()
}

#[test]
fn a_name_declared_inside_a_default_export_is_not_the_default() {
    let found = callers(
        &[
            (
                "xhr.js",
                "const ok = true;\nexport default ok &&\n  function (config) {\n    let useToken;\n    useToken = config.token;\n    return useToken;\n  };\n",
            ),
            (
                "adapters.js",
                "import xhr from './xhr.js';\nexport function pick(c) { return xhr(c); }\n",
            ),
        ],
        &["xhr.js#useToken"],
    );
    assert_eq!(found[0], Vec::<String>::new());
}

#[test]
fn a_default_exported_object_is_called_through_its_members() {
    let found = callers(
        &[
            (
                "obj.js",
                "export default {\n  firstMethod() { return 1; },\n  secondMethod() { return 2; },\n};\n",
            ),
            (
                "use.js",
                "import tools from './obj.js';\nexport function use() { return tools.secondMethod(); }\n",
            ),
        ],
        &["obj.js#secondMethod", "obj.js#firstMethod"],
    );
    assert_eq!(found[0], ["use.js:use"]);
    assert_eq!(found[1], Vec::<String>::new());
}

#[test]
fn export_default_of_a_name_binds_that_name() {
    let found = callers(
        &[
            (
                "helper.js",
                "function other() {}\nfunction helper() {}\nexport default helper;\n",
            ),
            (
                "use.js",
                "import h from './helper.js';\nexport function use() { return h(); }\n",
            ),
        ],
        &["helper.js#helper", "helper.js#other"],
    );
    assert_eq!(found[0], ["use.js:use"]);
    assert_eq!(found[1], Vec::<String>::new());
}

#[test]
fn a_default_exported_declaration_is_still_the_default() {
    let found = callers(
        &[
            (
                "run.js",
                "export default function run() { function inner() {} inner(); }\n",
            ),
            (
                "use.js",
                "import go from './run.js';\nexport function use() { return go(); }\n",
            ),
        ],
        &["run.js#run"],
    );
    assert_eq!(found[0], ["use.js:use"]);
}

#[test]
fn call_apply_and_bind_use_the_function_they_are_on() {
    let found = callers(
        &[
            ("data.js", "export default function transform() {}\n"),
            ("named.js", "export function send() {}\n"),
            (
                "use.js",
                "import transform from './data.js';\nimport * as net from './named.js';\nfunction local() {}\nexport function byCall(c) { return transform.call(c, 1); }\nexport function byApply(c) { return local.apply(c, []); }\nexport function byBind() { return net.send.bind(null); }\nclass Panel {\n  setup() { this.onClick = this.click.bind(this); }\n  click() {}\n}\n",
            ),
        ],
        &[
            "data.js#transform",
            "use.js#local",
            "named.js#send",
            "use.js#click",
        ],
    );
    assert_eq!(found[0], ["use.js:byCall"]);
    assert_eq!(found[1], ["use.js:byApply"]);
    assert_eq!(found[2], ["use.js:byBind"]);
    assert_eq!(found[3], ["use.js:setup"]);
}

#[test]
fn call_on_a_parameter_or_an_unknown_name_reaches_nothing() {
    let found = callers(
        &[
            ("decoy.js", "export function handler() {}\nexport function job() {}\n"),
            (
                "use.js",
                "export function run(handler) { return handler.call(null); }\nexport function other(q) { const job = q.next(); job.apply(null, []); }\n",
            ),
        ],
        &["decoy.js#handler", "decoy.js#job"],
    );
    assert_eq!(found[0], Vec::<String>::new());
    assert_eq!(found[1], Vec::<String>::new());
}

#[test]
fn a_default_exported_function_value_is_the_caller_and_the_default() {
    let found = callers(
        &[
            ("build.js", "export function build() {}\n"),
            (
                "http.js",
                "import { build } from './build.js';\nconst ok = true;\nexport default ok &&\n  function send(c) {\n    const url = build(c);\n    return url;\n  };\n",
            ),
            (
                "xhr.js",
                "import { build } from './build.js';\nexport default (c) => build(c);\n",
            ),
            (
                "use.js",
                "import http from './http.js';\nexport function use() { return http(); }\n",
            ),
        ],
        &["build.js#build", "http.js#send"],
    );
    assert_eq!(found[0], ["http.js:send", "xhr.js:default"]);
    assert_eq!(found[1], ["use.js:use"]);
}
