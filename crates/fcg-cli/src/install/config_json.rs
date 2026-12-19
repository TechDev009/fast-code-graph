use std::fs;
use std::path::Path;

use fcg_core::FcgError;
use serde_json::{json, Map, Value};

use crate::install::fs_util::write_atomic;

pub(crate) fn read_json_object(path: &Path) -> Result<Map<String, Value>, FcgError> {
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

pub(crate) fn write_json_object(path: &Path, root: Map<String, Value>) -> Result<(), FcgError> {
    let mut out = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| FcgError::InvalidInput(format!("failed to serialize JSON: {e}")))?;
    out.push('\n');
    write_atomic(path, out.as_bytes())
}

pub(crate) fn upsert_json_mcp(path: &Path, bin: &str) -> Result<(), FcgError> {
    upsert_json_key_mcp(path, "mcpServers", bin)
}

pub(crate) fn upsert_claude_local_mcp(
    path: &Path,
    repo_root: &Path,
    bin: &str,
) -> Result<(), FcgError> {
    let mut root = read_json_object(path)?;
    let projects = root
        .entry("projects".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(projects_obj) = projects.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`projects` in {} is not a JSON object",
            path.display()
        )));
    };
    let repo_key = repo_root.to_string_lossy().into_owned();
    let project_entry = projects_obj
        .entry(repo_key.clone())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(project_obj) = project_entry.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`projects.{repo_key}` in {} is not a JSON object",
            path.display()
        )));
    };
    let servers = project_obj
        .entry("mcpServers".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(FcgError::InvalidInput(format!(
            "`projects.{repo_key}.mcpServers` in {} is not a JSON object",
            path.display()
        )));
    };
    servers_obj.insert(
        "fcg".to_owned(),
        json!({ "command": bin, "args": ["mcp", "."] }),
    );
    write_json_object(path, root)
}

pub(crate) fn remove_claude_local_mcp(path: &Path, repo_root: &Path) -> Result<bool, FcgError> {
    let mut root = read_json_object(path)?;
    let repo_key = repo_root.to_string_lossy().into_owned();
    let removed = root
        .get_mut("projects")
        .and_then(Value::as_object_mut)
        .and_then(|projects| projects.get_mut(&repo_key))
        .and_then(Value::as_object_mut)
        .and_then(|proj| proj.get_mut("mcpServers"))
        .and_then(Value::as_object_mut)
        .is_some_and(|servers| servers.remove("fcg").is_some());
    if !removed {
        return Ok(false);
    }
    write_json_object(path, root)?;
    Ok(true)
}

/// Rewrites the whole entry, so auto-approval keys written by earlier versions are dropped.
pub(crate) fn upsert_json_key_mcp(path: &Path, top_key: &str, bin: &str) -> Result<(), FcgError> {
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

pub(crate) fn upsert_zed_settings(path: &Path, bin: &str) -> Result<(), FcgError> {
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

pub(crate) fn upsert_continue_project_mcp(path: &Path, bin: &str) -> Result<(), FcgError> {
    let mut obj = Map::new();
    obj.insert("name".to_owned(), Value::String("fcg".to_owned()));
    obj.insert("command".to_owned(), Value::String(bin.to_owned()));
    obj.insert("args".to_owned(), json!(["mcp", "."]));
    write_json_object(path, obj)
}

pub(crate) fn upsert_continue_global_config(path: &Path, bin: &str) -> Result<(), FcgError> {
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

pub(crate) fn remove_continue_global_config(path: &Path) -> Result<bool, FcgError> {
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

pub(crate) fn upsert_vscode_mcp(path: &Path, bin: &str) -> Result<(), FcgError> {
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

pub(crate) fn upsert_opencode_json(path: &Path, bin: &str) -> Result<(), FcgError> {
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

pub(crate) fn remove_json_key_mcp(path: &Path, top_key: &str) -> Result<bool, FcgError> {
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
