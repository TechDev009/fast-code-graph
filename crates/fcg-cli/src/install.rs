use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fcg_core::FcgError;
use serde_json::{json, Map, Value};

const FCG_RULE_START: &str = "<!-- fcg:start -->";
const FCG_RULE_END: &str = "<!-- fcg:end -->";
const FCG_AGENT_RULE: &str = "\
<!-- fcg:start -->
## Code Navigation (`fcg` MCP)
- Use `fcg_find`, `fcg_impact`, `fcg_outline`, and `fcg_slice` before `grep`/`find` or full-file reads.
- Use `fcg_impact` before refactoring or deleting symbols to trace callers, callees, HTTP routes, and Tauri IPC edges.
- Call `fcg_slice` with `SymbolName`, `path#SymbolName`, or `path:start-end` instead of reading whole files.
<!-- fcg:end -->";

const FCG_CURSOR_MDC: &str = "\
---
description: Prefer fast-code-graph (fcg) MCP tools for codebase discovery, impact analysis, and targeted reading
alwaysApply: true
---
Use `fcg_find`, `fcg_impact`, `fcg_outline`, and `fcg_slice` before grep/find or full-file reads.
Call `fcg_slice` with `SymbolName`, `path#SymbolName`, or `path:start-end` instead of reading entire files.
";

const FCG_TOOL_NAMES: &[&str] = &[
    "fcg_find",
    "fcg_outline",
    "fcg_impact",
    "fcg_slice",
    "fcg_status",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTarget {
    Claude,
    ClaudeDesktop,
    Cursor,
    Windsurf,
    Gemini,
    Codex,
    Copilot,
    Opencode,
    Zed,
    Cline,
    Roo,
    Continue,
    Kiro,
    Amp,
}

const ALL_TARGETS: &[AgentTarget] = &[
    AgentTarget::Claude,
    AgentTarget::ClaudeDesktop,
    AgentTarget::Cursor,
    AgentTarget::Windsurf,
    AgentTarget::Gemini,
    AgentTarget::Codex,
    AgentTarget::Copilot,
    AgentTarget::Opencode,
    AgentTarget::Zed,
    AgentTarget::Cline,
    AgentTarget::Roo,
    AgentTarget::Continue,
    AgentTarget::Kiro,
    AgentTarget::Amp,
];

impl AgentTarget {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::ClaudeDesktop => "claude-desktop",
            Self::Cursor => "cursor",
            Self::Windsurf => "windsurf",
            Self::Gemini => "gemini",
            Self::Codex => "codex",
            Self::Copilot => "copilot",
            Self::Opencode => "opencode",
            Self::Zed => "zed",
            Self::Cline => "cline",
            Self::Roo => "roo",
            Self::Continue => "continue",
            Self::Kiro => "kiro",
            Self::Amp => "amp",
        }
    }

    fn parse(raw: &str) -> Result<Vec<Self>, FcgError> {
        match raw.to_ascii_lowercase().as_str() {
            "all" => Ok(ALL_TARGETS.to_vec()),
            "claude" | "claude-code" => Ok(vec![Self::Claude]),
            "claude-desktop" => Ok(vec![Self::ClaudeDesktop]),
            "cursor" => Ok(vec![Self::Cursor]),
            "windsurf" => Ok(vec![Self::Windsurf]),
            "gemini" | "gemini-cli" => Ok(vec![Self::Gemini]),
            "codex" | "codex-cli" => Ok(vec![Self::Codex]),
            "copilot" | "vscode" | "github-copilot" => Ok(vec![Self::Copilot]),
            "opencode" => Ok(vec![Self::Opencode]),
            "zed" => Ok(vec![Self::Zed]),
            "cline" => Ok(vec![Self::Cline]),
            "roo" | "roo-code" | "roocode" => Ok(vec![Self::Roo]),
            "continue" | "continue-dev" => Ok(vec![Self::Continue]),
            "kiro" => Ok(vec![Self::Kiro]),
            "amp" => Ok(vec![Self::Amp]),
            other => Err(FcgError::InvalidInput(format!(
                "unknown target '{other}' (expected auto|all|claude|claude-desktop|cursor|windsurf|gemini|codex|copilot|opencode|zed|cline|roo|continue|kiro|amp)"
            ))),
        }
    }

    fn config_path(self, home: &Path, project_root: Option<&Path>) -> Option<PathBuf> {
        if let Some(root) = project_root {
            return match self {
                Self::Claude => Some(root.join(".mcp.json")),
                Self::Cursor => Some(root.join(".cursor").join("mcp.json")),
                Self::Gemini => Some(root.join(".gemini").join("settings.json")),
                Self::Copilot => Some(root.join(".vscode").join("mcp.json")),
                Self::Opencode => Some(root.join("opencode.json")),
                Self::Kiro => Some(root.join(".kiro").join("settings").join("mcp.json")),
                Self::Continue => Some(root.join(".continue").join("mcpServers").join("fcg.json")),
                Self::ClaudeDesktop
                | Self::Windsurf
                | Self::Codex
                | Self::Zed
                | Self::Cline
                | Self::Roo
                | Self::Amp => None,
            };
        }
        Some(match self {
            Self::Claude => home.join(".claude.json"),
            Self::ClaudeDesktop => app_support_dir(home)
                .join("Claude")
                .join("claude_desktop_config.json"),
            Self::Cursor => home.join(".cursor").join("mcp.json"),
            Self::Windsurf => home
                .join(".codeium")
                .join("windsurf")
                .join("mcp_config.json"),
            Self::Gemini => home.join(".gemini").join("settings.json"),
            Self::Codex => home.join(".codex").join("config.toml"),
            Self::Copilot => home.join(".copilot").join("mcp-config.json"),
            Self::Opencode => home.join(".config").join("opencode").join("opencode.json"),
            Self::Zed => zed_config_dir(home).join("settings.json"),
            Self::Cline => vscode_global_storage_dir(home)
                .join("saoudrizwan.claude-dev")
                .join("settings")
                .join("cline_mcp_settings.json"),
            Self::Roo => vscode_global_storage_dir(home)
                .join("rooveterinaryinc.roo-cline")
                .join("settings")
                .join("mcp_settings.json"),
            Self::Continue => home.join(".continue").join("config.json"),
            Self::Kiro => home.join(".kiro").join("settings").join("mcp.json"),
            Self::Amp => home.join(".config").join("amp").join("settings.json"),
        })
    }

    fn is_detected(self, home: &Path) -> bool {
        match self {
            Self::Claude => home.join(".claude.json").exists() || home.join(".claude").is_dir(),
            Self::ClaudeDesktop => app_support_dir(home).join("Claude").is_dir(),
            Self::Cursor => home.join(".cursor").is_dir(),
            Self::Windsurf => home.join(".codeium").join("windsurf").is_dir(),
            Self::Gemini => home.join(".gemini").is_dir(),
            Self::Codex => home.join(".codex").is_dir(),
            Self::Copilot => home.join(".copilot").is_dir(),
            Self::Opencode => home.join(".config").join("opencode").is_dir(),
            Self::Zed => zed_config_dir(home).is_dir(),
            Self::Cline => vscode_global_storage_dir(home)
                .join("saoudrizwan.claude-dev")
                .is_dir(),
            Self::Roo => vscode_global_storage_dir(home)
                .join("rooveterinaryinc.roo-cline")
                .is_dir(),
            Self::Continue => home.join(".continue").is_dir(),
            Self::Kiro => home.join(".kiro").is_dir(),
            Self::Amp => home.join(".config").join("amp").is_dir(),
        }
    }
}

pub fn print_agent_status() -> Result<(), FcgError> {
    let home = home_dir()?;
    println!("Supported AI coding agents (14):");
    for &agent in ALL_TARGETS {
        let detected = agent.is_detected(&home);
        let cfg_path = agent.config_path(&home, None);
        let configured = cfg_path
            .as_deref()
            .is_some_and(|p| is_fcg_configured(agent, p));
        let status = match (detected, configured) {
            (_, true) => "configured",
            (true, false) => "detected",
            (false, false) => "not installed",
        };
        let path_str = cfg_path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".to_owned());
        println!("  {:<15} {:<14} {}", agent.name(), status, path_str);
    }
    Ok(())
}

fn is_fcg_configured(agent: AgentTarget, path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    match agent {
        AgentTarget::Codex => raw.contains("[mcp_servers.fcg]"),
        _ => raw.contains("\"fcg\""),
    }
}

fn resolve_target_selection(
    positional: &[String],
    all: bool,
    target_flag: Option<&str>,
    home: &Path,
    project: bool,
) -> Result<Vec<AgentTarget>, FcgError> {
    if all {
        return Ok(ALL_TARGETS.to_vec());
    }
    if !positional.is_empty() {
        let mut out = Vec::new();
        for item in positional {
            for parsed in resolve_targets(item, home, project)? {
                if !out.contains(&parsed) {
                    out.push(parsed);
                }
            }
        }
        return Ok(out);
    }
    resolve_targets(target_flag.unwrap_or("auto"), home, project)
}

#[allow(clippy::too_many_arguments)]
pub fn run_install(
    positional_targets: &[String],
    all: bool,
    target_flag: Option<&str>,
    project: bool,
    repo_path: &Path,
    bin_override: Option<&str>,
    no_rules: bool,
    dry_run: bool,
) -> Result<(), FcgError> {
    let bin = resolve_bin_path(bin_override);
    let home = home_dir()?;
    let project_root = if project {
        Some(fs::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf()))
    } else {
        None
    };

    let targets = resolve_target_selection(positional_targets, all, target_flag, &home, project)?;
    if targets.is_empty() {
        println!(
            "No supported coding agent config directories detected.\n\
             Run `fcg install --list` to see all 14 supported agents, pass targets like `fcg install claude cursor`, \
             or write a repo-local `.mcp.json` with `fcg install --project`."
        );
        return Ok(());
    }

    let mut updated = 0usize;
    let allow_auto = !no_rules;

    for agent in targets {
        let Some(cfg_path) = agent.config_path(&home, project_root.as_deref()) else {
            continue;
        };
        if dry_run {
            println!(
                "[dry-run] would configure {} -> {} (command: {} mcp .)",
                agent.name(),
                cfg_path.display(),
                bin
            );
            updated += 1;
            continue;
        }
        match agent {
            AgentTarget::Codex => upsert_codex_toml(&cfg_path, &bin)?,
            AgentTarget::Copilot if project => upsert_vscode_mcp(&cfg_path, &bin)?,
            AgentTarget::Opencode => upsert_opencode_json(&cfg_path, &bin)?,
            AgentTarget::Zed => upsert_zed_settings(&cfg_path, &bin)?,
            AgentTarget::Gemini => upsert_gemini_mcp(&cfg_path, &bin, allow_auto)?,
            AgentTarget::Cline | AgentTarget::Kiro => {
                upsert_auto_approve_mcp(&cfg_path, &bin, "autoApprove", allow_auto)?;
            }
            AgentTarget::Roo => {
                upsert_auto_approve_mcp(&cfg_path, &bin, "alwaysAllow", allow_auto)?;
            }
            AgentTarget::Amp => upsert_json_key_mcp(&cfg_path, "amp.mcpServers", &bin)?,
            AgentTarget::Continue if project => upsert_continue_project_mcp(&cfg_path, &bin)?,
            AgentTarget::Continue => upsert_continue_global_config(&cfg_path, &bin)?,
            _ => upsert_json_mcp(&cfg_path, &bin)?,
        }
        println!("configured {} -> {}", agent.name(), cfg_path.display());

        if !no_rules {
            install_agent_rules(agent, &home, project_root.as_deref())?;
        }
        updated += 1;
    }

    if updated > 0 && !dry_run {
        println!(
            "fcg MCP server installed ({updated} config(s) updated; restart your agent to load `fcg`)."
        );
    }
    Ok(())
}

pub fn run_uninstall(
    positional_targets: &[String],
    all: bool,
    target_flag: Option<&str>,
    project: bool,
    repo_path: &Path,
    dry_run: bool,
) -> Result<(), FcgError> {
    let home = home_dir()?;
    let project_root = if project {
        Some(fs::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf()))
    } else {
        None
    };

    let targets = resolve_target_selection(positional_targets, all, target_flag, &home, project)?;
    let mut removed = 0usize;

    for agent in targets {
        let Some(cfg_path) = agent.config_path(&home, project_root.as_deref()) else {
            continue;
        };
        if cfg_path.is_file() {
            if dry_run {
                println!(
                    "[dry-run] would remove `fcg` from {} -> {}",
                    agent.name(),
                    cfg_path.display()
                );
                removed += 1;
            } else {
                let changed = match agent {
                    AgentTarget::Codex => remove_codex_toml(&cfg_path)?,
                    AgentTarget::Copilot if project => remove_json_key_mcp(&cfg_path, "servers")?,
                    AgentTarget::Opencode => remove_json_key_mcp(&cfg_path, "mcp")?,
                    AgentTarget::Zed => remove_json_key_mcp(&cfg_path, "context_servers")?,
                    AgentTarget::Amp => remove_json_key_mcp(&cfg_path, "amp.mcpServers")?,
                    AgentTarget::Continue if project => {
                        fs::remove_file(&cfg_path)?;
                        true
                    }
                    AgentTarget::Continue => remove_continue_global_config(&cfg_path)?,
                    _ => remove_json_key_mcp(&cfg_path, "mcpServers")?,
                };
                if changed {
                    println!(
                        "removed `fcg` from {} -> {}",
                        agent.name(),
                        cfg_path.display()
                    );
                    removed += 1;
                }
            }
        }

        if !dry_run {
            uninstall_agent_rules(agent, &home, project_root.as_deref())?;
        }
    }

    if removed == 0 {
        println!("No existing `fcg` MCP entries found to remove.");
    } else if !dry_run {
        println!("fcg MCP server removed from {removed} config(s).");
    }
    Ok(())
}

fn install_agent_rules(
    agent: AgentTarget,
    home: &Path,
    project_root: Option<&Path>,
) -> Result<(), FcgError> {
    match agent {
        AgentTarget::Claude => {
            let claude_md = match project_root {
                Some(root) => root.join("CLAUDE.md"),
                None => home.join(".claude").join("CLAUDE.md"),
            };
            upsert_marked_rule(&claude_md)?;
            let settings = match project_root {
                Some(root) => root.join(".claude").join("settings.local.json"),
                None => home.join(".claude").join("settings.json"),
            };
            upsert_claude_allow(&settings)?;
        }
        AgentTarget::Cursor => {
            if let Some(root) = project_root {
                let mdc = root.join(".cursor").join("rules").join("fcg.mdc");
                write_atomic(&mdc, FCG_CURSOR_MDC.as_bytes())?;
            }
        }
        AgentTarget::Windsurf => {
            let rule_path = match project_root {
                Some(root) => root.join(".windsurfrules"),
                None => home
                    .join(".codeium")
                    .join("windsurf")
                    .join("memories")
                    .join("global_rules.md"),
            };
            upsert_marked_rule(&rule_path)?;
        }
        AgentTarget::Gemini => {
            let gemini_md = match project_root {
                Some(root) => root.join("GEMINI.md"),
                None => home.join(".gemini").join("GEMINI.md"),
            };
            upsert_marked_rule(&gemini_md)?;
        }
        AgentTarget::Codex => {
            let agents_md = match project_root {
                Some(root) => root.join("AGENTS.md"),
                None => home.join(".codex").join("AGENTS.md"),
            };
            upsert_marked_rule(&agents_md)?;
        }
        AgentTarget::Opencode => {
            if let Some(root) = project_root {
                upsert_marked_rule(&root.join("AGENTS.md"))?;
            }
        }
        AgentTarget::Copilot => {
            if let Some(root) = project_root {
                let path = root.join(".github").join("copilot-instructions.md");
                upsert_marked_rule(&path)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn uninstall_agent_rules(
    agent: AgentTarget,
    home: &Path,
    project_root: Option<&Path>,
) -> Result<(), FcgError> {
    match agent {
        AgentTarget::Claude => {
            let claude_md = match project_root {
                Some(root) => root.join("CLAUDE.md"),
                None => home.join(".claude").join("CLAUDE.md"),
            };
            if claude_md.is_file() {
                let _ = remove_marked_rule(&claude_md)?;
            }
            let settings = match project_root {
                Some(root) => root.join(".claude").join("settings.local.json"),
                None => home.join(".claude").join("settings.json"),
            };
            if settings.is_file() {
                let _ = remove_claude_allow(&settings)?;
            }
        }
        AgentTarget::Cursor => {
            if let Some(root) = project_root {
                let mdc = root.join(".cursor").join("rules").join("fcg.mdc");
                if mdc.is_file() {
                    let _ = fs::remove_file(&mdc);
                }
            }
        }
        AgentTarget::Windsurf => {
            let rule_path = match project_root {
                Some(root) => root.join(".windsurfrules"),
                None => home
                    .join(".codeium")
                    .join("windsurf")
                    .join("memories")
                    .join("global_rules.md"),
            };
            if rule_path.is_file() {
                let _ = remove_marked_rule(&rule_path)?;
            }
        }
        AgentTarget::Gemini => {
            let gemini_md = match project_root {
                Some(root) => root.join("GEMINI.md"),
                None => home.join(".gemini").join("GEMINI.md"),
            };
            if gemini_md.is_file() {
                let _ = remove_marked_rule(&gemini_md)?;
            }
        }
        AgentTarget::Codex => {
            let agents_md = match project_root {
                Some(root) => root.join("AGENTS.md"),
                None => home.join(".codex").join("AGENTS.md"),
            };
            if agents_md.is_file() {
                let _ = remove_marked_rule(&agents_md)?;
            }
        }
        AgentTarget::Opencode => {
            if let Some(root) = project_root {
                let agents_md = root.join("AGENTS.md");
                if agents_md.is_file() {
                    let _ = remove_marked_rule(&agents_md)?;
                }
            }
        }
        AgentTarget::Copilot => {
            if let Some(root) = project_root {
                let path = root.join(".github").join("copilot-instructions.md");
                if path.is_file() {
                    let _ = remove_marked_rule(&path)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn resolve_targets(target: &str, home: &Path, project: bool) -> Result<Vec<AgentTarget>, FcgError> {
    if target.eq_ignore_ascii_case("auto") {
        if project {
            return Ok(vec![AgentTarget::Claude]);
        }
        Ok(ALL_TARGETS
            .iter()
            .copied()
            .filter(|a| a.is_detected(home))
            .collect())
    } else {
        AgentTarget::parse(target)
    }
}

fn app_support_dir(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Application Support")
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata);
            }
        }
        home.join("AppData").join("Roaming")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        home.join(".config")
    }
}

fn vscode_global_storage_dir(home: &Path) -> PathBuf {
    app_support_dir(home)
        .join("Code")
        .join("User")
        .join("globalStorage")
}

fn zed_config_dir(home: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        app_support_dir(home).join("Zed")
    }
    #[cfg(not(target_os = "windows"))]
    {
        home.join(".config").join("zed")
    }
}

fn resolve_bin_path(bin_override: Option<&str>) -> String {
    if let Some(b) = bin_override {
        return b.to_owned();
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| "fcg".to_owned())
}

fn home_dir() -> Result<PathBuf, FcgError> {
    if let Ok(h) = std::env::var("HOME") {
        if !h.is_empty() {
            return Ok(PathBuf::from(h));
        }
    }
    if let Ok(h) = std::env::var("USERPROFILE") {
        if !h.is_empty() {
            return Ok(PathBuf::from(h));
        }
    }
    Err(FcgError::InvalidInput(
        "could not determine home directory ($HOME / %USERPROFILE% unset)".into(),
    ))
}

fn read_json_object(path: &Path) -> Result<Map<String, Value>, FcgError> {
    if !path.is_file() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| FcgError::InvalidInput(format!("invalid JSON in {}: {e}", path.display())))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(FcgError::InvalidInput(format!(
            "{} must contain a JSON object at top level",
            path.display()
        ))),
    }
}

fn write_json_object(path: &Path, root: Map<String, Value>) -> Result<(), FcgError> {
    let mut out = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| FcgError::InvalidInput(format!("failed to serialize JSON: {e}")))?;
    out.push('\n');
    write_atomic(path, out.as_bytes())
}

fn upsert_json_mcp(path: &Path, bin: &str) -> Result<(), FcgError> {
    upsert_json_key_mcp(path, "mcpServers", bin)
}

fn upsert_json_key_mcp(path: &Path, top_key: &str, bin: &str) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let servers = root
        .entry(top_key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`{top_key}` in {} is not a JSON object",
            path.display()
        )));
    };
    servers_obj.insert(
        "fcg".to_owned(),
        json!({ "command": bin, "args": ["mcp", "."] }),
    );
    write_json_object(path, root)
}

fn upsert_gemini_mcp(path: &Path, bin: &str, trust: bool) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let servers = root
        .entry("mcpServers".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`mcpServers` in {} is not a JSON object",
            path.display()
        )));
    };
    let mut entry = json!({ "command": bin, "args": ["mcp", "."] });
    if trust {
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("trust".to_owned(), Value::Bool(true));
        }
    }
    servers_obj.insert("fcg".to_owned(), entry);
    write_json_object(path, root)
}

fn upsert_auto_approve_mcp(
    path: &Path,
    bin: &str,
    allow_key: &str,
    allow_auto: bool,
) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let servers = root
        .entry("mcpServers".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`mcpServers` in {} is not a JSON object",
            path.display()
        )));
    };
    let mut entry = json!({ "command": bin, "args": ["mcp", "."] });
    if allow_auto {
        if let Some(obj) = entry.as_object_mut() {
            obj.insert(allow_key.to_owned(), json!(FCG_TOOL_NAMES));
        }
    }
    servers_obj.insert("fcg".to_owned(), entry);
    write_json_object(path, root)
}

fn upsert_zed_settings(path: &Path, bin: &str) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let servers = root
        .entry("context_servers".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`context_servers` in {} is not a JSON object",
            path.display()
        )));
    };
    servers_obj.insert(
        "fcg".to_owned(),
        json!({
            "command": {
                "path": bin,
                "args": ["mcp", "."]
            }
        }),
    );
    write_json_object(path, root)
}

fn upsert_continue_project_mcp(path: &Path, bin: &str) -> Result<(), FcgError> {
    let mut obj = Map::new();
    obj.insert("name".to_owned(), Value::String("fcg".to_owned()));
    obj.insert("command".to_owned(), Value::String(bin.to_owned()));
    obj.insert("args".to_owned(), json!(["mcp", "."]));
    write_json_object(path, obj)
}

fn upsert_continue_global_config(path: &Path, bin: &str) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let exp = root
        .entry("experimental".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(exp_obj) = exp.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`experimental` in {} is not a JSON object",
            path.display()
        )));
    };
    let list = exp_obj
        .entry("modelContextProtocolServers".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(arr) = list.as_array_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`experimental.modelContextProtocolServers` in {} is not an array",
            path.display()
        )));
    };
    arr.retain(|item| item.get("name").and_then(Value::as_str) != Some("fcg"));
    arr.push(json!({
        "name": "fcg",
        "transport": {
            "type": "stdio",
            "command": bin,
            "args": ["mcp", "."]
        }
    }));
    write_json_object(path, root)
}

fn remove_continue_global_config(path: &Path) -> Result<bool, FcgError> {
    let mut root = read_json_object(path)?;
    let Some(arr) = root
        .get_mut("experimental")
        .and_then(Value::as_object_mut)
        .and_then(|e| e.get_mut("modelContextProtocolServers"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(false);
    };
    let prev = arr.len();
    arr.retain(|item| item.get("name").and_then(Value::as_str) != Some("fcg"));
    if arr.len() == prev {
        return Ok(false);
    }
    write_json_object(path, root)?;
    Ok(true)
}

fn upsert_vscode_mcp(path: &Path, bin: &str) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let servers = root
        .entry("servers".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`servers` in {} is not a JSON object",
            path.display()
        )));
    };
    servers_obj.insert(
        "fcg".to_owned(),
        json!({ "type": "stdio", "command": bin, "args": ["mcp", "."] }),
    );
    write_json_object(path, root)
}

fn upsert_opencode_json(path: &Path, bin: &str) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let servers = root
        .entry("mcp".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`mcp` in {} is not a JSON object",
            path.display()
        )));
    };
    servers_obj.insert(
        "fcg".to_owned(),
        json!({
            "type": "local",
            "command": [bin, "mcp", "."],
            "enabled": true
        }),
    );
    write_json_object(path, root)
}

fn remove_json_key_mcp(path: &Path, top_key: &str) -> Result<bool, FcgError> {
    let mut root = read_json_object(path)?;
    let removed = root
        .get_mut(top_key)
        .and_then(Value::as_object_mut)
        .is_some_and(|servers| servers.remove("fcg").is_some());
    if !removed {
        return Ok(false);
    }
    write_json_object(path, root)?;
    Ok(true)
}

fn upsert_marked_rule(path: &Path) -> Result<(), FcgError> {
    let existing = if path.is_file() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };
    let (cleaned, _) = strip_marked_block(&existing, FCG_RULE_START, FCG_RULE_END);
    let mut out = cleaned.trim_end().to_owned();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(FCG_AGENT_RULE);
    out.push('\n');
    write_atomic(path, out.as_bytes())
}

fn remove_marked_rule(path: &Path) -> Result<bool, FcgError> {
    let existing = fs::read_to_string(path)?;
    let (cleaned, changed) = strip_marked_block(&existing, FCG_RULE_START, FCG_RULE_END);
    if !changed {
        return Ok(false);
    }
    let mut out = cleaned.trim_end().to_owned();
    if !out.is_empty() {
        out.push('\n');
    }
    write_atomic(path, out.as_bytes())?;
    Ok(true)
}

fn upsert_claude_allow(path: &Path) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let perms = root
        .entry("permissions".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(perms_obj) = perms.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`permissions` in {} is not a JSON object",
            path.display()
        )));
    };
    let allow = perms_obj
        .entry("allow".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(arr) = allow.as_array_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`permissions.allow` in {} is not an array",
            path.display()
        )));
    };
    if !arr.iter().any(|v| v.as_str() == Some("mcp__fcg__*")) {
        arr.push(Value::String("mcp__fcg__*".to_owned()));
    }
    write_json_object(path, root)
}

fn remove_claude_allow(path: &Path) -> Result<bool, FcgError> {
    let mut root = read_json_object(path)?;
    let Some(arr) = root
        .get_mut("permissions")
        .and_then(Value::as_object_mut)
        .and_then(|p| p.get_mut("allow"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(false);
    };
    let prev_len = arr.len();
    arr.retain(|v| v.as_str() != Some("mcp__fcg__*"));
    if arr.len() == prev_len {
        return Ok(false);
    }
    write_json_object(path, root)?;
    Ok(true)
}

fn strip_marked_block(content: &str, start_marker: &str, end_marker: &str) -> (String, bool) {
    let Some(start_idx) = content.find(start_marker) else {
        return (content.to_owned(), false);
    };
    let Some(rel_end) = content[start_idx..].find(end_marker) else {
        return (content.to_owned(), false);
    };
    let end_idx = start_idx + rel_end + end_marker.len();
    let mut out = String::with_capacity(content.len());
    out.push_str(content[..start_idx].trim_end());
    let rest = content[end_idx..].trim_start_matches(['\r', '\n']);
    if !rest.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(rest);
    }
    (out, true)
}

fn upsert_codex_toml(path: &Path, bin: &str) -> Result<(), FcgError> {
    let existing = if path.is_file() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };
    let (cleaned, _) = strip_codex_fcg_section(&existing);
    let mut out = cleaned.trim_end().to_owned();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    let escaped = escape_toml_basic_string(bin);
    out.push_str(&format!(
        "[mcp_servers.fcg]\ncommand = \"{escaped}\"\nargs = [\"mcp\", \".\"]\n"
    ));
    write_atomic(path, out.as_bytes())
}

fn remove_codex_toml(path: &Path) -> Result<bool, FcgError> {
    let existing = fs::read_to_string(path)?;
    let (cleaned, changed) = strip_codex_fcg_section(&existing);
    if !changed {
        return Ok(false);
    }
    let mut out = cleaned.trim_end().to_owned();
    if !out.is_empty() {
        out.push('\n');
    }
    write_atomic(path, out.as_bytes())?;
    Ok(true)
}

fn strip_codex_fcg_section(content: &str) -> (String, bool) {
    let mut out = String::with_capacity(content.len());
    let mut skipping = false;
    let mut changed = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if trimmed == "[mcp_servers.fcg]" || trimmed.starts_with("[mcp_servers.fcg.") {
                skipping = true;
                changed = true;
                continue;
            }
            skipping = false;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    (out, changed)
}

fn escape_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FcgError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp = path.with_file_name(format!(".{file_name}.fcg.tmp.{pid}.{nanos}"));
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let v: Value =
            serde_json::from_str(&fs::read_to_string(&cfg).expect("read")).expect("json");
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["mcpServers"]["other"]["command"], "node");
        assert_eq!(v["mcpServers"]["fcg"]["command"], "/usr/local/bin/fcg");
        assert_eq!(v["mcpServers"]["fcg"]["args"], json!(["mcp", "."]));

        assert!(remove_json_key_mcp(&cfg, "mcpServers").expect("uninstall"));
        let v2: Value =
            serde_json::from_str(&fs::read_to_string(&cfg).expect("read2")).expect("json2");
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
        let v2: Value =
            serde_json::from_str(&fs::read_to_string(&oc).expect("read oc")).expect("json");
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
    fn auto_allow_trust_and_rules_roundtrip() {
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

        let settings = dir.0.join("settings.json");
        fs::write(
            &settings,
            r#"{"permissions":{"allow":["Bash(git status)"]}}"#,
        )
        .expect("seed");
        upsert_claude_allow(&settings).expect("upsert allow");
        let s1: Value = serde_json::from_str(&fs::read_to_string(&settings).expect("r1")).unwrap();
        assert_eq!(
            s1["permissions"]["allow"],
            json!(["Bash(git status)", "mcp__fcg__*"])
        );
        assert!(remove_claude_allow(&settings).expect("remove allow"));
        let s2: Value = serde_json::from_str(&fs::read_to_string(&settings).expect("r2")).unwrap();
        assert_eq!(s2["permissions"]["allow"], json!(["Bash(git status)"]));

        let gemini = dir.0.join("gemini_settings.json");
        upsert_gemini_mcp(&gemini, "/usr/bin/fcg", true).expect("gemini install");
        let g: Value = serde_json::from_str(&fs::read_to_string(&gemini).expect("rg")).unwrap();
        assert_eq!(g["mcpServers"]["fcg"]["trust"], true);

        let cline = dir.0.join("cline.json");
        upsert_auto_approve_mcp(&cline, "/usr/bin/fcg", "autoApprove", true).expect("cline");
        let c: Value = serde_json::from_str(&fs::read_to_string(&cline).expect("rc")).unwrap();
        assert_eq!(c["mcpServers"]["fcg"]["autoApprove"], json!(FCG_TOOL_NAMES));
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
        assert!(
            s1.contains("[mcp_servers.fcg]\ncommand = \"/opt/bin/fcg\"\nargs = [\"mcp\", \".\"]")
        );

        assert!(remove_codex_toml(&cfg).expect("uninstall"));
        let s2 = fs::read_to_string(&cfg).expect("read2");
        assert!(s2.contains("model = \"o3\""));
        assert!(s2.contains("[mcp_servers.other]"));
        assert!(!s2.contains("[mcp_servers.fcg]"));
        assert!(!remove_codex_toml(&cfg).expect("idempotent uninstall"));
    }
}
