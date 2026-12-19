use std::path::{Path, PathBuf};

use fcg_core::FcgError;

use crate::install::InstallScope;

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

pub(crate) const ALL_TARGETS: &[AgentTarget] = &[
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

    pub(crate) fn parse(raw: &str) -> Result<Vec<Self>, FcgError> {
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

    pub(crate) fn config_path(self, home: &Path, project_root: Option<&Path>) -> Option<PathBuf> {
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

    pub(crate) fn is_detected(self, home: &Path) -> bool {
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

pub(crate) fn resolve_targets(
    target: &str,
    home: &Path,
    scope: InstallScope,
) -> Result<Vec<AgentTarget>, FcgError> {
    if target.eq_ignore_ascii_case("auto") {
        if scope != InstallScope::Global {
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

pub(crate) fn app_support_dir(home: &Path) -> PathBuf {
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

pub(crate) fn vscode_global_storage_dir(home: &Path) -> PathBuf {
    app_support_dir(home)
        .join("Code")
        .join("User")
        .join("globalStorage")
}

pub(crate) fn zed_config_dir(home: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        app_support_dir(home).join("Zed")
    }
    #[cfg(not(target_os = "windows"))]
    {
        home.join(".config").join("zed")
    }
}

pub(crate) fn resolve_bin_path(bin_override: Option<&str>, scope: InstallScope) -> String {
    if let Some(b) = bin_override {
        return b.to_owned();
    }
    if scope == InstallScope::Project {
        return "fcg".to_owned();
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| "fcg".to_owned())
}

pub(crate) fn home_dir() -> Result<PathBuf, FcgError> {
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
