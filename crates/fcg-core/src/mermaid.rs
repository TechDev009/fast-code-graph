use std::collections::{HashMap, HashSet};

use crate::graph::GraphExport;
use crate::ids::SymbolId;

const MAX_MERMAID_NODES: usize = 100;
const MAX_MERMAID_EDGES: usize = 250;
const MAX_LABEL_CHARS: usize = 64;

fn is_bidi_or_control(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200E}'
                | '\u{200F}'
                | '\u{061C}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// Sanitizes arbitrary symbol names or file paths for safe use inside quoted Mermaid labels.
/// Blocks directive injection (`%%{...}%%`), HTML tags, quote breakouts, and bidi spoofing.
pub fn sanitize_mermaid_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_LABEL_CHARS));
    for c in raw.chars() {
        if out.chars().count() >= MAX_LABEL_CHARS {
            out.push('…');
            break;
        }
        if is_bidi_or_control(c) {
            out.push(' ');
            continue;
        }
        match c {
            '"' | '\'' | '`' | '<' | '>' | '[' | ']' | '{' | '}' | '(' | ')' | ';' | '#' | '%'
            | '|' => out.push(' '),
            other => out.push(other),
        }
    }
    let collapsed: String = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        "node".to_owned()
    } else {
        collapsed
    }
}

/// Renders a `GraphExport` as a compact, injection-safe Mermaid `flowchart LR` diagram.
/// When `file_level` is `true`, symbols are collapsed to their containing file nodes.
pub fn format_mermaid(
    export: &GraphExport,
    file_level: bool,
    max_nodes: usize,
    max_edges: usize,
) -> String {
    let node_cap = max_nodes.clamp(1, MAX_MERMAID_NODES);
    let edge_cap = max_edges.clamp(1, MAX_MERMAID_EDGES);

    let mut out = String::from("flowchart LR\n");
    let mut id_map: HashMap<SymbolId, String> = HashMap::new();
    let mut file_to_mid: HashMap<&str, String> = HashMap::new();
    let mut emitted_nodes = 0usize;
    let mut omitted_nodes = 0usize;

    for node in &export.nodes {
        if file_level {
            if let Some(existing) = file_to_mid.get(node.file.as_str()) {
                id_map.insert(node.id, existing.clone());
                continue;
            }
            if emitted_nodes >= node_cap {
                omitted_nodes += 1;
                continue;
            }
            let mid = format!("n{emitted_nodes}");
            emitted_nodes += 1;
            let label = sanitize_mermaid_label(&node.file);
            out.push_str(&format!("  {mid}[\"{label}\"]\n"));
            file_to_mid.insert(node.file.as_str(), mid.clone());
            id_map.insert(node.id, mid);
        } else {
            if emitted_nodes >= node_cap {
                omitted_nodes += 1;
                continue;
            }
            let mid = format!("n{emitted_nodes}");
            emitted_nodes += 1;
            let raw_label = if let Some(ref parent) = node.parent {
                format!("{parent}.{}", node.name)
            } else {
                node.name.clone()
            };
            let label = sanitize_mermaid_label(&raw_label);
            out.push_str(&format!("  {mid}[\"{label}\"]\n"));
            id_map.insert(node.id, mid);
        }
    }

    let mut seen_edges: HashSet<(&str, &str, bool)> = HashSet::new();
    let mut emitted_edges = 0usize;
    let mut omitted_edges = 0usize;

    for edge in &export.edges {
        let (Some(src), Some(dst)) = (id_map.get(&edge.source), id_map.get(&edge.target)) else {
            omitted_edges += 1;
            continue;
        };
        if src == dst {
            continue;
        }
        let dashed = edge.kind.contains("Type") || edge.kind == "ImportsType";
        if !seen_edges.insert((src.as_str(), dst.as_str(), dashed)) {
            continue;
        }
        if emitted_edges >= edge_cap {
            omitted_edges += 1;
            continue;
        }
        emitted_edges += 1;
        let arrow = if dashed { "-.->" } else { "-->" };
        out.push_str(&format!("  {src} {arrow} {dst}\n"));
    }

    if omitted_nodes > 0 || omitted_edges > 0 {
        out.push_str(&format!(
            "  %% omitted: {omitted_nodes} nodes, {omitted_edges} edges\n"
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GraphExportEdge, GraphExportNode};

    #[test]
    fn sanitize_mermaid_label_blocks_directives_and_bidi() {
        let hostile = "foo\"]\n%%{init:{'theme':'base'}}%%\nclick n0 \"evil\"\u{202E}";
        let clean = sanitize_mermaid_label(hostile);
        assert!(!clean.contains('"'));
        assert!(!clean.contains('['));
        assert!(!clean.contains(']'));
        assert!(!clean.contains('%'));
        assert!(!clean.contains('{'));
        assert!(!clean.contains('}'));
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\u{202E}'));
    }

    #[test]
    fn format_mermaid_collapses_file_level_and_caps_nodes() {
        let export = GraphExport {
            total_files: 2,
            total_symbols: 3,
            total_edges: 2,
            nodes: vec![
                GraphExportNode {
                    id: SymbolId(1),
                    name: "a".into(),
                    kind: "fn".into(),
                    file: "src/a.rs".into(),
                    line: 1,
                    parent: None,
                    signature: "fn a()".into(),
                    degree: 1,
                    is_seed: true,
                },
                GraphExportNode {
                    id: SymbolId(2),
                    name: "b".into(),
                    kind: "fn".into(),
                    file: "src/a.rs".into(),
                    line: 5,
                    parent: None,
                    signature: "fn b()".into(),
                    degree: 1,
                    is_seed: false,
                },
                GraphExportNode {
                    id: SymbolId(3),
                    name: "c".into(),
                    kind: "fn".into(),
                    file: "src/b.rs".into(),
                    line: 1,
                    parent: None,
                    signature: "fn c()".into(),
                    degree: 1,
                    is_seed: false,
                },
            ],
            edges: vec![
                GraphExportEdge {
                    source: SymbolId(1),
                    target: SymbolId(2),
                    kind: "Calls".into(),
                    confidence: 1,
                },
                GraphExportEdge {
                    source: SymbolId(2),
                    target: SymbolId(3),
                    kind: "Imports".into(),
                    confidence: 1,
                },
            ],
        };
        let diagram = format_mermaid(&export, true, 10, 10);
        assert!(diagram.starts_with("flowchart LR\n"));
        assert!(diagram.contains("n0[\"src/a.rs\"]"));
        assert!(diagram.contains("n1[\"src/b.rs\"]"));
        assert!(diagram.contains("n0 --> n1"));
        assert!(!diagram.contains("n0 --> n0"));
    }
}
