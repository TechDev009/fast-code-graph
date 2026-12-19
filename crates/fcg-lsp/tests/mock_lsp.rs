use std::fs;
use std::path::Path;
use std::time::Duration;

use fcg_lsp::{CallDirection, LspBroker, LspBrokerConfig, LspLanguage, ServerSpec, TypeDirection};

#[cfg(unix)]
fn write_mock_lsp_script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join(name);
    fs::write(&script, body).unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();
    script
}

#[cfg(unix)]
const MOCK_LSP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys, time

def read_msg():
    content_length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line_s = line.decode("utf-8", errors="replace").strip()
        if not line_s:
            if content_length is not None:
                break
            continue
        if line_s.lower().startswith("content-length:"):
            content_length = int(line_s.split(":", 1)[1].strip())
    body = sys.stdin.buffer.read(content_length)
    return json.loads(body.decode("utf-8"))

def send_msg(obj):
    raw = json.dumps(obj).encode("utf-8")
    header = f"Content-Length: {len(raw)}\r\n\r\n".encode("ascii")
    sys.stdout.buffer.write(header + raw)
    sys.stdout.buffer.flush()

doc_versions = {}
apply_edit_reply = None

while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method is None and req_id == 9001:
        apply_edit_reply = msg.get("result")
        continue

    if method == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "serverInfo": {"name": "mock-lsp", "version": "1.2.3"},
                "capabilities": {
                    "definitionProvider": True,
                    "referencesProvider": True,
                    "hoverProvider": True,
                    "documentSymbolProvider": True,
                    "implementationProvider": True,
                    "callHierarchyProvider": True,
                    "typeHierarchyProvider": True,
                    "diagnosticProvider": {"interFileDependencies": False, "workspaceDiagnostics": False}
                }
            }
        })
        # Immediately test that the client rejects workspace/applyEdit (read-only invariant).
        send_msg({
            "jsonrpc": "2.0",
            "id": 9001,
            "method": "workspace/applyEdit",
            "params": {"edit": {}}
        })
    elif method == "textDocument/didOpen":
        td = params["textDocument"]
        doc_versions[td["uri"]] = td["version"]
    elif method == "textDocument/didChange":
        td = params["textDocument"]
        doc_versions[td["uri"]] = td["version"]
    elif method == "textDocument/definition":
        uri = params["textDocument"]["uri"]
        line = params["position"]["line"]
        if line == 99:
            time.sleep(2.0)
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "uri": uri,
                "range": {
                    "start": {"line": 0, "character": 7},
                    "end": {"line": 0, "character": 18}
                }
            }]
        })
    elif method == "textDocument/implementation":
        uri = params["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [
                {"uri": uri, "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 12}}}
            ]
        })
    elif method == "textDocument/prepareTypeHierarchy":
        uri = params["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "name": "Service",
                "kind": 5,
                "uri": uri,
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 3, "character": 1}},
                "selectionRange": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 13}}
            }]
        })
    elif method == "typeHierarchy/supertypes":
        uri = params["item"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "name": "BaseService\u202E",
                "kind": 11,
                "uri": uri,
                "detail": "core",
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 2, "character": 1}},
                "selectionRange": {"start": {"line": 0, "character": 10}, "end": {"line": 0, "character": 21}}
            }]
        })
    elif method == "typeHierarchy/subtypes":
        uri = params["item"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "name": "HttpService",
                "kind": 5,
                "uri": uri,
                "range": {"start": {"line": 4, "character": 0}, "end": {"line": 6, "character": 1}},
                "selectionRange": {"start": {"line": 4, "character": 6}, "end": {"line": 4, "character": 17}}
            }]
        })
    elif method == "textDocument/references":
        uri = params["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [
                {"uri": uri, "range": {"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 18}}},
                {"uri": uri, "range": {"start": {"line": 2, "character": 2}, "end": {"line": 2, "character": 13}}},
                {"uri": uri, "range": {"start": {"line": 2, "character": 2}, "end": {"line": 2, "character": 13}}}
            ]
        })
    elif method == "textDocument/hover":
        uri = params["textDocument"]["uri"]
        ver = doc_versions.get(uri, 0)
        secret_leaked = "FCG_LSP_INTEGRATION_SECRET" in os.environ
        edit_applied = bool(apply_edit_reply and apply_edit_reply.get("applied"))
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "contents": {
                    "kind": "markdown",
                    "value": f"v={ver} leaked={secret_leaked} edit={edit_applied}\u202Ehidden"
                },
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 10}}
            }
        })
    elif method == "textDocument/diagnostic":
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "kind": "full",
                "items": [
                    {
                        "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 5}},
                        "severity": 1,
                        "code": "TS2322",
                        "source": "ts",
                        "message": "Type 'string' is not assignable to type 'number'\u200B"
                    },
                    {
                        "range": {"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 5}},
                        "severity": 2,
                        "code": "TS6133",
                        "source": "ts",
                        "message": "Unused variable"
                    }
                ]
            }
        })
    elif method == "textDocument/documentSymbol":
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "name": "Service",
                "kind": 5,
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 10, "character": 1}},
                "children": [{
                    "name": "asyncScope",
                    "kind": 8,
                    "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 20}}
                }]
            }]
        })
    elif method == "textDocument/prepareCallHierarchy":
        uri = params["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "name": "handle",
                "kind": 12,
                "uri": uri,
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 3, "character": 1}},
                "selectionRange": {"start": {"line": 0, "character": 9}, "end": {"line": 0, "character": 15}}
            }]
        })
    elif method == "callHierarchy/incomingCalls":
        uri = params["item"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "from": {
                    "name": "main",
                    "kind": 12,
                    "uri": uri,
                    "range": {"start": {"line": 4, "character": 0}, "end": {"line": 6, "character": 1}},
                    "selectionRange": {"start": {"line": 4, "character": 9}, "end": {"line": 4, "character": 13}}
                },
                "fromRanges": [{"start": {"line": 5, "character": 2}, "end": {"line": 5, "character": 8}}]
            }]
        })
    elif method == "textDocument/rename":
        uri = params["textDocument"]["uri"]
        new_name = params["newName"]
        if new_name == "escapeTest":
            send_msg({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "changes": {
                        "file:///etc/passwd": [{
                            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                            "newText": "pwned"
                        }]
                    }
                }
            })
        else:
            send_msg({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "changes": {
                        uri: [
                            {"range": {"start": {"line": 0, "character": 13}, "end": {"line": 0, "character": 23}}, "newText": new_name},
                            {"range": {"start": {"line": 1, "character": 8}, "end": {"line": 1, "character": 18}}, "newText": new_name}
                        ]
                    }
                }
            })
    elif method == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": None})
    elif method == "exit":
        break
"#;

#[cfg(unix)]
#[test]
fn end_to_end_mock_lsp_queries_security_and_timeouts() {
    let ws = tempfile::tempdir().unwrap();
    let script_dir = tempfile::tempdir().unwrap();
    let mock_bin = write_mock_lsp_script(script_dir.path(), "mock-ts-lsp", MOCK_LSP_PY);

    let ts_file = ws.path().join("src").join("app.ts");
    fs::create_dir_all(ts_file.parent().unwrap()).unwrap();
    fs::write(
        &ts_file,
        "export const asyncScope = 1;\nlet y = asyncScope;\n",
    )
    .unwrap();

    // Inject a secret in our process env to confirm it is never forwarded to the LSP child.
    std::env::set_var("FCG_LSP_INTEGRATION_SECRET", "sk-never-leak");

    let broker = LspBroker::new(LspBrokerConfig {
        max_servers: 2,
        idle_ttl: Duration::from_secs(60),
        init_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_millis(350),
        heavy_timeout: Duration::from_secs(3),
        readiness_timeout: Duration::from_secs(2),
        circuit_breaker_threshold: 2,
        circuit_breaker_window: Duration::from_secs(30),
    });
    broker
        .register_spec(ServerSpec {
            language: LspLanguage::TypeScript,
            server_name: "mock-ts-lsp".into(),
            candidates: vec![mock_bin.to_string_lossy().into_owned()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["package.json".into()],
            install_hint: "mock".into(),
        })
        .unwrap();

    // 1. Definition
    let defs = broker
        .definition(ws.path(), Path::new("src/app.ts"), 1, 14, 10)
        .unwrap();
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].path, "src/app.ts");
    assert_eq!(defs[0].line, 1);
    assert_eq!(defs[0].col, 8);
    assert!(!defs[0].external);

    // 2. References (deduplicated from 3 -> 2)
    let refs = broker
        .references(ws.path(), Path::new("src/app.ts"), 1, 14, true, 10)
        .unwrap();
    assert_eq!(refs.len(), 2);

    // 3. Hover: confirms env scrubbing, applyEdit refusal, bidi stripping, and didOpen v=1
    let hover = broker
        .hover(ws.path(), Path::new("src/app.ts"), 1, 14)
        .unwrap()
        .unwrap();
    assert_eq!(hover.contents, "v=1 leaked=False edit=Falsehidden");

    // 4. Modify file on disk -> blake3 change triggers didChange v=2
    fs::write(
        &ts_file,
        "export const asyncScope = 2;\nlet y = asyncScope;\n",
    )
    .unwrap();
    let hover2 = broker
        .hover(ws.path(), Path::new("src/app.ts"), 1, 14)
        .unwrap()
        .unwrap();
    assert!(hover2.contents.starts_with("v=2 "));

    // 5. Pull diagnostics with severity filter & zero-width char stripping
    let errors = broker
        .diagnostics(ws.path(), Path::new("src/app.ts"), Some("error"), 10)
        .unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code.as_deref(), Some("TS2322"));
    assert_eq!(
        errors[0].message,
        "Type 'string' is not assignable to type 'number'"
    );

    // 6. Document symbols (hierarchical flattened)
    let syms = broker
        .symbols(ws.path(), Path::new("src/app.ts"), 10)
        .unwrap();
    assert_eq!(syms.len(), 2);
    assert_eq!(syms[0].name, "Service");
    assert_eq!(syms[1].name, "Service.asyncScope");

    // 7. Call hierarchy
    let calls = broker
        .call_hierarchy(
            ws.path(),
            Path::new("src/app.ts"),
            1,
            10,
            CallDirection::Incoming,
            10,
        )
        .unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "main");
    assert_eq!(calls[0].call_sites, vec![6]);

    // 7b. Implementations & type hierarchy (supertypes + subtypes + bidi sanitization)
    let impls = broker
        .implementations(ws.path(), Path::new("src/app.ts"), 1, 14, 10)
        .unwrap();
    assert_eq!(impls.len(), 1);
    assert_eq!(impls[0].line, 2);
    assert_eq!(impls[0].col, 1);

    let supers = broker
        .type_hierarchy(
            ws.path(),
            Path::new("src/app.ts"),
            1,
            10,
            TypeDirection::Supertypes,
            10,
        )
        .unwrap();
    assert_eq!(supers.len(), 1);
    assert_eq!(supers[0].name, "BaseService");
    assert_eq!(supers[0].kind, "interface");
    assert_eq!(supers[0].detail.as_deref(), Some("core"));

    let subs = broker
        .type_hierarchy(
            ws.path(),
            Path::new("src/app.ts"),
            1,
            10,
            TypeDirection::Subtypes,
            10,
        )
        .unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].name, "HttpService");
    assert_eq!(subs[0].line, 5);

    // 8. Rename preview (read-only), root-escape rejection, and atomic apply
    let preview = broker
        .rename(
            ws.path(),
            Path::new("src/app.ts"),
            1,
            14,
            "renamedScope",
            false,
        )
        .unwrap();
    assert!(!preview.applied);
    assert_eq!(preview.total_files, 1);
    assert_eq!(preview.total_edits, 2);
    assert!(preview.files[0].diff.contains("renamedScope"));
    assert!(fs::read_to_string(&ts_file).unwrap().contains("asyncScope"));

    let escape_err = broker
        .rename(
            ws.path(),
            Path::new("src/app.ts"),
            1,
            14,
            "escapeTest",
            true,
        )
        .unwrap_err();
    assert_eq!(escape_err.code(), "LSP_PATH_ESCAPE");

    let applied = broker
        .rename(
            ws.path(),
            Path::new("src/app.ts"),
            1,
            14,
            "renamedScope",
            true,
        )
        .unwrap();
    assert!(applied.applied);
    assert_eq!(applied.total_edits, 2);
    let updated = fs::read_to_string(&ts_file).unwrap();
    assert_eq!(
        updated,
        "export const renamedScope = 2;\nlet y = renamedScope;\n"
    );

    // 9. Hard per-request timeout on line 100 (0-indexed 99 triggers 2s sleep > 350ms timeout)
    let err = broker
        .definition(ws.path(), Path::new("src/app.ts"), 100, 1, 10)
        .unwrap_err();
    assert_eq!(err.code(), "LSP_TIMEOUT");

    std::env::remove_var("FCG_LSP_INTEGRATION_SECRET");
    broker.shutdown_all();
}

#[cfg(unix)]
#[test]
fn crash_circuit_breaker_trips_after_repeated_failures() {
    let ws = tempfile::tempdir().unwrap();
    let script_dir = tempfile::tempdir().unwrap();
    let crashing_bin = write_mock_lsp_script(script_dir.path(), "crash-lsp", "#!/bin/sh\nexit 1\n");

    let file = ws.path().join("main.rs");
    fs::write(&file, "fn main() {}\n").unwrap();

    let broker = LspBroker::new(LspBrokerConfig {
        circuit_breaker_threshold: 2,
        circuit_breaker_window: Duration::from_secs(60),
        init_timeout: Duration::from_secs(2),
        ..LspBrokerConfig::default()
    });
    broker
        .register_spec(ServerSpec {
            language: LspLanguage::Rust,
            server_name: "crash-lsp".into(),
            candidates: vec![crashing_bin.to_string_lossy().into_owned()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["Cargo.toml".into()],
            install_hint: "mock".into(),
        })
        .unwrap();

    assert!(broker.hover(ws.path(), Path::new("main.rs"), 1, 1).is_err());
    assert!(broker.hover(ws.path(), Path::new("main.rs"), 1, 1).is_err());
    let third = broker
        .hover(ws.path(), Path::new("main.rs"), 1, 1)
        .unwrap_err();
    assert_eq!(third.code(), "LSP_SERVER_UNHEALTHY");
}

#[cfg(unix)]
#[test]
fn broker_waits_for_progress_and_errors_when_still_loading() {
    let script_dir = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let file = ws.path().join("lib.rs");
    fs::write(&file, "pub fn answer() -> u32 { 42 }\n").unwrap();

    let slow_lsp = write_mock_lsp_script(
        script_dir.path(),
        "slow-progress-lsp",
        r#"#!/usr/bin/env python3
import json, sys, time

def read_msg():
    cl = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        s = line.decode("utf-8", errors="replace").strip()
        if not s:
            if cl is not None:
                break
            continue
        if s.lower().startswith("content-length:"):
            cl = int(s.split(":", 1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode("utf-8"))

def send_msg(obj):
    raw = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(raw)}\r\n\r\n".encode("ascii") + raw)
    sys.stdout.buffer.flush()

while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"serverInfo": {"name": "slow-progress-lsp", "version": "0.1.0"}, "capabilities": {"referencesProvider": True}}
        })
    elif method == "initialized":
        time.sleep(0.02)
        send_msg({
            "jsonrpc": "2.0",
            "method": "$/progress",
            "params": {"token": "idx-1", "value": {"kind": "begin", "title": "Indexing"}}
        })
    elif method == "textDocument/references":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": []})
    elif method == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": None})
    elif method == "exit":
        break
"#,
    );

    let broker = LspBroker::new(LspBrokerConfig {
        readiness_timeout: Duration::from_millis(200),
        init_timeout: Duration::from_secs(3),
        ..LspBrokerConfig::default()
    });
    broker
        .register_spec(ServerSpec {
            language: LspLanguage::Rust,
            server_name: "slow-progress-lsp".into(),
            candidates: vec![slow_lsp.to_string_lossy().into_owned()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["Cargo.toml".into()],
            install_hint: "mock".into(),
        })
        .unwrap();

    let err = broker
        .references(ws.path(), Path::new("lib.rs"), 1, 8, true, 10)
        .unwrap_err();
    assert_eq!(err.code(), "LSP_SERVER_STILL_LOADING");
    broker.shutdown_all();
}
