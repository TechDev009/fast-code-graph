//! The typecheck gate against a push-only server that can stay silent or answer late.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use fcg_lsp::{
    check_speculative_edits, LspBroker, LspBrokerConfig, LspLanguage, ServerSpec,
    SpeculativeCheckReport, VirtualEdit,
};

const PUSH_LSP: &str = include_str!("fixtures/push_lsp.py");

fn check(edits: &[(&str, &str)]) -> SpeculativeCheckReport {
    let ws = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let bin = bin_dir.path().join("push-lsp");
    fs::write(&bin, PUSH_LSP).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

    let broker = LspBroker::new(LspBrokerConfig::default());
    broker
        .register_spec(ServerSpec {
            language: LspLanguage::Rust,
            server_name: "push-lsp".into(),
            candidates: vec![bin.to_string_lossy().into_owned()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["Cargo.toml".into()],
            install_hint: "mock".into(),
        })
        .unwrap();

    let edits: Vec<VirtualEdit> = edits
        .iter()
        .map(|(name, proposed)| {
            fs::write(ws.path().join(name), "fn before() {}\n").unwrap();
            VirtualEdit {
                path: PathBuf::from(name),
                proposed_text: (*proposed).to_owned(),
            }
        })
        .collect();
    let report = check_speculative_edits(&broker, ws.path(), &edits, &[]).unwrap();
    broker.shutdown_all();
    report
}

#[test]
fn an_empty_publish_for_the_new_version_clears_the_gate() {
    let report = check(&[("a.rs", "fn after() {}\n")]);
    assert!(report.passed, "{report:?}");
    assert!(report.unanalyzed_edits.is_empty());
}

#[test]
fn a_silent_server_does_not_clear_the_gate() {
    let report = check(&[("a.rs", "// SILENT\n")]);
    assert!(!report.passed, "{report:?}");
    assert_eq!(report.unanalyzed_edits, ["a.rs"]);
}

#[test]
fn a_publish_for_an_older_version_does_not_clear_the_gate() {
    let report = check(&[("a.rs", "// STALE\n")]);
    assert!(!report.passed, "{report:?}");
    assert_eq!(report.unanalyzed_edits, ["a.rs"]);
}

#[test]
fn one_silent_file_fails_a_two_file_edit() {
    let report = check(&[("a.rs", "fn after() {}\n"), ("b.rs", "// SILENT\n")]);
    assert!(!report.passed, "{report:?}");
    assert_eq!(report.unanalyzed_edits, ["b.rs"]);
}
