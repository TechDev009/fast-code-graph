use crate::extract::rust::extract_rust;
use crate::ir::ParsedFile;

fn calls(parsed: &ParsedFile) -> Vec<(Option<&str>, &str)> {
    parsed
        .calls
        .iter()
        .map(|c| (c.receiver.as_deref(), c.callee.as_str()))
        .collect()
}

#[test]
fn items_inside_wrapper_macros_are_extracted_at_their_own_lines() {
    let parsed = extract_rust(
        b"cfg_sync! {\n    mod semaphore;\n    pub use semaphore::Semaphore;\n    cfg_rt! {\n        pub fn spawn() {}\n    }\n}\n",
    );
    let spawn = parsed.symbols.iter().find(|s| s.name == "spawn").unwrap();
    assert_eq!(spawn.line_start, 5);
    assert!(parsed
        .imports
        .iter()
        .any(|i| i.specifier == "mod::semaphore"));
    assert!(parsed.reexports.iter().any(|r| r.specifier == "semaphore"));
}

#[test]
fn macros_that_are_not_item_lists_are_left_alone() {
    let parsed = extract_rust(
        b"lazy_static! {\n    static ref A: u32 = make();\n}\nfn f() { quote! { fn g() {} }; }\n",
    );
    assert!(!parsed.symbols.iter().any(|s| s.name == "g"));
}

#[test]
fn calls_in_macro_arguments_are_recorded_with_their_receivers() {
    let parsed = extract_rust(
        b"fn f(buf: Buf) {\n    assert!(!buf.has_remaining() && ready());\n    check!(Fd<Inner<T>>::ready_mut::<u8>(_, _), coop::budget(), a.b().tail());\n}\n",
    );
    let found = calls(&parsed);
    for expected in [
        (Some("Buf"), "has_remaining"),
        (None, "ready"),
        (Some("Fd"), "ready_mut"),
        (Some("coop"), "budget"),
        (Some("<expr>"), "tail"),
    ] {
        assert!(
            found.contains(&expected),
            "{expected:?} missing from {found:?}"
        );
    }
}

#[test]
fn a_chained_method_call_stays_a_member_call() {
    let parsed = extract_rust(b"fn f(s: S) { s.dup().go(); self.inner.run(); }");
    let found = calls(&parsed);
    assert!(found.contains(&(Some("<expr>"), "go")), "{found:?}");
    assert!(found.contains(&(Some("inner"), "run")), "{found:?}");
}
