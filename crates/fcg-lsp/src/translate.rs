use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::registry::LspLanguage;
use crate::security::{file_uri_to_path, path_to_unix_string, sanitize_text};

/// Compact, token-efficient 1-indexed code location returned by LSP definition/references.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspLocation {
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    /// `true` when the location resolves outside the workspace root (e.g. stdlib or `node_modules`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub external: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Compact hover response with resolved type signature / documentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspHover {
    pub contents: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
}

/// Compact diagnostic entry (1-indexed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub severity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub message: String,
}

/// Compact document symbol entry (1-indexed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspSymbol {
    pub name: String,
    pub kind: String,
    pub path: String,
    pub line: u32,
    pub end_line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Direction for LSP call hierarchy queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallDirection {
    Incoming,
    Outgoing,
}

impl CallDirection {
    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("outgoing") {
            Self::Outgoing
        } else {
            Self::Incoming
        }
    }
}

/// Compact call hierarchy edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspCallEdge {
    pub name: String,
    pub kind: String,
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub call_sites: Vec<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub external: bool,
}

/// Status of a single language server in the broker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspServerStatus {
    pub language: LspLanguage,
    pub server_name: String,
    pub available: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
    pub unhealthy: bool,
}

/// Full broker status report for a workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspStatusReport {
    pub workspace_root: String,
    pub active_servers: usize,
    pub max_servers: usize,
    pub servers: Vec<LspServerStatus>,
}

/// Normalizes an LSP `file://` URI into `(display_path, is_external)`.
pub fn normalize_uri_path(canonical_root: &Path, uri: &str) -> Option<(String, bool)> {
    let raw_path = file_uri_to_path(uri)?;
    let resolved = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
    if let Ok(rel) = resolved.strip_prefix(canonical_root) {
        Some((path_to_unix_string(rel), false))
    } else {
        Some((sanitize_text(&resolved.to_string_lossy()), true))
    }
}

/// Translates an LSP `Location | Location[] | LocationLink[] | null` response into deduplicated,
/// capped 1-indexed `LspLocation` entries.
pub fn parse_locations(canonical_root: &Path, value: &Value, limit: usize) -> Vec<LspLocation> {
    let cap = limit.max(1);
    let items: Vec<&Value> = match value {
        Value::Null => return Vec::new(),
        Value::Array(arr) => arr.iter().collect(),
        Value::Object(_) => vec![value],
        _ => return Vec::new(),
    };

    let mut seen: HashSet<(String, u32, u32)> = HashSet::new();
    let mut out = Vec::new();

    for item in items {
        if out.len() >= cap {
            break;
        }
        let Some(loc) = parse_single_location(canonical_root, item) else {
            continue;
        };
        let key = (loc.path.clone(), loc.line, loc.col);
        if seen.insert(key) {
            out.push(loc);
        }
    }

    out
}

fn parse_single_location(canonical_root: &Path, item: &Value) -> Option<LspLocation> {
    // Support both Location (`uri` + `range`) and LocationLink (`targetUri` + `targetSelectionRange`/`targetRange`).
    let (uri, range) = if let Some(u) = item.get("uri").and_then(Value::as_str) {
        (u, item.get("range")?)
    } else {
        let u = item.get("targetUri").and_then(Value::as_str)?;
        let r = item
            .get("targetSelectionRange")
            .or_else(|| item.get("targetRange"))?;
        (u, r)
    };

    let (path, external) = normalize_uri_path(canonical_root, uri)?;
    let (line, col, end_line, end_col) = parse_range_1indexed(range)?;
    Some(LspLocation {
        path,
        line,
        col,
        end_line,
        end_col,
        external,
    })
}

fn parse_range_1indexed(range: &Value) -> Option<(u32, u32, u32, u32)> {
    let start = range.get("start")?;
    let end = range.get("end")?;
    let s_line = start.get("line")?.as_u64()? as u32;
    let s_col = start.get("character")?.as_u64()? as u32;
    let e_line = end.get("line")?.as_u64()? as u32;
    let e_col = end.get("character")?.as_u64()? as u32;
    Some((
        s_line.saturating_add(1),
        s_col.saturating_add(1),
        e_line.saturating_add(1),
        e_col.saturating_add(1),
    ))
}

/// Translates an LSP `Hover | null` response into a sanitized `LspHover`.
pub fn parse_hover(value: &Value) -> Option<LspHover> {
    if value.is_null() {
        return None;
    }
    let contents_val = value.get("contents")?;
    let text = extract_hover_contents(contents_val);
    let cleaned = sanitize_text(text.trim());
    if cleaned.is_empty() {
        return None;
    }
    let (line, end_line) = value
        .get("range")
        .and_then(parse_range_1indexed)
        .map(|(sl, _, el, _)| (Some(sl), Some(el)))
        .unwrap_or((None, None));
    Some(LspHover {
        contents: cleaned,
        line,
        end_line,
    })
}

fn extract_hover_contents(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Value::Array(arr) => arr
            .iter()
            .map(extract_hover_contents)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

/// Translates an array of raw LSP `Diagnostic` JSON values into compact `LspDiagnostic` entries.
pub fn parse_diagnostics(
    display_path: &str,
    items: &[Value],
    severity_filter: Option<&str>,
    limit: usize,
) -> Vec<LspDiagnostic> {
    let cap = limit.max(1);
    let filter_norm = severity_filter.map(|s| s.trim().to_ascii_lowercase());
    let mut out = Vec::new();

    for item in items {
        if out.len() >= cap {
            break;
        }
        let Some(range) = item.get("range") else {
            continue;
        };
        let Some((line, col, end_line, end_col)) = parse_range_1indexed(range) else {
            continue;
        };
        let sev_num = item.get("severity").and_then(Value::as_u64).unwrap_or(1);
        let severity = match sev_num {
            1 => "error",
            2 => "warning",
            3 => "info",
            4 => "hint",
            _ => "error",
        };
        if let Some(ref f) = filter_norm {
            if f != "all" && f != severity {
                continue;
            }
        }
        let message = item
            .get("message")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .unwrap_or_default();
        let code = item.get("code").and_then(|c| match c {
            Value::String(s) => Some(sanitize_text(s)),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
        let source = item
            .get("source")
            .and_then(Value::as_str)
            .map(sanitize_text);

        out.push(LspDiagnostic {
            path: display_path.to_owned(),
            line,
            col,
            end_line,
            end_col,
            severity: severity.to_owned(),
            code,
            source,
            message,
        });
    }

    out
}

/// Translates `DocumentSymbol[]` or `SymbolInformation[]` into flat compact `LspSymbol` entries.
pub fn parse_document_symbols(display_path: &str, value: &Value, limit: usize) -> Vec<LspSymbol> {
    let cap = limit.max(1);
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_symbols(display_path, arr, None, cap, &mut out);
    out
}

fn collect_symbols(
    display_path: &str,
    arr: &[Value],
    parent: Option<&str>,
    cap: usize,
    out: &mut Vec<LspSymbol>,
) {
    for item in arr {
        if out.len() >= cap {
            return;
        }
        let Some(raw_name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let clean_name = sanitize_text(raw_name);
        let full_name = match parent {
            Some(p) => format!("{p}.{clean_name}"),
            None => clean_name,
        };
        let kind_num = item.get("kind").and_then(Value::as_u64).unwrap_or(0);
        let kind = symbol_kind_name(kind_num).to_owned();
        let range = item
            .get("range")
            .or_else(|| item.get("location").and_then(|l| l.get("range")));
        let (line, end_line) = range
            .and_then(parse_range_1indexed)
            .map(|(sl, _, el, _)| (sl, el))
            .unwrap_or((1, 1));
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.trim().is_empty());

        out.push(LspSymbol {
            name: full_name.clone(),
            kind,
            path: display_path.to_owned(),
            line,
            end_line,
            detail,
        });

        if let Some(children) = item.get("children").and_then(Value::as_array) {
            collect_symbols(display_path, children, Some(&full_name), cap, out);
        }
    }
}

/// Direction for LSP type hierarchy queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TypeDirection {
    Supertypes,
    Subtypes,
}

impl TypeDirection {
    pub fn parse(s: &str) -> Self {
        let norm = s.trim();
        if norm.eq_ignore_ascii_case("subtypes") || norm.eq_ignore_ascii_case("sub") {
            Self::Subtypes
        } else {
            Self::Supertypes
        }
    }
}

/// Compact type hierarchy item (1-indexed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspTypeHierarchyItem {
    pub name: String,
    pub kind: String,
    pub path: String,
    pub line: u32,
    pub col: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub external: bool,
}

fn parse_hierarchy_base(
    canonical_root: &Path,
    item: &Value,
) -> Option<(String, String, String, u32, u32, bool)> {
    let name = sanitize_text(item.get("name").and_then(Value::as_str)?);
    let uri = item.get("uri").and_then(Value::as_str)?;
    let (path, external) = normalize_uri_path(canonical_root, uri)?;
    let range = item.get("selectionRange").or_else(|| item.get("range"));
    let (line, col) = range
        .and_then(parse_range_1indexed)
        .map(|(sl, sc, _, _)| (sl, sc))
        .unwrap_or((1, 1));
    let kind_num = item.get("kind").and_then(Value::as_u64).unwrap_or(0);
    Some((
        name,
        symbol_kind_name(kind_num).to_owned(),
        path,
        line,
        col,
        external,
    ))
}

/// Translates `CallHierarchyIncomingCall[]` or `CallHierarchyOutgoingCall[]`.
pub fn parse_call_hierarchy(
    canonical_root: &Path,
    value: &Value,
    direction: CallDirection,
    limit: usize,
) -> Vec<LspCallEdge> {
    let cap = limit.max(1);
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let field = match direction {
        CallDirection::Incoming => "from",
        CallDirection::Outgoing => "to",
    };

    let mut out = Vec::new();
    for entry in arr {
        if out.len() >= cap {
            break;
        }
        let Some(item) = entry.get(field) else {
            continue;
        };
        let Some((name, kind, path, line, col, external)) =
            parse_hierarchy_base(canonical_root, item)
        else {
            continue;
        };
        let call_sites: Vec<u32> = entry
            .get("fromRanges")
            .and_then(Value::as_array)
            .map(|ranges| {
                ranges
                    .iter()
                    .filter_map(parse_range_1indexed)
                    .map(|(sl, _, _, _)| sl)
                    .collect()
            })
            .unwrap_or_default();

        out.push(LspCallEdge {
            name,
            kind,
            path,
            line,
            col,
            call_sites,
            external,
        });
    }

    out
}

fn collect_capped<T>(
    value: &Value,
    limit: usize,
    mut f: impl FnMut(&Value) -> Option<T>,
) -> Vec<T> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    arr.iter().filter_map(&mut f).take(limit.max(1)).collect()
}

/// Translates `TypeHierarchyItem[] | null` returned by `typeHierarchy/supertypes` or `subtypes`.
pub fn parse_type_hierarchy(
    canonical_root: &Path,
    value: &Value,
    limit: usize,
) -> Vec<LspTypeHierarchyItem> {
    collect_capped(value, limit, |item| {
        let (name, kind, path, line, col, external) = parse_hierarchy_base(canonical_root, item)?;
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.trim().is_empty());
        Some(LspTypeHierarchyItem {
            name,
            kind,
            path,
            line,
            col,
            detail,
            external,
        })
    })
}

fn symbol_kind_name(kind: u64) -> &'static str {
    match kind {
        1 => "file",
        2 => "module",
        3 => "namespace",
        4 => "package",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "fn",
        13 => "var",
        14 => "const",
        22 => "enum_member",
        23 => "struct",
        24 => "event",
        25 => "operator",
        26 => "type_param",
        _ => "symbol",
    }
}

/// Compact completion item returned by `textDocument/completion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspCompletionItem {
    pub label: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insert_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_text: Option<String>,
}

/// Parameter entry inside an `LspSignatureInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspSignatureParameter {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation: Option<String>,
}

/// Single overload signature returned by `textDocument/signatureHelp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspSignatureInfo {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<LspSignatureParameter>,
}

/// Active signature help payload returned by `textDocument/signatureHelp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspSignatureHelp {
    pub signatures: Vec<LspSignatureInfo>,
    pub active_signature: usize,
    pub active_parameter: usize,
}

fn completion_kind_name(kind: u64) -> &'static str {
    match kind {
        1 => "text",
        2 => "method",
        3 => "function",
        4 => "constructor",
        5 => "field",
        6 => "variable",
        7 => "class",
        8 => "interface",
        9 => "module",
        10 => "property",
        11 => "unit",
        12 => "value",
        13 => "enum",
        14 => "keyword",
        15 => "snippet",
        16 => "color",
        17 => "file",
        18 => "reference",
        19 => "folder",
        20 => "enum_member",
        21 => "constant",
        22 => "struct",
        23 => "event",
        24 => "operator",
        25 => "type_param",
        _ => "text",
    }
}

fn extract_markup_doc(val: Option<&Value>) -> Option<String> {
    let raw = match val? {
        Value::String(s) => s.as_str(),
        Value::Object(map) => map.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    let clean = sanitize_text(raw.trim());
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Translates an LSP `CompletionItem[] | CompletionList | null` response into compact items.
pub fn parse_completions(value: &Value, limit: usize) -> Vec<LspCompletionItem> {
    let cap = limit.max(1);
    let items: &[Value] = match value {
        Value::Array(arr) => arr.as_slice(),
        Value::Object(map) => map
            .get("items")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
        _ => return Vec::new(),
    };

    let mut out = Vec::with_capacity(items.len().min(cap));
    for item in items {
        if out.len() >= cap {
            break;
        }
        let Some(raw_label) = item.get("label").and_then(Value::as_str) else {
            continue;
        };
        let label = sanitize_text(raw_label);
        if label.is_empty() {
            continue;
        }
        let kind_num = item.get("kind").and_then(Value::as_u64).unwrap_or(1);
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.trim().is_empty());
        let documentation = extract_markup_doc(item.get("documentation"));
        let insert_text = item
            .get("textEdit")
            .and_then(|te| te.get("newText"))
            .and_then(Value::as_str)
            .or_else(|| item.get("insertText").and_then(Value::as_str))
            .map(sanitize_text)
            .filter(|s| !s.is_empty() && s != &label);
        let sort_text = item
            .get("sortText")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty());
        let filter_text = item
            .get("filterText")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty() && s != &label);

        out.push(LspCompletionItem {
            label,
            kind: completion_kind_name(kind_num).to_owned(),
            detail,
            documentation,
            insert_text,
            sort_text,
            filter_text,
        });
    }
    out
}

fn slice_utf16(text: &str, start_u16: usize, end_u16: usize) -> Option<String> {
    if start_u16 >= end_u16 {
        return None;
    }
    let mut byte_start = None;
    let mut byte_end = None;
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos == start_u16 {
            byte_start = Some(byte_idx);
        }
        u16_pos += ch.len_utf16();
        if u16_pos == end_u16 {
            byte_end = Some(byte_idx + ch.len_utf8());
            break;
        }
    }
    if byte_end.is_none() && u16_pos >= end_u16 {
        byte_end = Some(text.len());
    }
    match (byte_start, byte_end) {
        (Some(s), Some(e)) if s < e => Some(text[s..e].to_owned()),
        _ => None,
    }
}

/// Translates an LSP `SignatureHelp | null` response into a sanitized `LspSignatureHelp`.
pub fn parse_signature_help(value: &Value) -> Option<LspSignatureHelp> {
    if value.is_null() {
        return None;
    }
    let raw_sigs = value.get("signatures").and_then(Value::as_array)?;
    let mut signatures = Vec::new();
    for sig in raw_sigs.iter().take(8) {
        let Some(raw_label) = sig.get("label").and_then(Value::as_str) else {
            continue;
        };
        let label = sanitize_text(raw_label);
        if label.is_empty() {
            continue;
        }
        let documentation = extract_markup_doc(sig.get("documentation"));
        let mut parameters = Vec::new();
        if let Some(raw_params) = sig.get("parameters").and_then(Value::as_array) {
            for param in raw_params.iter().take(32) {
                let param_label = match param.get("label") {
                    Some(Value::String(s)) => Some(sanitize_text(s)),
                    Some(Value::Array(pair)) if pair.len() == 2 => {
                        let start = pair[0].as_u64().map(|n| n as usize);
                        let end = pair[1].as_u64().map(|n| n as usize);
                        match (start, end) {
                            (Some(s), Some(e)) => {
                                slice_utf16(raw_label, s, e).map(|p| sanitize_text(&p))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some(pl) = param_label.filter(|s| !s.is_empty()) {
                    parameters.push(LspSignatureParameter {
                        label: pl,
                        documentation: extract_markup_doc(param.get("documentation")),
                    });
                }
            }
        }
        signatures.push(LspSignatureInfo {
            label,
            documentation,
            parameters,
        });
    }
    if signatures.is_empty() {
        return None;
    }
    let active_signature = value
        .get("activeSignature")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).min(signatures.len().saturating_sub(1)))
        .unwrap_or(0);
    let active_parameter = value
        .get("activeParameter")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);
    Some(LspSignatureHelp {
        signatures,
        active_signature,
        active_parameter,
    })
}

/// Compact 1-indexed text edit returned by `textDocument/formatting`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspTextEdit {
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub new_text: String,
}

/// Translates an LSP `TextEdit[] | null` response into 1-indexed `LspTextEdit` entries.
pub fn parse_text_edits(value: &Value) -> Vec<LspTextEdit> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(range) = item.get("range") else {
            continue;
        };
        let Some((line, col, end_line, end_col)) = parse_range_1indexed(range) else {
            continue;
        };
        let Some(new_text) = item.get("newText").and_then(Value::as_str) else {
            continue;
        };
        out.push(LspTextEdit {
            line,
            col,
            end_line,
            end_col,
            new_text: new_text.to_owned(),
        });
    }
    out
}

/// Compact code action (Quick Fix / Refactor) returned by `textDocument/codeAction`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspCodeAction {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_preferred: bool,
    pub edits: Vec<LspTextEdit>,
}

fn uri_matches_canonical_file(uri: &str, canonical_file: &Path) -> bool {
    let Some(raw_path) = file_uri_to_path(uri) else {
        return false;
    };
    let resolved = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
    resolved == canonical_file
}

fn extract_single_file_edits(edit: &Value, canonical_file: &Path) -> Option<Vec<LspTextEdit>> {
    let mut edits = Vec::new();
    if let Some(doc_changes) = edit.get("documentChanges").and_then(Value::as_array) {
        for change in doc_changes {
            // Reject file create/rename/delete resource operations.
            if change.get("kind").is_some() {
                return None;
            }
            let uri = change
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)?;
            if !uri_matches_canonical_file(uri, canonical_file) {
                return None;
            }
            if let Some(raw_edits) = change.get("edits") {
                edits.extend(parse_text_edits(raw_edits));
            }
        }
        return if edits.is_empty() { None } else { Some(edits) };
    }
    if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
        for (uri, raw_edits) in changes {
            if !uri_matches_canonical_file(uri, canonical_file) {
                return None;
            }
            edits.extend(parse_text_edits(raw_edits));
        }
        return if edits.is_empty() { None } else { Some(edits) };
    }
    None
}

/// Translates an LSP `(Command | CodeAction)[] | null` response into single-file `LspCodeAction` entries.
pub fn parse_code_actions(
    canonical_file: &Path,
    value: &Value,
    limit: usize,
) -> Vec<LspCodeAction> {
    let mut out = collect_capped(value, limit, |item| {
        let title = sanitize_text(item.get("title").and_then(Value::as_str)?);
        if title.is_empty() {
            return None;
        }
        let edits = extract_single_file_edits(item.get("edit")?, canonical_file)?;
        let kind = item
            .get("kind")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty());
        let is_preferred = item
            .get("isPreferred")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Some(LspCodeAction {
            title,
            kind,
            is_preferred,
            edits,
        })
    });
    out.sort_by_key(|action| !action.is_preferred);
    out
}

/// Formats locations as compact, token-efficient lines.
pub fn format_locations(header: &str, locs: &[LspLocation]) -> String {
    if locs.is_empty() {
        return format!("{header}: 0 results\n");
    }
    let mut out = format!("{header} ({}):\n", locs.len());
    for loc in locs {
        let ext = if loc.external { " [external]" } else { "" };
        out.push_str(&format!("  {}:{}:{}{ext}\n", loc.path, loc.line, loc.col));
    }
    out
}

/// Formats diagnostics as compact lines.
pub fn format_diagnostics(path: &str, diags: &[LspDiagnostic]) -> String {
    if diags.is_empty() {
        return format!("diagnostics {path}: clean (0)\n");
    }
    let mut out = format!("diagnostics {path} ({}):\n", diags.len());
    for d in diags {
        let code = d
            .code
            .as_deref()
            .map(|c| format!(" [{c}]"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  {}:{}:{} {}{code}: {}\n",
            d.path, d.line, d.col, d.severity, d.message
        ));
    }
    out
}

/// Formats symbols as compact lines.
pub fn format_symbols(path: &str, syms: &[LspSymbol]) -> String {
    if syms.is_empty() {
        return format!("symbols {path}: 0\n");
    }
    let mut out = format!("symbols {path} ({}):\n", syms.len());
    for s in syms {
        out.push_str(&format!(
            "  L{}-{} {} {}\n",
            s.line, s.end_line, s.kind, s.name
        ));
    }
    out
}

/// Formats broker status as compact text.
pub fn format_status(report: &LspStatusReport) -> String {
    let mut out = format!(
        "fcg lsp status: root={} active={}/{}\n",
        report.workspace_root, report.active_servers, report.max_servers
    );
    for s in &report.servers {
        let state = if s.unhealthy {
            "unhealthy"
        } else if s.running {
            "running"
        } else if s.available {
            "available"
        } else {
            "missing"
        };
        let extra = s
            .binary_path
            .as_deref()
            .or(s.install_hint.as_deref())
            .unwrap_or("");
        out.push_str(&format!(
            "  {:<10} {:<26} {:<10} {extra}\n",
            s.language.as_str(),
            s.server_name,
            state
        ));
    }
    out
}
