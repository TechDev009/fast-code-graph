use fcg_core::Engine;
use tempfile::TempDir;

/// Braces split across `#ifdef` make the C++ grammar wrap a whole header in one error node. The
/// C reading then had fewer unread bytes and won, losing every template.
#[test]
fn a_cpp_header_with_one_large_error_is_still_read_as_cpp() {
    let dir = TempDir::new().expect("tempdir");
    let header = "#ifndef KIT_H_\n#define KIT_H_\nKIT_BEGIN_NAMESPACE\nnamespace detail {\ntemplate <typename T> constexpr auto widest() -> T {\n  return 0;\n}\n#ifdef KIT_A\ninline void a() {\n#else\ninline void b() {\n#endif\n}\n}\nKIT_END_NAMESPACE\n#endif\n";
    std::fs::write(dir.path().join("kit.h"), header).expect("write");
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let entries = engine.outline(&["kit.h".to_owned()], 3).expect("outline");

    let outline = format!("{entries:?}");
    assert!(outline.contains("widest"), "{outline}");
}

#[test]
fn an_attribute_after_an_export_macro_keeps_the_class() {
    let dir = TempDir::new().expect("tempdir");
    let header = "namespace kit {\nclass KIT_API_ [[nodiscard]] Result {\n public:\n  int code_value() const { return 1; }\n};\n}\n";
    std::fs::write(dir.path().join("kit.h"), header).expect("write");
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let entries = engine.outline(&["kit.h".to_owned()], 3).expect("outline");

    let outline = format!("{entries:?}");
    assert!(outline.contains("Result"), "{outline}");
}

#[test]
fn attribute_macros_ahead_of_a_return_type_keep_the_function() {
    let dir = TempDir::new().expect("tempdir");
    let header = "#include <string>\nnamespace kit {\nclass App {\n public:\n  KIT_NODISCARD const std::string &get_names() const { return n_; }\n  std::string n_;\n};\nKIT_NODISCARD KIT_INLINE std::size_t close_sequence(int a) { return a; }\n}\n";
    std::fs::write(dir.path().join("kit.hpp"), header).expect("write");
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let entries = engine.outline(&["kit.hpp".to_owned()], 3).expect("outline");

    let outline = format!("{entries:?}");
    assert!(outline.contains("get_names"), "{outline}");
    assert!(outline.contains("close_sequence"), "{outline}");
}

#[test]
fn macros_around_a_namespace_and_after_a_type_keep_the_functions() {
    let dir = TempDir::new().expect("tempdir");
    let header = "KIT_NAMESPACE_BEGIN\nnamespace level {\nKIT_INLINE const char *to_short(int l) { return 0; }\nvoid KIT_INLINE post_flush(int a) {}\n}\nKIT_NAMESPACE_END\n";
    let user = "#include \"kit.hpp\"\nvoid run() { kit::level::to_short(1); }\n";
    std::fs::write(dir.path().join("kit.hpp"), header).expect("write");
    std::fs::write(dir.path().join("use.cpp"), user).expect("write");
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");

    let entries = engine.outline(&["kit.hpp".to_owned()], 3).expect("outline");

    let outline = format!("{entries:?}");
    assert!(outline.contains("to_short"), "{outline}");
    assert!(outline.contains("post_flush"), "{outline}");
}
