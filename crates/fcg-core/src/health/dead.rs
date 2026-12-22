//! Symbols nothing refers to.

use crate::config::build_globset;
use crate::graph::CodeGraph;
use crate::graph::EdgeKind;
use crate::ids::SymbolId;
use crate::ir::SymbolKind;
use crate::ir::SYM_FLAG_EXPORTED;
use crate::ir::SYM_FLAG_IS_TEST;
use crate::FcgError;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct DeadSymbol {
    pub path: String,
    pub name: String,
    pub kind: SymbolKind,
    pub line_start: u32,
    pub line_end: u32,
    pub exported: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeadCodeResult {
    pub scanned_symbols: usize,
    pub total_dead: usize,
    pub truncated: bool,
    pub symbols: Vec<DeadSymbol>,
}

fn is_entrypoint_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "main"
            | "init"
            | "new"
            | "default"
            | "drop"
            | "fmt"
            | "from"
            | "into"
            | "try_from"
            | "try_into"
            | "clone"
            | "eq"
            | "ne"
            | "cmp"
            | "partial_cmp"
            | "hash"
            | "serialize"
            | "deserialize"
            | "index"
            | "render"
            | "constructor"
            | "setup"
            | "teardown"
            | "__init__"
            | "__new__"
            | "__str__"
            | "__repr__"
            | "__call__"
            | "__enter__"
            | "__exit__"
    )
}

/// Finds non-test symbols with zero incoming non-`Contains` edges from other symbols.
pub fn find_dead_symbols(
    graph: &CodeGraph,
    ignore_patterns: &[String],
    exported_only: bool,
    limit: usize,
) -> Result<DeadCodeResult, FcgError> {
    let ignore_set = if ignore_patterns.is_empty() {
        None
    } else {
        Some(build_globset(ignore_patterns)?)
    };

    let mut scanned = 0usize;
    let mut dead: Vec<DeadSymbol> = Vec::new();
    let num_syms = graph.symbol_count();

    for sym_id in 0..num_syms {
        let id_u32 = SymbolId::from_index(sym_id);
        let Some(sym) = graph.symbol(id_u32) else {
            continue;
        };
        if sym.flags & SYM_FLAG_IS_TEST != 0 {
            continue;
        }
        if matches!(
            sym.kind,
            SymbolKind::File
                | SymbolKind::Module
                | SymbolKind::Heading
                | SymbolKind::ConfigKey
                | SymbolKind::Route
        ) {
            continue;
        }
        let exported = sym.flags & SYM_FLAG_EXPORTED != 0;
        if exported_only && !exported {
            continue;
        }
        if is_entrypoint_name(sym.name) {
            continue;
        }
        let Some(path) = graph.file_path(sym.file_id) else {
            continue;
        };
        if let Some(ref gs) = ignore_set {
            if gs.is_match(path) {
                continue;
            }
        }

        scanned += 1;

        let has_incoming = graph
            .incoming_edges(id_u32)
            .any(|e| e.kind != EdgeKind::Contains && e.target != id_u32);
        if has_incoming {
            continue;
        }

        dead.push(DeadSymbol {
            path: path.to_string(),
            name: sym.name.to_string(),
            kind: sym.kind,
            line_start: sym.line_start,
            line_end: sym.line_end,
            exported,
        });
    }

    dead.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line_start.cmp(&b.line_start))
            .then_with(|| a.name.cmp(&b.name))
    });

    let total_dead = dead.len();
    let cap = limit.max(1);
    let truncated = total_dead > cap;
    dead.truncate(cap);

    Ok(DeadCodeResult {
        scanned_symbols: scanned,
        total_dead,
        truncated,
        symbols: dead,
    })
}

pub fn format_dead_text(res: &DeadCodeResult) -> String {
    let mut out = format!(
        "DEAD CODE ({} unused / {} scanned{})\n",
        res.total_dead,
        res.scanned_symbols,
        if res.truncated {
            format!(", showing {}", res.symbols.len())
        } else {
            String::new()
        }
    );
    if res.symbols.is_empty() {
        out.push_str("  (none)\n");
        return out;
    }
    for s in &res.symbols {
        let vis = if s.exported { "export " } else { "" };
        out.push_str(&format!(
            "  {}:{}-{} {}{} {}\n",
            s.path,
            s.line_start,
            s.line_end,
            vis,
            s.kind.as_str(),
            s.name
        ));
    }
    out
}
