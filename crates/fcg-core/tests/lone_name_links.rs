use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

/// `caller_file:caller` for every caller of `target`, weak matches marked `?`.
fn callers(files: &[(&str, &str)], target: &str) -> Vec<String> {
    let dir = TempDir::new().expect("tempdir");
    for (name, source) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");
    let (hits, _) = engine
        .impact(target, ImpactDirection::Callers, 1, true)
        .expect("impact");
    let mut found: Vec<String> = hits
        .iter()
        .filter(|h| h.edge_kind != "IMPORTS")
        .map(|h| {
            let weak = if h.score <= 0.35 { "?" } else { "" };
            format!("{}:{}{weak}", h.file_path, h.symbol)
        })
        .collect();
    found.sort();
    found
}

#[test]
fn a_lua_method_of_a_lone_name_is_a_weak_match() {
    let files = [
        (
            "ui/list.lua",
            "local M = {}\nfunction M:set_target(c) end\nfunction M:refresh() end\nreturn M\n",
        ),
        (
            "actions/run.lua",
            "local M = {}\nfunction M.act(picker)\n  picker.list:set_target()\n  picker.list:refresh()\nend\nreturn M\n",
        ),
    ];
    assert_eq!(
        callers(&files, "ui/list.lua#set_target"),
        ["actions/run.lua:act?"]
    );
    // One word names too many things to guess at.
    assert_eq!(callers(&files, "ui/list.lua#refresh"), [""; 0]);
}

#[test]
fn a_ruby_method_on_an_untyped_value_is_a_weak_match() {
    let files = [
        (
            "lib/helpers.rb",
            "module Helpers\n  def after_sign_in_path(scope)\n    scope\n  end\nend\n",
        ),
        (
            "app/controllers/sessions.rb",
            "class Sessions < Base\n  def create(flow)\n    flow.after_sign_in_path(1)\n  end\nend\n",
        ),
        (
            "config/setup.rb",
            "def configure(warden)\n  warden.after_sign_in_path = 1\n  Devise.after_sign_in_path\n  after_sign_in_path(2)\nend\n",
        ),
    ];
    assert_eq!(
        callers(&files, "lib/helpers.rb#after_sign_in_path"),
        ["app/controllers/sessions.rb:create?"]
    );
}

#[test]
fn a_cpp_call_through_a_member_is_a_weak_match_only_while_the_name_is_lone() {
    let one = [
        (
            "re/filtered.h",
            "class Filtered {\n public:\n  int FirstMatch(int x) { return x; }\n};\n",
        ),
        (
            "test/use.cc",
            "int check(Holder v) {\n  return v.inner.FirstMatch(1);\n}\n",
        ),
    ];
    assert_eq!(
        callers(&one, "re/filtered.h#FirstMatch"),
        ["test/use.cc:check?"]
    );
    let two = [
        one[0],
        one[1],
        (
            "re/other.h",
            "class Other {\n public:\n  int FirstMatch(int x) { return x; }\n};\n",
        ),
    ];
    assert_eq!(callers(&two, "re/filtered.h#FirstMatch"), [""; 0]);
}

#[test]
fn a_receiver_named_after_its_class_is_a_weak_match_for_its_methods() {
    let files = [
        (
            "src/map.js",
            "export class Map {\n  translate(text) {\n    return text\n  }\n}\n",
        ),
        (
            "src/layer.js",
            "export class Layer {\n  setContent() {\n    return 1\n  }\n}\nexport class Popup extends Layer {}\n",
        ),
        (
            "ui/control.js",
            "export function title(control, popup) {\n  popup.setContent()\n  return control._map.translate('a')\n}\n",
        ),
        (
            "ui/stray.js",
            "export function stray(thing) {\n  thing.setContent()\n  return thing.translate('a')\n}\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/map.js#translate"),
        ["ui/control.js:title?"]
    );
    assert_eq!(
        callers(&files, "src/layer.js#setContent"),
        ["ui/control.js:title?"]
    );
}
