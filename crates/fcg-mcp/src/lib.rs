mod analysis_tools;
mod budget;
mod freshness;
mod impact_modes;
mod lsp_tools;
mod schema;
mod server;
mod slice_cache;
mod tools;
mod watcher;

pub use server::{serve_stdio, serve_stdio_with_config, serve_stdio_with_options, McpServeOptions};
pub use watcher::watch_repo;

#[cfg(test)]
mod edit_test;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_analysis;
