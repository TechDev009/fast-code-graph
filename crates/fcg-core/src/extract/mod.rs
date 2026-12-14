pub mod generic;
pub mod polyglot;
pub mod rust;
pub mod structured;
pub mod ts_js;
pub mod web_sfc;

use crate::ir::{Lang, ParsedFile};

/// Dispatches extraction for any non-binary file based on its language and `ast_eligible` flag.
pub fn extract_file(rel_path: &str, bytes: &[u8], ast_eligible: bool) -> ParsedFile {
    let lang = Lang::from_rel_path(rel_path);
    if !ast_eligible {
        return ParsedFile::empty(lang, bytes);
    }

    match lang {
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            let mut pf = ts_js::extract_ts_js(lang, bytes);
            ts_js::attach_nextjs_app_route(rel_path, &mut pf);
            pf
        }
        Lang::Rust => rust::extract_rust(bytes),
        Lang::Svelte | Lang::Vue => web_sfc::extract_web_sfc(lang, bytes),
        Lang::Python
        | Lang::Go
        | Lang::Java
        | Lang::C
        | Lang::Cpp
        | Lang::CSharp
        | Lang::Ruby
        | Lang::Php
        | Lang::Bash => polyglot::extract_polyglot(lang, bytes),
        Lang::Markdown | Lang::Json | Lang::Toml | Lang::Yaml => {
            structured::extract_structured(lang, bytes)
        }
        Lang::GenericCode => generic::extract_generic_code(bytes),
        Lang::Text => ParsedFile::empty(lang, bytes),
    }
}
