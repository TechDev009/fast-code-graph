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

const UTILS: &str = "local utils = {}\n\nutils.list_find = function(list)\n  return list\nend\n\nlocal shorten = function(text)\n  return text\nend\n\nfunction utils.label(text)\n  return shorten(text)\nend\n\nreturn utils\n";

#[test]
fn an_assigned_function_is_reached_through_its_module() {
    let files = [
        ("tele/utils.lua", UTILS),
        (
            "tele/other.lua",
            "local other = {}\nother.list_find = function(list)\n  return nil\nend\nreturn other\n",
        ),
        (
            "tele/app.lua",
            "local utils = require \"tele.utils\"\nlocal M = {}\nM.run = function()\n  return utils.list_find({})\nend\nreturn M\n",
        ),
    ];
    assert_eq!(
        callers(&files, "tele/utils.lua#list_find"),
        ["tele/app.lua:run"]
    );
    assert!(callers(&files, "tele/other.lua#list_find").is_empty());
}

#[test]
fn a_local_assigned_function_stays_in_its_file() {
    let files = [
        ("tele/utils.lua", UTILS),
        (
            "tele/app.lua",
            "local M = {}\nfunction M.run()\n  return shorten(\"x\")\nend\nreturn M\n",
        ),
    ];
    assert_eq!(
        callers(&files, "tele/utils.lua#shorten"),
        ["tele/utils.lua:label"]
    );
}

#[test]
fn a_function_in_a_table_field_is_not_a_symbol() {
    let files = [(
        "tele/conf.lua",
        "local M = {}\nM.opts = {\n  attach_mappings = function()\n    return true\n  end,\n}\nreturn M\n",
    )];
    assert!(callers(&files, "tele/conf.lua#attach_mappings").is_empty());
}

const PICKER: &str = "local Picker = {}\nPicker.__index = Picker\n\nfunction Picker:update_prefix(entry)\n  return entry\nend\n\nfunction Picker:add(entry)\n  self:update_prefix(entry)\nend\n\nreturn Picker\n";

#[test]
fn a_colon_call_on_self_reaches_the_method_of_its_own_table() {
    let files = [
        ("tele/pickers.lua", PICKER),
        (
            "tele/entry.lua",
            "local Entry = {}\nfunction Entry:update_prefix(entry)\n  return nil\nend\nreturn Entry\n",
        ),
    ];
    assert_eq!(
        callers(&files, "tele/pickers.lua#update_prefix"),
        ["tele/pickers.lua:add"]
    );
    assert!(callers(&files, "tele/entry.lua#update_prefix").is_empty());
}

#[test]
fn a_colon_call_on_an_unknown_object_is_a_weak_link() {
    let files = [
        ("tele/pickers.lua", PICKER),
        (
            "tele/app.lua",
            "local M = {}\nfunction M.run(current_picker)\n  return current_picker:update_prefix(1)\nend\nreturn M\n",
        ),
    ];
    assert_eq!(
        callers(&files, "tele/pickers.lua#update_prefix"),
        ["tele/app.lua:run?", "tele/pickers.lua:add"]
    );
}

#[test]
fn a_string_or_file_method_is_not_a_repository_method() {
    let files = [
        (
            "tele/log.lua",
            "local Log = {}\nfunction Log:format(text)\n  return text\nend\nfunction Log:close()\nend\nreturn Log\n",
        ),
        (
            "tele/app.lua",
            "local M = {}\nfunction M.run(name, handle)\n  handle:close()\n  return name:format(1)\nend\nreturn M\n",
        ),
    ];
    assert!(callers(&files, "tele/log.lua#format").is_empty());
    assert!(callers(&files, "tele/log.lua#close").is_empty());
}

#[test]
fn a_call_on_a_value_the_module_holds_is_not_the_modules_function() {
    let files = [
        (
            "tele/previewers.lua",
            "local previewers = {}\npreviewers.new = function(opts)\n  return opts\nend\nreturn previewers\n",
        ),
        (
            "tele/git.lua",
            "local previewers = require \"tele.previewers\"\nlocal M = {}\nfunction M.log(opts)\n  return previewers.git_diff.new(opts)\nend\nfunction M.plain(opts)\n  return previewers.new(opts)\nend\nreturn M\n",
        ),
    ];
    assert_eq!(
        callers(&files, "tele/previewers.lua#new"),
        ["tele/git.lua:plain"]
    );
}
