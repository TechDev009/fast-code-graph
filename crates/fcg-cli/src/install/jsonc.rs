//! Edits a JSON config in place, so comments, order and layout that are not fcg's survive.
//! Editors such as Zed and VS Code write comments into these files.

use std::path::Path;

use fcg_core::FcgError;
use jsonc_parser::cst::{CstArray, CstInputValue, CstObject, CstRootNode};
use jsonc_parser::{parse_to_serde_value, ParseOptions};
use serde_json::{Map, Value};

const BOM: char = '\u{feff}';

const OPTIONS: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_extended_string_escapes: false,
    allow_non_finite_numbers: false,
};

/// The top-level object of `raw`; a file holding nothing but comments counts as empty.
pub(crate) fn parse(path: &Path, raw: &str) -> Result<Map<String, Value>, FcgError> {
    let parsed: Value = parse_to_serde_value(raw.trim_start_matches(BOM), &OPTIONS)
        .map_err(|e| invalid(path, &format!("invalid JSON: {e}")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err(invalid(path, "must contain a JSON object at top level")),
    }
}

/// `raw` with its object changed into `wanted`, touching only what differs.
pub(crate) fn rewrite(
    path: &Path,
    raw: &str,
    wanted: &Map<String, Value>,
) -> Result<String, FcgError> {
    let current = parse(path, raw)?;
    let body = raw.trim_start_matches(BOM);
    let unsafe_edit = || invalid(path, "cannot edit this file safely; change it by hand");
    let root = CstRootNode::parse(body, &OPTIONS).map_err(|_| unsafe_edit())?;
    let object = root.object_value_or_create().ok_or_else(unsafe_edit)?;
    sync_object(&object, &current, wanted);
    let mut out = root.to_string();
    // Duplicate keys and the like would make the edit land somewhere other than intended.
    if parse(path, &out)? != *wanted {
        return Err(unsafe_edit());
    }
    if body.len() != raw.len() {
        out.insert(0, BOM);
    }
    Ok(out)
}

fn sync_object(object: &CstObject, current: &Map<String, Value>, wanted: &Map<String, Value>) {
    for key in current.keys().filter(|key| !wanted.contains_key(*key)) {
        if let Some(prop) = object.get(key) {
            prop.remove();
        }
    }
    for (key, value) in wanted {
        let before = current.get(key);
        if before == Some(value) {
            continue;
        }
        let Some(prop) = object.get(key) else {
            object.append(key, input(value));
            continue;
        };
        let node = prop.value();
        match (before, value) {
            (Some(Value::Object(old)), Value::Object(new)) => {
                if let Some(child) = node.and_then(|n| n.as_object()) {
                    sync_object(&child, old, new);
                    continue;
                }
            }
            (Some(Value::Array(old)), Value::Array(new)) => {
                if let Some(child) = node.and_then(|n| n.as_array()) {
                    sync_array(&child, old, new);
                    continue;
                }
            }
            _ => {}
        }
        prop.set_value(input(value));
    }
}

/// Keeps the elements that survive in order, drops the others and appends the rest.
fn sync_array(array: &CstArray, current: &[Value], wanted: &[Value]) {
    let mut kept = 0;
    for (element, value) in array.elements().into_iter().zip(current) {
        if wanted.get(kept) == Some(value) {
            kept += 1;
        } else {
            element.remove();
        }
    }
    for value in wanted.iter().skip(kept) {
        array.append(input(value));
    }
}

fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(items) => CstInputValue::Array(items.iter().map(input).collect()),
        Value::Object(map) => {
            CstInputValue::Object(map.iter().map(|(k, v)| (k.clone(), input(v))).collect())
        }
    }
}

fn invalid(path: &Path, why: &str) -> FcgError {
    FcgError::InvalidInput(format!("{}: {why}", path.display()))
}
