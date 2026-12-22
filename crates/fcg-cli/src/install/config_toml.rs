use std::fs;
use std::path::Path;

use fcg_core::FcgError;

use crate::install::fs_util::write_atomic;
use crate::install::rules::remove_stripped_block;

pub(crate) fn upsert_codex_toml(path: &Path, bin: &str) -> Result<(), FcgError> {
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
    check_only_fcg_changed(path, &existing, &out)?;
    write_atomic(path, out.as_bytes())
}

pub(crate) fn remove_codex_toml(path: &Path) -> Result<bool, FcgError> {
    let existing = fs::read_to_string(path)?;
    let (cleaned, changed) = strip_codex_fcg_section(&existing);
    if changed {
        check_only_fcg_changed(path, &existing, &cleaned)?;
    }
    remove_stripped_block(path, strip_codex_fcg_section)
}

/// The section is edited line by line to keep the user's comments, so prove nothing else moved.
fn check_only_fcg_changed(path: &Path, before: &str, after: &str) -> Result<(), FcgError> {
    let others = |raw: &str| {
        let mut table: toml::Table = toml::from_str(raw).ok()?;
        if let Some(servers) = table
            .get_mut("mcp_servers")
            .and_then(toml::Value::as_table_mut)
        {
            servers.remove("fcg");
            if servers.is_empty() {
                table.remove("mcp_servers");
            }
        }
        Some(table)
    };
    match (others(before), others(after)) {
        (Some(old), Some(new)) if old == new => Ok(()),
        _ => Err(FcgError::InvalidInput(format!(
            "{}: cannot edit this TOML safely; change `[mcp_servers.fcg]` by hand",
            path.display()
        ))),
    }
}

fn strip_codex_fcg_section(content: &str) -> (String, bool) {
    let mut out = String::with_capacity(content.len());
    let mut skipping = false;
    let mut changed = false;

    for line in content.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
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
