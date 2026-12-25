use std::fs;

use fcg_core::extract::extract_file;
use fcg_core::graph::ImpactDirection;
use fcg_core::ir::{Lang, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};
use fcg_core::Engine;
use tempfile::TempDir;

#[test]
fn extracts_blood_symbols_methods_services_layers_and_tests() {
    let src = br#"
namespace thorn;

pub enum Fault { Other, Usage }

pub struct Engine {
    priv retries: u64 = 3
}

pub service Events {
    fn emit(msg: str);
}

pub layer Silent: Events {
    fn emit(msg: str) { () }
}

pub fn version() -> str { "0.1.0" }

pub fn Engine.plan(engine: Engine, name: str) -> Fault {
    Events.emit(name)
    .Other
}

priv fn helper() -> u64 { 42 }

test "plans work" {
    let e = Engine { retries: 1 }
    let _ = e.plan("demo")
}
"#;
    let pf = extract_file("src/api.blood", src, true);
    assert_eq!(pf.lang, Lang::Blood);

    let sym = |name: &str| pf.symbols.iter().find(|s| s.name == name);

    let ns = sym("thorn").expect("namespace symbol");
    assert_eq!(ns.kind, SymbolKind::Module);

    let fault = sym("Fault").expect("enum Fault");
    assert_eq!(fault.kind, SymbolKind::Enum);
    assert_ne!(fault.flags & SYM_FLAG_EXPORTED, 0);

    let engine = sym("Engine").expect("struct Engine");
    assert_eq!(engine.kind, SymbolKind::Struct);

    let events = sym("Events").expect("service Events");
    assert_eq!(events.kind, SymbolKind::Interface);

    let silent = sym("Silent").expect("layer Silent");
    assert_eq!(silent.kind, SymbolKind::Struct);

    let plan = sym("plan").expect("dotted method Engine.plan");
    assert_eq!(plan.kind, SymbolKind::Method);
    assert_eq!(plan.parent.as_deref(), Some("Engine"));
    assert_ne!(plan.flags & SYM_FLAG_EXPORTED, 0);

    let helper = sym("helper").expect("priv fn helper");
    assert_eq!(helper.kind, SymbolKind::Function);
    assert_eq!(helper.flags & SYM_FLAG_EXPORTED, 0);

    let test_sym = sym("plans work").expect("test block");
    assert_eq!(test_sym.kind, SymbolKind::Function);
    assert_ne!(test_sym.flags & SYM_FLAG_IS_TEST, 0);

    // `let e = Engine { ... }; e.plan(...)` resolves receiver `e` -> `Engine`.
    assert!(
        pf.calls
            .iter()
            .any(|c| c.callee == "plan" && c.receiver.as_deref() == Some("Engine")),
        "expected Engine.plan call, got: {:?}",
        pf.calls
    );
    // `layer Silent: Events` records implements relation.
    assert!(
        pf.type_refs
            .iter()
            .any(|r| r.target_name == "Events" && r.is_implements),
        "expected Silent implements Events, got: {:?}",
        pf.type_refs
    );
}

#[test]
fn links_blood_cross_package_namespace_and_typed_method_calls() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("cli")).unwrap();

    let api = br#"
namespace thorn;

pub struct Engine { name: str }

pub fn open(name: str) -> Engine { Engine { name } }
pub fn version() -> str { "1.0.0" }
pub fn Engine.plan(engine: Engine, target: str) -> str { target }
"#;
    let cli = br#"
namespace thorn_cli;

fn main() -> u8 {
    let v = thorn.version()
    let eng = thorn.open(v)
    let _ = eng.plan("all")
    0u8
}
"#;
    fs::write(root.join("src/api.blood"), api).unwrap();
    fs::write(root.join("cli/main.blood"), cli).unwrap();

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let (ver_callers, _) = engine
        .impact("version", ImpactDirection::Callers, 1, false)
        .expect("impact version");
    assert!(
        ver_callers
            .iter()
            .any(|h| h.file_path == "cli/main.blood" && h.symbol == "main"),
        "expected cli/main.blood::main to call thorn.version(), got: {ver_callers:?}"
    );

    let (plan_callers, _) = engine
        .impact("src/api.blood#plan", ImpactDirection::Callers, 1, false)
        .expect("impact plan");
    assert!(
        plan_callers
            .iter()
            .any(|h| h.file_path == "cli/main.blood" && h.symbol == "main"),
        "expected cli/main.blood::main to call eng.plan(), got: {plan_callers:?}"
    );
}

#[test]
fn links_blood_same_namespace_cross_folder_and_nested_static_calls() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("core")).unwrap();
    fs::create_dir_all(root.join("session")).unwrap();
    fs::create_dir_all(root.join("tls")).unwrap();

    fs::write(
        root.join("core/util.blood"),
        br#"
namespace btorrent

pub fn normalize_cert(raw: str) -> str { raw }
priv fn secret_helper() -> u64 { 1 }
"#,
    )
    .unwrap();
    fs::write(
        root.join("tls/club.blood"),
        br#"
namespace btorrent.tls

pub struct Club { name: str }

pub fn Club.new(cert: str) -> Club { Club { name: cert } }
"#,
    )
    .unwrap();
    fs::write(
        root.join("session/ssl.blood"),
        br#"
namespace btorrent

pub fn setup_tls(raw: str) {
    let cert = normalize_cert(raw)
    let _ = btorrent.tls.Club.new(cert)
    let _ = secret_helper()
}
"#,
    )
    .unwrap();

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let (norm_callers, _) = engine
        .impact(
            "core/util.blood#normalize_cert",
            ImpactDirection::Callers,
            1,
            false,
        )
        .expect("impact normalize_cert");
    assert!(
        norm_callers
            .iter()
            .any(|h| h.file_path == "session/ssl.blood"
                && h.symbol == "setup_tls"
                && h.score >= 0.60),
        "expected firm cross-folder same-namespace caller, got: {norm_callers:?}"
    );

    let (club_callers, _) = engine
        .impact("tls/club.blood#new", ImpactDirection::Callers, 1, false)
        .expect("impact Club.new");
    assert!(
        club_callers
            .iter()
            .any(|h| h.file_path == "session/ssl.blood"
                && h.symbol == "setup_tls"
                && h.score >= 0.60),
        "expected firm nested-namespace Club.new caller, got: {club_callers:?}"
    );

    let (priv_callers, _) = engine
        .impact(
            "core/util.blood#secret_helper",
            ImpactDirection::Callers,
            1,
            false,
        )
        .expect("impact secret_helper");
    assert!(
        priv_callers.is_empty(),
        "priv fn should not link across files, got: {priv_callers:?}"
    );
}
