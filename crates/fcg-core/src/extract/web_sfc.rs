use crate::extract::ts_js::extract_ts_js;
use crate::ir::{Lang, ParsedFile, RawCall};

/// Extracts `<script ...>...</script>` blocks from `.svelte` and `.vue` SFCs, delegates them
/// to the TS/JS Tree-sitter extractor with exact line-offset shifting, and scans template
/// PascalCase component tags (`<ComponentName`) as references.
pub fn extract_web_sfc(lang: Lang, bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(lang, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut search_from = 0usize;
    while let Some(rel_open) = text[search_from..].find("<script") {
        let open_pos = search_from + rel_open;
        let Some(rel_tag_end) = text[open_pos..].find('>') else {
            break;
        };
        let tag_header = &text[open_pos..open_pos + rel_tag_end];
        let body_start = open_pos + rel_tag_end + 1;
        let Some(rel_close) = text[body_start..].find("</script>") else {
            break;
        };
        let body_end = body_start + rel_close;

        let line_offset =
            u32::try_from(memchr::memchr_iter(b'\n', &bytes[..body_start]).count()).unwrap_or(0);
        let script_lang = if tag_header.contains("ts") || tag_header.contains("typescript") {
            Lang::TypeScript
        } else {
            Lang::JavaScript
        };

        let mut sub = extract_ts_js(script_lang, &bytes[body_start..body_end]);
        let sym_base = u32::try_from(parsed.symbols.len()).unwrap_or(0);

        for sym in &mut sub.symbols {
            sym.line_start = sym.line_start.saturating_add(line_offset);
            sym.line_end = sym.line_end.saturating_add(line_offset);
        }
        for imp in &mut sub.imports {
            imp.line = imp.line.saturating_add(line_offset);
        }
        for reexp in &mut sub.reexports {
            reexp.line = reexp.line.saturating_add(line_offset);
        }
        for call in &mut sub.calls {
            call.line = call.line.saturating_add(line_offset);
            call.caller_sym_idx = call.caller_sym_idx.map(|i| i + sym_base);
        }
        for tref in &mut sub.type_refs {
            tref.line = tref.line.saturating_add(line_offset);
            tref.source_sym_idx = tref.source_sym_idx.map(|i| i + sym_base);
        }

        parsed.symbols.extend(sub.symbols);
        parsed.imports.extend(sub.imports);
        parsed.reexports.extend(sub.reexports);
        parsed.calls.extend(sub.calls);
        parsed.type_refs.extend(sub.type_refs);

        search_from = body_end + "</script>".len();
    }

    // Lightweight scan for PascalCase component tags in the template.
    for (idx, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(pos) = rest.find('<') {
            rest = &rest[pos + 1..];
            let first = rest.chars().next();
            if first.is_some_and(|c| c.is_ascii_uppercase()) {
                let tag: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if tag.len() >= 2 {
                    parsed.calls.push(RawCall {
                        caller_sym_idx: None,
                        receiver: None,
                        callee: tag,
                        line: u32::try_from(idx + 1).unwrap_or(u32::MAX),
                    });
                }
            }
        }
    }

    parsed
}
