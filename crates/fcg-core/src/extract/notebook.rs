use serde_json::Value;

use crate::ir::{Lang, ParsedFile};

const MAX_NOTEBOOK_CELLS: usize = 512;
const MAX_NOTEBOOK_CODE_BYTES: usize = 2 * 1024 * 1024;

/// Returns `true` when `rel_path` targets a Jupyter notebook (`.ipynb`).
pub(crate) fn is_notebook_path(rel_path: &str) -> bool {
    rel_path.to_ascii_lowercase().ends_with(".ipynb")
}

/// Extracts Python symbols, imports, and calls from code cells inside a `.ipynb` notebook.
/// Completely ignores cell `outputs` and `metadata` so base64 plots never bloat indexes.
pub(crate) fn extract_notebook(bytes: &[u8]) -> ParsedFile {
    let Ok(doc) = serde_json::from_slice::<Value>(bytes) else {
        return ParsedFile::empty(Lang::Python, bytes);
    };
    let Some(cells) = doc.get("cells").and_then(Value::as_array) else {
        return ParsedFile::empty(Lang::Python, bytes);
    };

    let mut combined = String::new();
    for cell in cells.iter().take(MAX_NOTEBOOK_CELLS) {
        if cell.get("cell_type").and_then(Value::as_str) != Some("code") {
            continue;
        }
        let Some(source) = cell.get("source") else {
            continue;
        };
        if !combined.is_empty() && combined.len() + 2 <= MAX_NOTEBOOK_CODE_BYTES {
            combined.push_str("\n\n");
        }
        match source {
            Value::String(s) => {
                if !push_bounded(&mut combined, s, MAX_NOTEBOOK_CODE_BYTES) {
                    break;
                }
            }
            Value::Array(lines) => {
                let mut hit_cap = false;
                for line in lines {
                    if let Some(s) = line.as_str() {
                        if !push_bounded(&mut combined, s, MAX_NOTEBOOK_CODE_BYTES) {
                            hit_cap = true;
                            break;
                        }
                    }
                }
                if hit_cap {
                    break;
                }
            }
            _ => {}
        }
    }

    if combined.trim().is_empty() {
        return ParsedFile::empty(Lang::Python, bytes);
    }
    super::polyglot::extract_polyglot(Lang::Python, combined.as_bytes())
}

fn push_bounded(out: &mut String, chunk: &str, cap: usize) -> bool {
    if out.len().saturating_add(chunk.len()) > cap {
        return false;
    }
    out.push_str(chunk);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::extract_file;
    use serde_json::json;

    #[test]
    fn extracts_code_cells_and_ignores_outputs_and_markdown() {
        let huge_output = "A".repeat(4096);
        let nb = json!({
            "nbformat": 4,
            "cells": [
                { "cell_type": "markdown", "source": ["# Heading\n", "def fake_fn(): pass\n"] },
                {
                    "cell_type": "code",
                    "source": ["import numpy as np\n", "def load_data(path):\n", "    return np.load(path)\n"],
                    "outputs": [{ "output_type": "display_data", "data": { "image/png": huge_output } }]
                },
                {
                    "cell_type": "code",
                    "source": "def train_model(x):\n    return load_data(x)\n",
                    "outputs": []
                }
            ]
        })
        .to_string();
        let pf = extract_file("analysis/demo.ipynb", nb.as_bytes(), true);
        assert_eq!(pf.lang, Lang::Python);
        let names: Vec<&str> = pf.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"load_data"));
        assert!(names.contains(&"train_model"));
        assert!(!names.contains(&"fake_fn"));
        assert!(pf.imports.iter().any(|i| i.specifier == "numpy"));
    }

    #[test]
    fn malformed_json_returns_empty_without_panic() {
        let pf = extract_file("broken.ipynb", b"{not valid json", true);
        assert!(pf.symbols.is_empty());
        assert!(pf.imports.is_empty());
    }

    #[test]
    fn cell_cap_bounds_extraction() {
        let cells: Vec<Value> = (0..(MAX_NOTEBOOK_CELLS + 20))
            .map(|i| {
                json!({
                    "cell_type": "code",
                    "source": [format!("def fn_{i}():\n"), format!("    return {i}\n")]
                })
            })
            .collect();
        let nb = json!({ "cells": cells }).to_string();
        let pf = extract_notebook(nb.as_bytes());
        assert_eq!(pf.symbols.len(), MAX_NOTEBOOK_CELLS);
        assert!(pf.symbols.iter().any(|s| s.name == "fn_0"));
        assert!(!pf
            .symbols
            .iter()
            .any(|s| s.name == format!("fn_{}", MAX_NOTEBOOK_CELLS + 5)));
    }
}
