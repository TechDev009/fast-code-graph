use crate::client::LspClient;
use crate::error::LspError;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

fn position(location: &Value) -> Option<Value> {
    let line = location["line"].as_u64()?.checked_sub(1)?;
    let character = location["offset"].as_u64()?.checked_sub(1)?;
    Some(json!({"line":line,"character":character}))
}

// The TypeScript server can send syntax and semantics as separate, unversioned
// publications. Its read-only sync queries give one answer for the current buffer.
pub(super) fn diagnostics(client: &LspClient, file: &Path) -> Result<Vec<Value>, LspError> {
    let version = client.document_version(file);
    let mut items = Vec::new();
    for command in ["syntacticDiagnosticsSync", "semanticDiagnosticsSync"] {
        let result=client.request("workspace/executeCommand",json!({
            "command":"typescript.tsserverRequest",
            "arguments":[command,{"file":file,"includeLinePosition":true},{"expectsResult":true}]
        }),Duration::from_secs(12))?;
        if result["success"] != true || client.document_version(file) != version {
            return Err(LspError::Protocol(
                "TypeScript diagnostics superseded or unavailable".into(),
            ));
        }
        let body = result["body"]
            .as_array()
            .ok_or_else(|| LspError::Protocol("invalid TypeScript diagnostic response".into()))?;
        for item in body.iter().take(200) {
            let (Some(start), Some(end)) = (
                position(&item["startLocation"]),
                position(&item["endLocation"]),
            ) else {
                continue;
            };
            let severity = match item["category"].as_str() {
                Some("warning") => 2,
                Some("suggestion") => 4,
                Some("message") => 3,
                _ => 1,
            };
            items.push(json!({"range":{"start":start,"end":end},"code":item["code"],"message":item["message"],"severity":severity,"source":"ts"}));
        }
    }
    Ok(items)
}
