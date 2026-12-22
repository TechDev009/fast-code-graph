use std::fs;
use std::path::{Path, PathBuf};

use fcg_core::FcgError;
use serde_json::Value;

use crate::install::config_json::{read_json_object, write_json_object};
use crate::install::fs_util::write_atomic;
use crate::install::AgentTarget;

pub(crate) const FCG_RULE_START: &str = "<!-- fcg:start -->";
pub(crate) const FCG_RULE_END: &str = "<!-- fcg:end -->";
pub(crate) const FCG_AGENT_RULE: &str = "\
<!-- fcg:start -->
## Code Navigation & Symbolic Editing (`fcg` + `fcg lsp` + `fcg edit`)
- **Ensure the repo is indexed first**: Before using `fcg` in a project without an existing index (or if `fcg status` / queries show empty or stale data), run `fcg index <repo>` first and then proceed with `fcg` — do not ask the user to remember to index.
- **Always use `fcg` CLI first** (or `fcg_*` MCP tools when configured) for code search, symbol lookup, structure, callers/callees, execution paths, slices, and blast radius. **Only fall back to `grep` / `rg` or full-file reads** when `fcg` cannot cover the target (for example, non-code config/logs or after an `fcg index <repo>` retry).
  - `fcg find` / `fcg explore` (`fcg_find` / `fcg_explore`): locate symbols, files, and unfamiliar subsystems before grepping or reading whole files. Queries are literal first; when nothing matches, `a|b` and `a\\|b` fall back to searching alternatives.
  - `fcg outline [--compact]` / `fcg slice` (`fcg_slice` with `outline[:2]:<path>`): inspect compact file skeletons or exact symbol/line spans (`SymbolName`, `path#SymbolName`, `path:SymbolName`, `path:start-end`) instead of reading entire files.
  - `fcg impact` (`fcg_impact`): check blast radius, multi-hop callers/callees, and cross-boundary bridges (HTTP, gRPC, Tauri, frameworks) before refactoring or deleting symbols. In MCP, `fcg_impact` also supports `trace:<from>-><to>` and `plan:<target>` / `mode=\"plan\"`.
  - `fcg trace` / `fcg affected` / `fcg stats`: trace multi-hop execution paths, select direct/transitive affected tests, and inspect local token-savings telemetry (`fcg stats [--reset]`).
- **Design before editing (compact, read-only)**:
  - `fcg plan <target>` / `fcg ui --target <target> --mermaid --file-level`: pull reusable signatures, boundary status, blast radius, affected tests, or a compact Mermaid flowchart before writing code.
  - `fcg boundaries --check-edge <from:to> --check-cycles` / `fcg api-diff <git:ref>`: verify planned imports don't violate `[[boundaries]]` or introduce cycles, and flag exported signature drift before finishing.
- **Semantic analysis, bug audits & structural codemods**:
  - `fcg audit [PATH]`: static taint, empty-catch, async-lock, and lock-cycle analysis over AST + CSR graph.
  - `fcg clones [PATH]` / `fcg query <pattern> [--rewrite <tmpl>] [--apply]`: alpha-renamed AST clone detection and metavariable (`$VAR`) structural search/rewrites.
  - `fcg enrich [PATH]` / `fcg verify-edit`: cache LSP-verified call edges in `cas-sem/` and run in-memory speculative LSP checks on proposed edits + 1-hop callers before touching disk.
- **Use `fcg lsp` for compiler-grade semantics** (36 built-in languages; custom servers via hardened `~/.config/fcg/lsp.toml`):
  - **Workspace trust (default untrusted):** Only source-reading servers (C/C++, Python, Go without cgo/toolchain downloads, PHP, HTML, CSS, Bash) and restricted `rust-analyzer` (no build scripts, proc macros, or `cargo check`) / pinned `typescript-language-server` start by default. Servers that can run project code (Java, Kotlin, C#, F#, Swift, Ruby, Elixir, Erlang, Scala, Haskell, OCaml, Zig, Clojure, Gleam, Elm, Perl, Lua, Nix, Dart, Svelte, Vue, Solidity, Terraform) refuse to start without `FCG_LSP_TRUST_WORKSPACE=1`. If `fcg lsp` refuses due to an untrusted workspace, tell the user to set `FCG_LSP_TRUST_WORKSPACE=1` in their own environment or MCP server `env` block for trusted repos (never in `.fcg.toml`) instead of silently retrying.
  - `fcg lsp status .`: check which language servers are installed and running.
  - `fcg lsp diagnostics <file> [--severity error]` (`fcg_lsp_diagnostics` in MCP): run this **instead of** `cargo check` / `tsc` / `go build` / `pytest` to inspect compiler errors and warnings on the file you edited without flooding context with full build logs. For Rust, `cargo check` errors appear only when the user set `FCG_LSP_TRUST_WORKSPACE=1`; otherwise run `cargo check`.
  - `fcg lsp hover <file> --line L --col C` / `fcg lsp definition <file> --line L --col C` (`fcg_lsp_definition`): inspect inferred types, signatures, and exact cross-module definitions at the diagnostic's line/col without reading dependency files.
  - `fcg lsp references <file> --line L --col C` / `fcg lsp calls <file> --line L --col C`: find compiler-verified usages and incoming/outgoing call hierarchies.
  - `fcg lsp symbols <file>`: list compiler-resolved symbols in a file.
  - `fcg lsp rename <file> --line L --col C --new-name <name> [--apply]` (`fcg_lsp_rename`): atomic cross-file semantic rename with rollback (preview-only by default; pass `--apply` to commit).
- **LSP-first fix loop (avoid noisy build-log loops)**:
  1. Before committing risky edits, pass `--verify-lsp` (or `verifyLsp: true` in MCP) to fail-closed on new LSP errors in memory before writing to disk.
  2. For any error, call `fcg lsp hover` or `fcg lsp definition` at its `line:col` to see the exact type/signature mismatch.
  3. Apply the fix with `fcg edit replace <path#Symbol> --verify-lsp --apply` (or `--check --apply`), then confirm zero errors via `fcg lsp diagnostics <file>`. Save full shell builds/test suites for final verification.
- **Use `fcg edit` for AST-bounded symbolic edits** (tree-sitter syntax-gated, preview-only by default; pass `--apply` to write atomically):
  - `fcg edit replace|insert-before|insert-after|delete <path#Symbol> [--body ...] [--expected-hash <blake3>] [--force] [--verify-lsp] [--check] [--apply]`: single-symbol edits with reference-checked safe delete (`--force`), pre-commit speculative LSP gate (`--verify-lsp`), and post-apply diff-filtered diagnostics (`--check`).
  - `fcg edit batch <file|-> [--verify-lsp] [--check] [--apply]`: atomic multi-file symbolic edit transactions with all-or-nothing preflight and rollback.
  - Opt-in MCP tools via `fcg mcp --allow-edits .`: `fcg_edit_symbol` (supports single-symbol or atomic multi-file `ops` + `verifyLsp`), `fcg_lsp_rename`, `fcg_lsp_definition`, and `fcg_lsp_diagnostics` (default MCP schema remains 4 read-only tools).
- A grep hit never replaces `fcg impact` or `fcg lsp references` before changing or removing a symbol.
<!-- fcg:end -->";

pub(crate) const FCG_CURSOR_MDC: &str = "\
---
description: Ensure the repo is indexed first (fcg index <repo>), then use fast-code-graph (fcg CLI / MCP), fcg lsp, and fcg edit for code navigation, LSP-first error fixing, and symbolic edits; fall back to grep/rg only when fcg cannot cover the target
alwaysApply: true
---
- If the project does not have an `fcg` index yet (or if `fcg status` / queries show empty or stale data), run `fcg index <repo>` first and then use `fcg` — don't rely on the user to index manually.
- Always use `fcg` CLI first (or `fcg_*` MCP tools when configured) for code search, symbol lookup, compact outlines, slices, call graphs, blast radius, affected tests, and stats (`fcg find` with `a|b` fallback, `fcg explore`, `fcg outline [--compact]`, `fcg slice` with `path#Symbol` or `path:Symbol`, `fcg impact` including `trace:<from>-><to>` and `plan:<target>` in MCP, `fcg trace`, `fcg affected`, `fcg stats`). Only fall back to `grep` / `rg` or full-file reads when `fcg` cannot cover the target (such as non-code config/logs or after an `fcg index <repo>` retry).
- Design before editing: use `fcg plan <target>`, `fcg boundaries --check-edge <from:to> --check-cycles`, `fcg ui --target <target> --mermaid --file-level`, and `fcg api-diff <git:ref>`.
- Semantic analysis & codemods: use `fcg audit`, `fcg clones`, `fcg query <pattern> [--rewrite <tmpl>]`, `fcg enrich`, and `fcg verify-edit` for static bug/taint checks, clone discovery, structural rewrites, and cached LSP call edges.
- Use `fcg lsp` (36 built-in languages; custom servers via `~/.config/fcg/lsp.toml`) for compiler-grade semantics and **LSP-first debugging**: run `fcg lsp diagnostics <file> --severity error` (or `fcg_lsp_diagnostics`) instead of noisy full builds (`cargo check`, `tsc`, `go build`), inspect type mismatches with `fcg lsp hover` / `definition` at `line:col`, and fix with `fcg edit replace <path#Symbol> --verify-lsp --apply`. Reserve full shell builds/tests for final verification.
- **LSP workspace trust:** Only source-reading servers (C/C++, Python, Go without cgo, PHP, HTML, CSS, Bash) and restricted Rust/TypeScript start by default. Java, Kotlin, C#, F#, Swift, Ruby, Elixir, Vue, Svelte, and other build-running servers (plus Rust `cargo check` diagnostics) require `FCG_LSP_TRUST_WORKSPACE=1`. If `fcg lsp` refuses due to an untrusted workspace, remind the user to set `FCG_LSP_TRUST_WORKSPACE=1` in their shell or MCP `env` block (never in `.fcg.toml`) instead of silently retrying.
- Other LSP commands: `fcg lsp status .`, `references`, `symbols`, `calls`, and `rename` (preview-only unless `--apply`, with rollback).
- Use `fcg edit replace|insert-before|insert-after|delete <path#Symbol> [--force] [--verify-lsp] [--check] [--apply]` and `fcg edit batch <file|-> [--verify-lsp] [--check] [--apply]` for AST-bounded, syntax-gated symbolic edits (reference-checked safe delete, fail-closed speculative LSP gate, atomic rollback). Opt-in MCP tools via `fcg mcp --allow-edits .`: `fcg_edit_symbol` (supports atomic multi-file `ops` + `verifyLsp`), `fcg_lsp_rename`, `fcg_lsp_definition`, `fcg_lsp_diagnostics`.
- Never replace `fcg impact` or `fcg lsp references` with a grep hit before changing or removing a symbol.
";

pub(crate) fn claude_rule_paths(home: &Path, project_root: Option<&Path>) -> (PathBuf, PathBuf) {
    let claude_md = match project_root {
        Some(root) => root.join("CLAUDE.md"),
        None => home.join(".claude").join("CLAUDE.md"),
    };
    let settings = match project_root {
        Some(root) => root.join(".claude").join("settings.local.json"),
        None => home.join(".claude").join("settings.json"),
    };
    (claude_md, settings)
}

pub(crate) fn install_agent_rules(
    agent: AgentTarget,
    home: &Path,
    project_root: Option<&Path>,
) -> Result<(), FcgError> {
    match agent {
        AgentTarget::Claude => {
            let (claude_md, settings) = claude_rule_paths(home, project_root);
            let skip_new_claude_md = project_root
                .is_some_and(|root| !claude_md.exists() && root.join("AGENTS.md").exists());
            if !skip_new_claude_md {
                upsert_marked_rule(&claude_md)?;
            }
            // Earlier versions granted this; tool calls must go through the agent's own prompt.
            if remove_claude_allow(&settings)? {
                println!(
                    "removed `mcp__fcg__*` auto-allow from {}",
                    settings.display()
                );
            }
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

pub(crate) fn uninstall_agent_rules(
    agent: AgentTarget,
    home: &Path,
    project_root: Option<&Path>,
) -> Result<(), FcgError> {
    match agent {
        AgentTarget::Claude => {
            let (claude_md, settings) = claude_rule_paths(home, project_root);
            if claude_md.is_file() {
                let _ = remove_marked_rule(&claude_md)?;
            }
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

pub(crate) fn has_tracked_rule_files(project_root: &Path) -> bool {
    let Ok(output) = std::process::Command::new("git")
        .arg("-C")
        .arg(project_root)
        .args(["-c", "core.fsmonitor=false"])
        .args(["ls-files", "--", "CLAUDE.md", "AGENTS.md"])
        .output()
    else {
        return false;
    };
    output.status.success() && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
}

pub(crate) fn upsert_marked_rule(path: &Path) -> Result<(), FcgError> {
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

pub(crate) fn remove_stripped_block(
    path: &Path,
    strip: impl FnOnce(&str) -> (String, bool),
) -> Result<bool, FcgError> {
    let existing = fs::read_to_string(path)?;
    let (cleaned, changed) = strip(&existing);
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

pub(crate) fn remove_marked_rule(path: &Path) -> Result<bool, FcgError> {
    remove_stripped_block(path, |s| {
        strip_marked_block(s, FCG_RULE_START, FCG_RULE_END)
    })
}

pub(crate) fn remove_claude_allow(path: &Path) -> Result<bool, FcgError> {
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

/// A block is a start marker line paired with the next end marker line. An orphaned marker, or
/// one quoted in prose, must not take the user's text with it.
pub(crate) fn strip_marked_block(
    content: &str,
    start_marker: &str,
    end_marker: &str,
) -> (String, bool) {
    let mut offset = 0;
    let mut start = None;
    let mut block = None;
    for line in content.split_inclusive('\n') {
        let marker = line.trim_start_matches('\u{feff}').trim();
        if marker == start_marker {
            start = Some(offset);
        } else if marker == end_marker {
            if let Some(begin) = start {
                block = Some((begin, offset + line.len()));
                break;
            }
        }
        offset += line.len();
    }
    let Some((start_idx, end_idx)) = block else {
        return (content.to_owned(), false);
    };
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
