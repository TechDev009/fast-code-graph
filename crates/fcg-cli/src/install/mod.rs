mod config_json;
mod config_toml;
mod fs_util;
mod jsonc;
mod rules;
mod targets;

use fs_util::{confine_writes, resolve_write_target};
use std::fs;
use std::path::{Path, PathBuf};

use fcg_core::FcgError;

use config_json::{
    remove_claude_local_mcp, remove_continue_global_config, remove_json_key_mcp,
    upsert_claude_local_mcp, upsert_continue_global_config, upsert_continue_project_mcp,
    upsert_json_key_mcp, upsert_json_mcp, upsert_opencode_json, upsert_vscode_mcp,
    upsert_zed_settings,
};
use config_toml::{remove_codex_toml, upsert_codex_toml};
use rules::{has_tracked_rule_files, install_agent_rules, uninstall_agent_rules};
use targets::{home_dir, resolve_bin_path, resolve_targets, ALL_TARGETS};

pub use targets::AgentTarget;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallScope {
    Global,
    Project,
    Local,
}

impl InstallScope {
    pub fn from_flags(project: bool, local: bool) -> Result<Self, FcgError> {
        match (project, local) {
            (true, true) => Err(FcgError::InvalidInput(
                "--project and --local cannot be used together".into(),
            )),
            (true, false) => Ok(Self::Project),
            (false, true) => Ok(Self::Local),
            (false, false) => Ok(Self::Global),
        }
    }
    pub fn resolve_root(self, repo_path: &Path) -> Option<PathBuf> {
        match self {
            Self::Global => None,
            Self::Project | Self::Local => {
                Some(fs::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf()))
            }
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
    scope: InstallScope,
) -> Result<Vec<AgentTarget>, FcgError> {
    if all {
        return Ok(ALL_TARGETS.to_vec());
    }
    if !positional.is_empty() {
        let mut out = Vec::new();
        for item in positional {
            for parsed in resolve_targets(item, home, scope)? {
                if !out.contains(&parsed) {
                    out.push(parsed);
                }
            }
        }
        return Ok(out);
    }
    resolve_targets(target_flag.unwrap_or("auto"), home, scope)
}

struct InstallContext {
    home: PathBuf,
    scoped_root: Option<PathBuf>,
    targets: Vec<AgentTarget>,
}

impl InstallContext {
    fn project_root(&self, scope: InstallScope) -> Option<&Path> {
        (scope == InstallScope::Project)
            .then_some(self.scoped_root.as_deref())
            .flatten()
    }
}

fn prepare_install_context(
    positional_targets: &[String],
    all: bool,
    target_flag: Option<&str>,
    scope: InstallScope,
    repo_path: &Path,
) -> Result<InstallContext, FcgError> {
    let home = home_dir()?;
    let scoped_root = scope.resolve_root(repo_path);
    let targets = resolve_target_selection(positional_targets, all, target_flag, &home, scope)?;
    Ok(InstallContext {
        home,
        scoped_root,
        targets,
    })
}

// 1:1 mapping from CLI install subcommand flags.
#[allow(clippy::too_many_arguments)]
pub fn run_install(
    positional_targets: &[String],
    all: bool,
    target_flag: Option<&str>,
    scope: InstallScope,
    repo_path: &Path,
    bin_override: Option<&str>,
    no_rules: bool,
    dry_run: bool,
) -> Result<(), FcgError> {
    let bin = resolve_bin_path(bin_override, scope);
    let ctx = prepare_install_context(positional_targets, all, target_flag, scope, repo_path)?;
    let project_root = ctx.project_root(scope);
    let _confine = confine_writes(project_root);
    if ctx.targets.is_empty() {
        println!(
            "No supported coding agent config directories detected.\n\
             Run `fcg install --list` to see all 14 supported agents, pass targets like `fcg install claude cursor`, \
             or write a repo-local `.mcp.json` with `fcg install --project`."
        );
        return Ok(());
    }

    let mut updated = 0usize;
    let skip_tracked_project_rules =
        scope == InstallScope::Project && project_root.is_some_and(has_tracked_rule_files);

    for &agent in &ctx.targets {
        if scope == InstallScope::Local && agent != AgentTarget::Claude {
            continue;
        }
        let Some(cfg_path) = agent.config_path(&ctx.home, project_root) else {
            continue;
        };
        if dry_run {
            if scope == InstallScope::Local {
                let repo_key = ctx
                    .scoped_root
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                println!(
                    "[dry-run] would configure {} (local) -> {} (projects[\"{}\"].mcpServers.fcg, command: {} mcp .)",
                    agent.name(),
                    cfg_path.display(),
                    repo_key,
                    bin
                );
            } else {
                println!(
                    "[dry-run] would configure {} -> {} (command: {} mcp .)",
                    agent.name(),
                    cfg_path.display(),
                    bin
                );
            }
            updated += 1;
            continue;
        }
        let is_project = scope == InstallScope::Project;
        match agent {
            AgentTarget::Claude if scope == InstallScope::Local => {
                let root = ctx.scoped_root.as_deref().ok_or_else(|| {
                    FcgError::InvalidInput("missing repository root for --local".into())
                })?;
                upsert_claude_local_mcp(&cfg_path, root, &bin)?;
            }
            AgentTarget::Codex => upsert_codex_toml(&cfg_path, &bin)?,
            AgentTarget::Copilot if is_project => upsert_vscode_mcp(&cfg_path, &bin)?,
            AgentTarget::Opencode => upsert_opencode_json(&cfg_path, &bin)?,
            AgentTarget::Zed => upsert_zed_settings(&cfg_path, &bin)?,
            AgentTarget::Amp => upsert_json_key_mcp(&cfg_path, "amp.mcpServers", &bin)?,
            AgentTarget::Continue if is_project => upsert_continue_project_mcp(&cfg_path, &bin)?,
            AgentTarget::Continue => upsert_continue_global_config(&cfg_path, &bin)?,
            _ => upsert_json_mcp(&cfg_path, &bin)?,
        }
        if scope == InstallScope::Local {
            let repo_key = ctx
                .scoped_root
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            println!(
                "configured {} (local for {}) -> {}",
                agent.name(),
                repo_key,
                cfg_path.display()
            );
        } else {
            println!("configured {} -> {}", agent.name(), cfg_path.display());
        }

        if !no_rules && scope != InstallScope::Local && !skip_tracked_project_rules {
            install_agent_rules(agent, &ctx.home, project_root)?;
        }
        updated += 1;
    }

    if updated == 0 && scope == InstallScope::Local {
        return Err(FcgError::InvalidInput(
            "--local is only supported for `claude`".into(),
        ));
    }

    if skip_tracked_project_rules && !no_rules && !dry_run && updated > 0 {
        println!(
            "skipped updating steering rules (`CLAUDE.md`/`AGENTS.md` is tracked by git; use `--local` for untracked personal setup)."
        );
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
    scope: InstallScope,
    repo_path: &Path,
    dry_run: bool,
) -> Result<(), FcgError> {
    let ctx = prepare_install_context(positional_targets, all, target_flag, scope, repo_path)?;
    let project_root = ctx.project_root(scope);
    let _confine = confine_writes(project_root);
    let mut removed = 0usize;

    for &agent in &ctx.targets {
        if scope == InstallScope::Local && agent != AgentTarget::Claude {
            continue;
        }
        let Some(cfg_path) = agent.config_path(&ctx.home, project_root) else {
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
                let is_project = scope == InstallScope::Project;
                let changed = match agent {
                    AgentTarget::Claude if scope == InstallScope::Local => {
                        let root = ctx.scoped_root.as_deref().ok_or_else(|| {
                            FcgError::InvalidInput("missing repository root for --local".into())
                        })?;
                        remove_claude_local_mcp(&cfg_path, root)?
                    }
                    AgentTarget::Codex => remove_codex_toml(&cfg_path)?,
                    AgentTarget::Copilot if is_project => {
                        remove_json_key_mcp(&cfg_path, "servers")?
                    }
                    AgentTarget::Opencode => remove_json_key_mcp(&cfg_path, "mcp")?,
                    AgentTarget::Zed => remove_json_key_mcp(&cfg_path, "context_servers")?,
                    AgentTarget::Amp => remove_json_key_mcp(&cfg_path, "amp.mcpServers")?,
                    AgentTarget::Continue if is_project => {
                        resolve_write_target(&cfg_path)?;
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

        if !dry_run && scope != InstallScope::Local {
            uninstall_agent_rules(agent, &ctx.home, project_root)?;
        }
    }

    if removed == 0 {
        println!("No existing `fcg` MCP entries found to remove.");
    } else if !dry_run {
        println!("fcg MCP server removed from {removed} config(s).");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
