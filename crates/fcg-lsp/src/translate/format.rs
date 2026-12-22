//! Compact text rendering of translated results.

use super::LspDiagnostic;
use super::LspLocation;
use super::LspStatusReport;
use super::LspSymbol;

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
