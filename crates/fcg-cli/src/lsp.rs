use std::path::{Path, PathBuf};

use clap::Subcommand;
use fcg_core::{Engine, FcgError};
use fcg_lsp::{
    format_diagnostics, format_locations, format_rename, format_status, format_symbols,
    CallDirection, LspBroker, LspError, TypeDirection,
};

#[derive(Debug, Subcommand)]
pub enum LspAction {
    /// Show detected language servers, availability, and install hints for a workspace.
    Status {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Resolve `textDocument/definition` (with `typeDefinition` fallback) at 1-indexed line/col.
    Definition {
        /// Workspace-relative file path.
        file: PathBuf,
        /// 1-indexed line number.
        #[arg(long)]
        line: u32,
        /// 1-indexed column number.
        #[arg(long, default_value_t = 1)]
        col: u32,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 25)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Resolve `textDocument/implementation` targets at 1-indexed line/col.
    Implementations {
        /// Workspace-relative file path.
        file: PathBuf,
        /// 1-indexed line number.
        #[arg(long)]
        line: u32,
        /// 1-indexed column number.
        #[arg(long, default_value_t = 1)]
        col: u32,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Resolve compiler-exact `textDocument/references` at 1-indexed line/col.
    References {
        /// Workspace-relative file path.
        file: PathBuf,
        /// 1-indexed line number.
        #[arg(long)]
        line: u32,
        /// 1-indexed column number.
        #[arg(long, default_value_t = 1)]
        col: u32,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Exclude the declaration itself from reference results.
        #[arg(long)]
        no_declaration: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Resolve inferred type signature and documentation via `textDocument/hover`.
    Hover {
        /// Workspace-relative file path.
        file: PathBuf,
        /// 1-indexed line number.
        #[arg(long)]
        line: u32,
        /// 1-indexed column number.
        #[arg(long, default_value_t = 1)]
        col: u32,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Fetch compiler/typechecker diagnostics for a file.
    Diagnostics {
        /// Workspace-relative file path.
        file: PathBuf,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        /// Optional severity filter (`all`, `error`, `warning`, `info`, `hint`).
        #[arg(long)]
        severity: Option<String>,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// List document symbols via `textDocument/documentSymbol`.
    Symbols {
        /// Workspace-relative file path.
        file: PathBuf,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Query semantic incoming or outgoing call hierarchy at 1-indexed line/col.
    Calls {
        /// Workspace-relative file path.
        file: PathBuf,
        /// 1-indexed line number.
        #[arg(long)]
        line: u32,
        /// 1-indexed column number.
        #[arg(long, default_value_t = 1)]
        col: u32,
        /// Direction (`incoming` or `outgoing`).
        #[arg(long, default_value = "incoming")]
        direction: String,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Query semantic type hierarchy (`supertypes` or `subtypes`) at 1-indexed line/col.
    Types {
        /// Workspace-relative file path.
        file: PathBuf,
        /// 1-indexed line number.
        #[arg(long)]
        line: u32,
        /// 1-indexed column number.
        #[arg(long, default_value_t = 1)]
        col: u32,
        /// Direction (`supertypes` or `subtypes`).
        #[arg(long, default_value = "supertypes")]
        direction: String,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Semantic cross-file rename via `textDocument/rename` (defaults to read-only diff preview).
    Rename {
        /// Workspace-relative file path.
        file: PathBuf,
        /// 1-indexed line number.
        #[arg(long)]
        line: u32,
        /// 1-indexed column number.
        #[arg(long, default_value_t = 1)]
        col: u32,
        /// New identifier name.
        #[arg(long)]
        new_name: String,
        /// Commit all preflighted file edits atomically to disk (defaults to preview).
        #[arg(long)]
        apply: bool,
        #[arg(long, alias = "repo", default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Start the persistent newline-delimited JSON-RPC stdio LSP broker (for Runrail / harnesses).
    Serve {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
}

pub fn run_lsp(action: LspAction) -> Result<(), FcgError> {
    run_lsp_inner(action).map_err(map_lsp_err)
}

fn map_lsp_err(err: LspError) -> FcgError {
    FcgError::InvalidInput(format!("[{}] {err}", err.code()))
}

fn run_lsp_inner(action: LspAction) -> Result<(), LspError> {
    match action {
        LspAction::Serve { path } => fcg_lsp::serve::serve_with_graph(&path, |root, file| {
            if file.starts_with("git:") {
                return Vec::new();
            }
            let Ok(engine) = Engine::open(root) else {
                return Vec::new();
            };
            if !engine.is_indexed() || engine.paths().repo_root != root {
                return Vec::new();
            }
            engine
                .with_no_sync(true)
                .impact(file, fcg_core::graph::ImpactDirection::Callers, 2, true)
                .map(|(hits, _)| {
                    hits.into_iter()
                        .take(128)
                        .map(|hit| hit.file_path)
                        .collect()
                })
                .unwrap_or_default()
        }),
        LspAction::Status { path, json } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let report = broker.status(&path)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                print!("{}", format_status(&report));
            }
            Ok(())
        }
        LspAction::Definition {
            file,
            line,
            col,
            path,
            limit,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let locs = broker.definition(&path, &file, line, col, limit)?;
            print_locations("definition", &file, line, col, &locs, json);
            Ok(())
        }
        LspAction::Implementations {
            file,
            line,
            col,
            path,
            limit,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let locs = broker.implementations(&path, &file, line, col, limit)?;
            print_locations("implementations", &file, line, col, &locs, json);
            Ok(())
        }
        LspAction::References {
            file,
            line,
            col,
            path,
            no_declaration,
            limit,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let locs = broker.references(&path, &file, line, col, !no_declaration, limit)?;
            print_locations("references", &file, line, col, &locs, json);
            Ok(())
        }
        LspAction::Hover {
            file,
            line,
            col,
            path,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let hover = broker.hover(&path, &file, line, col)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&hover).unwrap_or_default()
                );
            } else if let Some(h) = hover {
                println!("{}", h.contents);
            } else {
                println!("hover {}:{}:{}: none", file.display(), line, col);
            }
            Ok(())
        }
        LspAction::Diagnostics {
            file,
            path,
            severity,
            limit,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let diags = broker.diagnostics(&path, &file, severity.as_deref(), limit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&diags).unwrap_or_default()
                );
            } else {
                print!("{}", format_diagnostics(&file.to_string_lossy(), &diags));
            }
            Ok(())
        }
        LspAction::Symbols {
            file,
            path,
            limit,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let syms = broker.symbols(&path, &file, limit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&syms).unwrap_or_default()
                );
            } else {
                print!("{}", format_symbols(&file.to_string_lossy(), &syms));
            }
            Ok(())
        }
        LspAction::Calls {
            file,
            line,
            col,
            direction,
            path,
            limit,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let dir = CallDirection::parse(&direction);
            let edges = broker.call_hierarchy(&path, &file, line, col, dir, limit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&edges).unwrap_or_default()
                );
            } else if edges.is_empty() {
                println!("calls {}:{}:{}: 0 results", file.display(), line, col);
            } else {
                println!(
                    "calls {}:{}:{} ({}):",
                    file.display(),
                    line,
                    col,
                    edges.len()
                );
                for edge in &edges {
                    let ext = if edge.external { " [external]" } else { "" };
                    println!(
                        "  {} {} {}:{}:{}{ext}",
                        edge.kind, edge.name, edge.path, edge.line, edge.col
                    );
                }
            }
            Ok(())
        }
        LspAction::Types {
            file,
            line,
            col,
            direction,
            path,
            limit,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let dir = TypeDirection::parse(&direction);
            let items = broker.type_hierarchy(&path, &file, line, col, dir, limit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&items).unwrap_or_default()
                );
            } else if items.is_empty() {
                println!("types {}:{}:{}: 0 results", file.display(), line, col);
            } else {
                println!(
                    "types {}:{}:{} ({}):",
                    file.display(),
                    line,
                    col,
                    items.len()
                );
                for item in &items {
                    let ext = if item.external { " [external]" } else { "" };
                    println!(
                        "  {} {} {}:{}:{}{ext}",
                        item.kind, item.name, item.path, item.line, item.col
                    );
                }
            }
            Ok(())
        }
        LspAction::Rename {
            file,
            line,
            col,
            new_name,
            apply,
            path,
            json,
        } => {
            let broker = LspBroker::with_user_config(fcg_lsp::LspBrokerConfig::default());
            let res = broker.rename(&path, &file, line, col, &new_name, apply)?;
            if res.applied {
                if let Ok(engine) = Engine::open(&path) {
                    let _ = engine.sync();
                }
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                print!("{}", format_rename(&res));
            }
            Ok(())
        }
    }
}

fn print_locations(
    label: &str,
    file: &Path,
    line: u32,
    col: u32,
    locs: &[fcg_lsp::LspLocation],
    as_json: bool,
) {
    if as_json {
        println!("{}", serde_json::to_string_pretty(locs).unwrap_or_default());
    } else {
        let header = format!("{label} {}:{}:{}", file.display(), line, col);
        print!("{}", format_locations(&header, locs));
    }
}
