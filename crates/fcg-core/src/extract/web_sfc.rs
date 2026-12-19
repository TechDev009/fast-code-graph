use crate::extract::ts_js::extract_ts_js;
use crate::ir::{Lang, ParsedFile, RawCall};

/// Extracts `<script ...>...</script>` blocks from `.svelte` and `.vue` SFCs, delegates them
/// to the TS/JS Tree-sitter extractor with exact line-offset shifting, scans template
/// PascalCase component tags (`<ComponentName`) as references, and extracts frontend navigation
/// links (`href="/..."`, `to="/..."`) from template markup.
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

        let sub = extract_ts_js(script_lang, &bytes[body_start..body_end]);
        append_sub(&mut parsed, sub, line_offset);
        search_from = body_end + "</script>".len();
    }

    scan_template_markup(text, &mut parsed);
    parsed
}

/// Returns `true` when `rel_path` targets an Astro component (`.astro`).
pub(crate) fn is_astro_path(rel_path: &str) -> bool {
    rel_path.to_ascii_lowercase().ends_with(".astro")
}

/// Extracts TypeScript frontmatter (`--- ... ---`) and template component/link references from `.astro`.
pub(crate) fn extract_astro(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::TypeScript, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };
    let mut body = text;
    if let Some(after_open) = text
        .strip_prefix("---")
        .and_then(|s| s.strip_prefix("\r\n").or_else(|| s.strip_prefix('\n')))
    {
        if let Some(rel_close) = after_open.find("\n---") {
            let fm = &after_open[..rel_close];
            let fm_offset = u32::try_from(
                memchr::memchr_iter(b'\n', &bytes[..bytes.len() - after_open.len()]).count(),
            )
            .unwrap_or(1);
            let sub = extract_ts_js(Lang::TypeScript, fm.as_bytes());
            append_sub(&mut parsed, sub, fm_offset);
            let after_close = rel_close + "\n---".len();
            body = &after_open[after_close..];
        }
    }
    scan_template_markup(body, &mut parsed);
    parsed
}

fn append_sub(parsed: &mut ParsedFile, mut sub: ParsedFile, line_offset: u32) {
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
}

fn scan_template_markup(text: &str, parsed: &mut ParsedFile) {
    // Lightweight scan for PascalCase component tags and internal navigation links in template markup.
    let mut in_script_or_style = false;
    for (idx, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("<script") || lower.contains("<style") {
            in_script_or_style = true;
        }
        if in_script_or_style {
            if lower.contains("</script>") || lower.contains("</style>") {
                in_script_or_style = false;
            }
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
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
                        line: line_no,
                    });
                }
            }
        }

        for attr in [
            " href=\"",
            " href='",
            "\thref=\"",
            "\thref='",
            " to=\"",
            " to='",
            "\tto=\"",
            "\tto='",
        ] {
            let quote = attr.as_bytes()[attr.len() - 1] as char;
            let mut scan = line;
            while let Some(pos) = scan.find(attr) {
                let after = &scan[pos + attr.len()..];
                let Some(end) = after.find(quote) else {
                    break;
                };
                let raw_path = &after[..end];
                if let Some(nav_key) = crate::extract::normalize_nav_route(raw_path) {
                    parsed.calls.push(RawCall {
                        caller_sym_idx: None,
                        receiver: None,
                        callee: nav_key,
                        line: line_no,
                    });
                }
                scan = &after[end + 1..];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_astro_frontmatter_and_template_components() {
        let src = concat!(
            "---\n",
            "import Header from './Header.astro';\n",
            "export function getTitle() { return 'hi'; }\n",
            "---\n",
            "<Header />\n",
            "<a href=\"/about\">About</a>\n",
        );
        let pf = extract_astro(src.as_bytes());
        assert!(pf.imports.iter().any(|i| i.specifier == "./Header.astro"));
        assert!(pf.symbols.iter().any(|s| s.name == "getTitle"));
        assert!(pf.calls.iter().any(|c| c.callee == "Header"));
        assert!(pf.calls.iter().any(|c| c.callee == "nav:/about"));
    }
}
