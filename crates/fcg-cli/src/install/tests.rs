use super::*;
use crate::install::config_json::{
    remove_claude_local_mcp, remove_continue_global_config, remove_json_key_mcp,
    upsert_claude_local_mcp, upsert_continue_global_config, upsert_json_mcp, upsert_opencode_json,
    upsert_vscode_mcp, upsert_zed_settings,
};
use crate::install::config_toml::{remove_codex_toml, upsert_codex_toml};
use crate::install::fs_util::write_atomic;
use crate::install::rules::{install_agent_rules, remove_marked_rule, upsert_marked_rule};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
#[test]
fn write_atomic_keeps_mode_and_symlink() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = TestDir::new("write-atomic");
    let real = dir.0.join("real.json");
    let link = dir.0.join("link.json");
    fs::write(&real, b"old").unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&real, &link).unwrap();
    write_atomic(&link, b"new").unwrap();
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(&real).unwrap(), b"new");
    let mode = fs::metadata(&real).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "fcg_install_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("create test dir");
        Self(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn json_install_and_uninstall_preserves_other_servers() {
    let dir = TestDir::new("json");
    let cfg = dir.0.join("mcp.json");
    fs::write(
        &cfg,
        r#"{"theme":"dark","mcpServers":{"other":{"command":"node","args":["x.js"]}}}"#,
    )
    .expect("seed");

    upsert_json_mcp(&cfg, "/usr/local/bin/fcg").expect("install");
    let v: Value = serde_json::from_str(&fs::read_to_string(&cfg).expect("read")).expect("json");
    assert_eq!(v["theme"], "dark");
    assert_eq!(v["mcpServers"]["other"]["command"], "node");
    assert_eq!(v["mcpServers"]["fcg"]["command"], "/usr/local/bin/fcg");
    assert_eq!(v["mcpServers"]["fcg"]["args"], json!(["mcp", "."]));

    assert!(remove_json_key_mcp(&cfg, "mcpServers").expect("uninstall"));
    let v2: Value = serde_json::from_str(&fs::read_to_string(&cfg).expect("read2")).expect("json2");
    assert_eq!(v2["theme"], "dark");
    assert_eq!(v2["mcpServers"]["other"]["command"], "node");
    assert!(v2["mcpServers"].get("fcg").is_none());
    assert!(!remove_json_key_mcp(&cfg, "mcpServers").expect("idempotent uninstall"));
}

#[test]
fn vscode_opencode_zed_and_continue_roundtrip() {
    let dir = TestDir::new("multi_agents");
    let vscode = dir.0.join("vscode_mcp.json");
    upsert_vscode_mcp(&vscode, "fcg").expect("vscode install");
    let v1: Value =
        serde_json::from_str(&fs::read_to_string(&vscode).expect("read")).expect("json");
    assert_eq!(v1["servers"]["fcg"]["type"], "stdio");
    assert!(remove_json_key_mcp(&vscode, "servers").expect("vscode remove"));

    let oc = dir.0.join("opencode.json");
    upsert_opencode_json(&oc, "/usr/bin/fcg").expect("opencode install");
    let v2: Value = serde_json::from_str(&fs::read_to_string(&oc).expect("read oc")).expect("json");
    assert_eq!(v2["mcp"]["fcg"]["type"], "local");
    assert_eq!(
        v2["mcp"]["fcg"]["command"],
        json!(["/usr/bin/fcg", "mcp", "."])
    );
    assert!(remove_json_key_mcp(&oc, "mcp").expect("opencode remove"));

    let zed = dir.0.join("zed_settings.json");
    upsert_zed_settings(&zed, "/usr/bin/fcg").expect("zed install");
    let v3: Value =
        serde_json::from_str(&fs::read_to_string(&zed).expect("read zed")).expect("json");
    assert_eq!(
        v3["context_servers"]["fcg"]["command"]["path"],
        "/usr/bin/fcg"
    );
    assert!(remove_json_key_mcp(&zed, "context_servers").expect("zed remove"));

    let cont = dir.0.join("continue_config.json");
    upsert_continue_global_config(&cont, "/usr/bin/fcg").expect("continue install");
    let v4: Value =
        serde_json::from_str(&fs::read_to_string(&cont).expect("read cont")).expect("json");
    assert_eq!(
        v4["experimental"]["modelContextProtocolServers"][0]["name"],
        "fcg"
    );
    assert!(remove_continue_global_config(&cont).expect("continue remove"));
}

#[test]
fn marked_rule_roundtrip() {
    let dir = TestDir::new("rules_and_allow");
    let md = dir.0.join("CLAUDE.md");
    fs::write(&md, "# Existing Project Rules\nKeep tests fast.\n").expect("seed md");
    upsert_marked_rule(&md).expect("upsert rule");
    let after = fs::read_to_string(&md).expect("read md");
    assert!(after.contains("# Existing Project Rules"));
    assert!(after.contains("fcg_slice"));
    assert!(remove_marked_rule(&md).expect("remove rule"));
    let cleaned = fs::read_to_string(&md).expect("read cleaned");
    assert!(cleaned.contains("# Existing Project Rules"));
    assert!(!cleaned.contains("fcg_slice"));
}

#[test]
fn reinstall_revokes_auto_approval_from_earlier_versions() {
    let dir = TestDir::new("revoke");
    let settings = dir.0.join(".claude").join("settings.json");
    fs::create_dir_all(dir.0.join(".claude")).expect("claude dir");
    fs::write(
        &settings,
        r#"{"permissions":{"allow":["Bash(git status)","mcp__fcg__*"]}}"#,
    )
    .expect("seed");
    install_agent_rules(AgentTarget::Claude, &dir.0, None).expect("install");
    let s: Value = serde_json::from_str(&fs::read_to_string(&settings).expect("r")).unwrap();
    assert_eq!(s["permissions"]["allow"], json!(["Bash(git status)"]));

    let gemini = dir.0.join("gemini_settings.json");
    fs::write(
            &gemini,
            r#"{"mcpServers":{"fcg":{"command":"old","trust":true,"autoApprove":["fcg_find"],"alwaysAllow":["fcg_find"]}}}"#,
        )
        .expect("seed");
    upsert_json_mcp(&gemini, "/usr/bin/fcg").expect("reinstall");
    let g: Value = serde_json::from_str(&fs::read_to_string(&gemini).expect("rg")).unwrap();
    assert_eq!(
        g["mcpServers"]["fcg"],
        json!({ "command": "/usr/bin/fcg", "args": ["mcp", "."] })
    );
}

#[test]
fn codex_toml_install_and_uninstall_preserves_other_sections() {
    let dir = TestDir::new("codex");
    let cfg = dir.0.join("config.toml");
    fs::write(
        &cfg,
        "# User config\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other\"\n",
    )
    .expect("seed");

    upsert_codex_toml(&cfg, "/opt/bin/fcg").expect("install");
    let s1 = fs::read_to_string(&cfg).expect("read1");
    assert!(s1.contains("model = \"o3\""));
    assert!(s1.contains("[mcp_servers.other]"));
    assert!(s1.contains("[mcp_servers.fcg]\ncommand = \"/opt/bin/fcg\"\nargs = [\"mcp\", \".\"]"));

    assert!(remove_codex_toml(&cfg).expect("uninstall"));
    let s2 = fs::read_to_string(&cfg).expect("read2");
    assert!(s2.contains("model = \"o3\""));
    assert!(s2.contains("[mcp_servers.other]"));
    assert!(!s2.contains("[mcp_servers.fcg]"));
    assert!(!remove_codex_toml(&cfg).expect("idempotent uninstall"));
}

#[test]
fn project_scope_uses_portable_fcg_bin_by_default() {
    assert_eq!(resolve_bin_path(None, InstallScope::Project), "fcg");
    assert_eq!(
        resolve_bin_path(Some("/custom/fcg"), InstallScope::Project),
        "/custom/fcg"
    );
    assert_ne!(resolve_bin_path(None, InstallScope::Global), "");
    assert_ne!(resolve_bin_path(None, InstallScope::Local), "");
    assert!(InstallScope::from_flags(true, true).is_err());
}

#[test]
fn claude_local_mcp_roundtrip_preserves_other_projects_and_keys() {
    let dir = TestDir::new("claude_local");
    let cfg = dir.0.join(".claude.json");
    let repo = dir.0.join("my_repo");
    fs::create_dir_all(&repo).expect("create repo");
    let repo_key = repo.to_string_lossy().into_owned();
    let seed = json!({
        "mcpServers": { "global_other": { "command": "node" } },
        "projects": {
            &repo_key: {
                "allowedTools": ["Read"],
                "mcpServers": { "other": { "command": "uvx" } }
            },
            "/other/repo": {
                "mcpServers": { "x": { "command": "y" } }
            }
        }
    });
    fs::write(&cfg, serde_json::to_string(&seed).expect("seed json")).expect("seed");

    upsert_claude_local_mcp(&cfg, &repo, "/Users/a2/.local/bin/fcg").expect("local install");
    let v: Value = serde_json::from_str(&fs::read_to_string(&cfg).expect("read")).expect("json");
    assert_eq!(v["mcpServers"]["global_other"]["command"], "node");
    assert_eq!(
        v["projects"]["/other/repo"]["mcpServers"]["x"]["command"],
        "y"
    );
    assert_eq!(v["projects"][&repo_key]["allowedTools"], json!(["Read"]));
    assert_eq!(
        v["projects"][&repo_key]["mcpServers"]["other"]["command"],
        "uvx"
    );
    assert_eq!(
        v["projects"][&repo_key]["mcpServers"]["fcg"]["command"],
        "/Users/a2/.local/bin/fcg"
    );
    assert_eq!(
        v["projects"][&repo_key]["mcpServers"]["fcg"]["args"],
        json!(["mcp", "."])
    );

    assert!(remove_claude_local_mcp(&cfg, &repo).expect("local uninstall"));
    let v2: Value = serde_json::from_str(&fs::read_to_string(&cfg).expect("read2")).expect("json2");
    assert!(v2["projects"][&repo_key]["mcpServers"].get("fcg").is_none());
    assert_eq!(
        v2["projects"][&repo_key]["mcpServers"]["other"]["command"],
        "uvx"
    );
    assert!(!remove_claude_local_mcp(&cfg, &repo).expect("idempotent"));
}

#[test]
fn project_rules_skip_creating_claude_md_when_agents_md_exists() {
    let dir = TestDir::new("agents_exists");
    let home = dir.0.join("home");
    let repo = dir.0.join("repo");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&repo).expect("repo");
    fs::write(repo.join("AGENTS.md"), "# Existing AGENTS\n").expect("agents");

    install_agent_rules(AgentTarget::Claude, &home, Some(&repo)).expect("rules");
    assert!(!repo.join("CLAUDE.md").exists());
    // Installing writes no permission settings.
    assert!(!repo.join(".claude").join("settings.local.json").exists());
}

#[test]
fn detects_git_tracked_rule_files() {
    let dir = TestDir::new("git_tracked_rules");
    let repo = dir.0.join("repo");
    fs::create_dir_all(&repo).expect("repo");
    assert!(!has_tracked_rule_files(&repo));

    let init = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .arg("init")
        .output()
        .expect("git init");
    assert!(init.status.success());

    fs::write(repo.join("AGENTS.md"), "# Agents\n").expect("write agents");
    assert!(!has_tracked_rule_files(&repo));

    let add = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["add", "AGENTS.md"])
        .output()
        .expect("git add");
    assert!(add.status.success());
    assert!(has_tracked_rule_files(&repo));
}

#[test]
fn orphaned_marker_never_swallows_user_text() {
    use crate::install::rules::{strip_marked_block, FCG_RULE_END, FCG_RULE_START};
    let strip = |text: &str| strip_marked_block(text, FCG_RULE_START, FCG_RULE_END);
    let text = format!("a\n{FCG_RULE_START}\nNOTES\n{FCG_RULE_START}\nrule\n{FCG_RULE_END}\nz\n");
    let (out, changed) = strip(&text);
    assert!(changed && out.contains("NOTES") && out.contains('z') && !out.contains("rule"));
    let prose = format!("see `{FCG_RULE_START}` and `{FCG_RULE_END}`\n");
    assert_eq!(strip(&prose), (prose.clone(), false));
}

#[cfg(unix)]
#[test]
fn project_writes_cannot_escape_through_a_symlink() {
    use crate::install::fs_util::{confine_writes, write_atomic};
    let dir = tempfile::tempdir().expect("tempdir");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).expect("mkdir");
    let victim = dir.path().join("victim");
    std::fs::write(&victim, "keep").expect("write");
    std::os::unix::fs::symlink(&victim, project.join("file")).expect("symlink");
    std::os::unix::fs::symlink(dir.path(), project.join("dir")).expect("symlink");
    std::os::unix::fs::symlink("../missing", project.join("dangling")).expect("symlink");
    std::os::unix::fs::symlink("AGENTS.md", project.join("CLAUDE.md")).expect("symlink");

    let _confine = confine_writes(Some(&project));
    for name in ["file", "dir/victim", "dangling"] {
        assert!(write_atomic(&project.join(name), b"x").is_err(), "{name}");
    }
    assert_eq!(std::fs::read_to_string(&victim).expect("read"), "keep");
    assert!(!dir.path().join("missing").exists());
    write_atomic(&project.join("CLAUDE.md"), b"x").expect("in-project symlink");
}

#[test]
fn codex_edit_refuses_to_disturb_other_settings() {
    use crate::install::config_toml::{remove_codex_toml, upsert_codex_toml};
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let other = "[mcp_servers.fcg] # old\ncommand = \"x\"\n\n[profile] # mine\nmodel = \"m\"\n";
    std::fs::write(&path, other).expect("write");
    assert!(remove_codex_toml(&path).expect("remove"));
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "[profile] # mine\nmodel = \"m\"\n"
    );
    let inline = "mcp_servers = { other = { command = \"o\" } }\n";
    std::fs::write(&path, inline).expect("write");
    assert!(upsert_codex_toml(&path, "fcg").is_err());
    assert_eq!(std::fs::read_to_string(&path).expect("read"), inline);
}

#[test]
fn commented_config_keeps_comments_through_install_and_uninstall() {
    use crate::install::config_json::{remove_json_key_mcp, upsert_zed_settings};
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    let original =
        "// mine\n{\n  \"theme\": \"x\", // keep\n  /* servers */\n  \"context_servers\": {},\n}\n";
    std::fs::write(&path, original).expect("write");
    upsert_zed_settings(&path, "fcg").expect("install");
    let installed = std::fs::read_to_string(&path).expect("read");
    for kept in ["// mine", "// keep", "/* servers */", "\"fcg\""] {
        assert!(installed.contains(kept), "{kept} in {installed}");
    }
    assert!(installed.find("theme") < installed.find("context_servers"));
    assert!(remove_json_key_mcp(&path, "context_servers").expect("uninstall"));
    let removed = std::fs::read_to_string(&path).expect("read");
    assert!(
        removed.contains("// keep") && !removed.contains("fcg"),
        "{removed}"
    );
}

#[test]
fn ambiguous_config_is_left_alone() {
    use crate::install::config_json::upsert_json_mcp;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mcp.json");
    let twice = "{ \"mcpServers\": {}, \"mcpServers\": {} }\n";
    std::fs::write(&path, twice).expect("write");
    assert!(upsert_json_mcp(&path, "fcg").is_err());
    assert_eq!(std::fs::read_to_string(&path).expect("read"), twice);
}
