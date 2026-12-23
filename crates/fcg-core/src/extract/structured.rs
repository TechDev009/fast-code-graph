use std::borrow::Cow;
use std::collections::HashSet;

use crate::ir::{
    compact_signature, Lang, ParsedFile, RawCall, RawImport, RawSymbol, SymbolKind,
    CSHARP_GLOBAL_STATIC_USING, SYM_FLAG_EXPORTED,
};

const MAX_CONFIG_SYMBOLS: usize = 512;
const MAX_CONFIG_DEPTH: usize = 16;
const MAX_JSON_STACK: usize = 64;
const MAX_STYLESHEET_CALLS: usize = 2048;
const MAX_STYLESHEET_LINE_LEN: usize = 2048;

pub fn extract_structured(lang: Lang, bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(lang, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    match lang {
        Lang::Markdown => extract_markdown(text, &mut parsed),
        Lang::Toml => extract_toml(text, &mut parsed),
        Lang::Yaml => extract_yaml(text, &mut parsed),
        Lang::Json => extract_json(text, &mut parsed),
        _ => {}
    }
    parsed
}

/// `<Using Include="A.T" Static="true" />` is a `using static` for the whole project.
pub(super) fn extract_project_file(lang: Lang, bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(lang, bytes);
    let text = String::from_utf8_lossy(bytes);
    for (idx, line) in text.lines().enumerate() {
        let Some((_, element)) = line.split_once("<Using ") else {
            continue;
        };
        let attribute = |name: &str| {
            let value = element.split_once(name)?.1.strip_prefix("=\"")?;
            value.split_once('"').map(|(value, _)| value)
        };
        let (Some(target), Some("true")) = (attribute("Include"), attribute("Static")) else {
            continue;
        };
        parsed.imports.push(RawImport {
            specifier: target.to_owned(),
            names: Vec::new(),
            namespace: Some(CSHARP_GLOBAL_STATIC_USING.to_owned()),
            line: u32::try_from(idx + 1).unwrap_or(u32::MAX),
            is_type_only: false,
        });
    }
    parsed
}

fn extract_markdown(text: &str, parsed: &mut ParsedFile) {
    let mut in_fence = false;
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=4).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = trimmed[hashes + 1..].trim();
            if !title.is_empty() {
                let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
                parsed.symbols.push(RawSymbol {
                    name: title.to_owned(),
                    parent: None,
                    kind: SymbolKind::Heading,
                    line_start: line_no,
                    line_end: line_no,
                    signature: compact_signature(trimmed, 120),
                    flags: SYM_FLAG_EXPORTED,
                });
            }
        }
    }
}

fn extract_toml(text: &str, parsed: &mut ParsedFile) {
    let mut current_section: Option<String> = None;
    let mut current_section_idx: Option<usize> = None;

    for (idx, line) in text.lines().enumerate() {
        if parsed.symbols.len() >= MAX_CONFIG_SYMBOLS {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let inner = trimmed.trim_matches(|c| c == '[' || c == ']').trim();
            if !inner.is_empty() {
                let sym_idx = parsed.symbols.len();
                current_section = Some(inner.to_owned());
                current_section_idx = Some(sym_idx);
                parsed.symbols.push(RawSymbol {
                    name: inner.to_owned(),
                    parent: None,
                    kind: SymbolKind::ConfigKey,
                    line_start: line_no,
                    line_end: line_no,
                    signature: compact_signature(trimmed, 140),
                    flags: SYM_FLAG_EXPORTED,
                });
            }
        } else {
            if let Some(sidx) = current_section_idx {
                if let Some(sym) = parsed.symbols.get_mut(sidx) {
                    sym.line_end = line_no;
                }
            }
            if let Some((key, _)) = trimmed.split_once('=') {
                let key = key.trim().trim_matches('"').trim_matches('\'');
                if !key.is_empty() {
                    let sig_raw = match current_section.as_deref() {
                        Some(sec) => format!("[{sec}] {trimmed}"),
                        None => trimmed.to_owned(),
                    };
                    parsed.symbols.push(RawSymbol {
                        name: key.to_owned(),
                        parent: current_section.clone(),
                        kind: SymbolKind::ConfigKey,
                        line_start: line_no,
                        line_end: line_no,
                        signature: compact_signature(&sig_raw, 140),
                        flags: 0,
                    });
                }
            }
        }
    }
}

fn extract_yaml(text: &str, parsed: &mut ParsedFile) {
    // Stack of `(indent_cols, key_name, optional_symbol_index)` for arbitrary nesting.
    let mut stack: Vec<(usize, String, Option<usize>)> = Vec::new();

    for (idx, line) in text.lines().enumerate() {
        if parsed.symbols.len() >= MAX_CONFIG_SYMBOLS {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();

        // Handle YAML list item with inline key (`- name: value`) by counting the `- ` prefix.
        let (effective_indent, body) = if let Some(after_dash) = trimmed.strip_prefix("- ") {
            (leading_spaces + 2, after_dash.trim_start())
        } else if trimmed == "-" {
            continue;
        } else {
            (leading_spaces, trimmed)
        };

        while let Some(&(top_indent, _, _)) = stack.last() {
            if top_indent >= effective_indent {
                stack.pop();
            } else {
                break;
            }
        }

        // Extend active container spans to cover nested lines.
        for &(_, _, sym_idx) in &stack {
            if let Some(sidx) = sym_idx {
                if let Some(sym) = parsed.symbols.get_mut(sidx) {
                    sym.line_end = line_no;
                }
            }
        }

        let Some((raw_key, raw_val)) = body.split_once(':') else {
            continue;
        };
        // Avoid matching URLs (`https://...`) or timestamps without key separator space/EOL.
        if !raw_val.is_empty() && !raw_val.starts_with(' ') && !raw_val.starts_with('\t') {
            continue;
        }
        let key = raw_key.trim().trim_matches('"').trim_matches('\'');
        if key.is_empty() || key.contains(' ') {
            continue;
        }

        let parent_path = if stack.is_empty() {
            None
        } else {
            Some(
                stack
                    .iter()
                    .take(MAX_CONFIG_DEPTH)
                    .map(|(_, k, _)| k.as_str())
                    .collect::<Vec<_>>()
                    .join("."),
            )
        };

        let val_trimmed = raw_val.trim();
        let dotted_sig = match parent_path.as_deref() {
            Some(p) if val_trimmed.is_empty() => format!("{p}.{key}:"),
            Some(p) => format!("{p}.{key}: {val_trimmed}"),
            None if val_trimmed.is_empty() => format!("{key}:"),
            None => format!("{key}: {val_trimmed}"),
        };

        let sidx = parsed.symbols.len();
        parsed.symbols.push(RawSymbol {
            name: key.to_owned(),
            parent: parent_path,
            kind: SymbolKind::ConfigKey,
            line_start: line_no,
            line_end: line_no,
            signature: compact_signature(&dotted_sig, 140),
            flags: if stack.is_empty() {
                SYM_FLAG_EXPORTED
            } else {
                0
            },
        });

        if stack.len() < MAX_JSON_STACK {
            stack.push((effective_indent, key.to_owned(), Some(sidx)));
        }
    }
}

struct JsonFrame {
    key: Option<String>,
    sym_idx: Option<usize>,
}

fn extract_json(text: &str, parsed: &mut ParsedFile) {
    let mut frames: Vec<JsonFrame> = Vec::new();

    for (idx, line) in text.lines().enumerate() {
        if parsed.symbols.len() >= MAX_CONFIG_SYMBOLS {
            break;
        }
        // Skip minified single-line JSON payloads.
        if line.len() > 2048 {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);

        let mut line_sym_idx: Option<usize> = None;
        let mut line_key_name: Option<String> = None;

        if let Some((key, after)) = parse_json_key_line(trimmed) {
            let parent_parts: Vec<&str> = frames
                .iter()
                .filter_map(|f| f.key.as_deref())
                .take(MAX_CONFIG_DEPTH)
                .collect();
            let parent_path = (!parent_parts.is_empty()).then(|| parent_parts.join("."));
            let val_clean = after.trim().trim_end_matches(',').trim();
            let dotted_sig = match parent_path.as_deref() {
                Some(p) => format!("{p}.{key}: {val_clean}"),
                None => format!("{key}: {val_clean}"),
            };

            let is_top = parent_path.is_none();
            let sidx = parsed.symbols.len();
            parsed.symbols.push(RawSymbol {
                name: key.to_owned(),
                parent: parent_path,
                kind: SymbolKind::ConfigKey,
                line_start: line_no,
                line_end: line_no,
                signature: compact_signature(&dotted_sig, 140),
                flags: if is_top { SYM_FLAG_EXPORTED } else { 0 },
            });
            line_sym_idx = Some(sidx);
            line_key_name = Some(key.to_owned());
        }

        // Update JSON container stack (`{`, `[`, `}`, `]`) ignoring characters inside string literals.
        let mut in_str = false;
        let mut escaped = false;
        let mut attached_key = false;
        for ch in trimmed.chars() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_str = false;
                }
                continue;
            }
            match ch {
                '"' => in_str = true,
                '{' | '[' => {
                    if frames.len() < MAX_JSON_STACK {
                        let (key, sym_idx) = if !attached_key {
                            attached_key = true;
                            (line_key_name.clone(), line_sym_idx)
                        } else {
                            (None, None)
                        };
                        frames.push(JsonFrame { key, sym_idx });
                    }
                }
                '}' | ']' => {
                    if let Some(frame) = frames.pop() {
                        if let Some(sidx) = frame.sym_idx {
                            if let Some(sym) = parsed.symbols.get_mut(sidx) {
                                sym.line_end = line_no;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Parses `"key": value` at the start of a trimmed JSON line, handling escaped quotes cleanly.
fn parse_json_key_line(trimmed: &str) -> Option<(&str, &str)> {
    let rest = trimmed.strip_prefix('"')?;
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            let key = &rest[..i];
            let after_quote = rest[i + 1..].trim_start();
            let after_colon = after_quote.strip_prefix(':')?;
            if key.is_empty() {
                return None;
            }
            return Some((key, after_colon));
        }
        i += 1;
    }
    None
}

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

/// Zero-allocation check for stylesheet file extensions (`.css`, `.scss`, `.sass`, `.less`).
pub fn is_stylesheet_path(rel_path: &str) -> bool {
    ends_with_ignore_ascii_case(rel_path, ".css")
        || ends_with_ignore_ascii_case(rel_path, ".scss")
        || ends_with_ignore_ascii_case(rel_path, ".sass")
        || ends_with_ignore_ascii_case(rel_path, ".less")
}

fn is_css_module_path(rel_path: &str) -> bool {
    ends_with_ignore_ascii_case(rel_path, ".module.css")
        || ends_with_ignore_ascii_case(rel_path, ".module.scss")
        || ends_with_ignore_ascii_case(rel_path, ".module.sass")
        || ends_with_ignore_ascii_case(rel_path, ".module.less")
}

fn is_css_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Strips `/* ... */` block comments (tracking multi-line state) and `//` line comments
/// (ignoring `://` URLs). Borrows without allocating when no comment markers are present.
fn strip_css_comments<'a>(line: &'a str, in_block_comment: &mut bool) -> Cow<'a, str> {
    if !*in_block_comment && !line.contains("/*") && !line.contains("//") {
        return Cow::Borrowed(line);
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let mut seg_start = 0usize;

    while i < bytes.len() {
        if *in_block_comment {
            if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *in_block_comment = false;
                i += 2;
                seg_start = i;
            } else {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out.push_str(&line[seg_start..i]);
            out.push(' ');
            *in_block_comment = true;
            i += 2;
            continue;
        }
        if i + 1 < bytes.len()
            && bytes[i] == b'/'
            && bytes[i + 1] == b'/'
            && (i == 0 || bytes[i - 1] != b':')
        {
            out.push_str(&line[seg_start..i]);
            return Cow::Owned(out);
        }
        i += 1;
    }

    if !*in_block_comment && seg_start < line.len() {
        out.push_str(&line[seg_start..]);
    }
    Cow::Owned(out)
}

/// Extracts CSS/SCSS/Tailwind design tokens (`--token: value`), `var(--token)` usages as call
/// edges, and `.module.css`/`.module.scss` class selectors as structured symbols.
pub fn extract_stylesheet(rel_path: &str, bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::Text, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };
    let is_css_module = is_css_module_path(rel_path);

    let mut brace_depth: usize = 0;
    let mut rule_sym: Option<(u32, usize)> = None;
    let mut in_block_comment = false;
    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();

    for (idx, raw_line) in text.lines().enumerate() {
        // Skip minified single-line CSS bundles.
        if raw_line.len() > MAX_STYLESHEET_LINE_LEN {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        let cleaned = strip_css_comments(raw_line, &mut in_block_comment);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }

        let mut line_sym: Option<u32> = None;

        // CSS module class selector (e.g. `.primaryButton {`)
        if is_css_module && trimmed.starts_with('.') && trimmed.contains('{') {
            let after_dot = &trimmed[1..];
            let end = after_dot
                .bytes()
                .take_while(|&b| is_css_ident_byte(b))
                .count();
            let class_name = &after_dot[..end];
            if !class_name.is_empty() && parsed.symbols.len() < MAX_CONFIG_SYMBOLS {
                let sym_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
                parsed.symbols.push(RawSymbol {
                    name: class_name.to_owned(),
                    parent: None,
                    kind: SymbolKind::ConfigKey,
                    line_start: line_no,
                    line_end: line_no,
                    signature: compact_signature(trimmed, 120),
                    flags: SYM_FLAG_EXPORTED,
                });
                rule_sym = Some((sym_idx, brace_depth + 1));
            }
        }

        // CSS custom property / Tailwind @theme token definition (`--color-primary: #10b981;`)
        if trimmed.starts_with("--") {
            if let Some((lhs, _rhs)) = trimmed.split_once(':') {
                let token = lhs.trim();
                if token.len() > 2
                    && token.bytes().all(is_css_ident_byte)
                    && parsed.symbols.len() < MAX_CONFIG_SYMBOLS
                {
                    let sym_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
                    parsed.symbols.push(RawSymbol {
                        name: token.to_owned(),
                        parent: None,
                        kind: SymbolKind::ConfigKey,
                        line_start: line_no,
                        line_end: line_no,
                        signature: compact_signature(trimmed, 120),
                        flags: SYM_FLAG_EXPORTED,
                    });
                    line_sym = Some(sym_idx);
                }
            }
        }

        // Extract `var(--token)` references as deduplicated, bounded graph call edges.
        let caller = line_sym.or_else(|| rule_sym.map(|(s, _)| s));
        extract_css_var_calls(trimmed, caller, line_no, &mut parsed.calls, &mut seen_calls);

        // Update brace depth and extend/close active CSS module rule span.
        for b in trimmed.bytes() {
            match b {
                b'{' => brace_depth = brace_depth.saturating_add(1),
                b'}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
        if let Some((sidx, open_depth)) = rule_sym {
            if let Some(sym) = parsed.symbols.get_mut(sidx as usize) {
                sym.line_end = line_no;
            }
            if brace_depth < open_depth {
                rule_sym = None;
            }
        }
    }

    parsed
}

fn extract_css_var_calls(
    trimmed: &str,
    caller: Option<u32>,
    line_no: u32,
    calls: &mut Vec<RawCall>,
    seen: &mut HashSet<(Option<u32>, String)>,
) {
    let bytes = trimmed.as_bytes();
    let mut offset = 0usize;
    while calls.len() < MAX_STYLESHEET_CALLS {
        let Some(rel) = trimmed[offset..].find("var(") else {
            break;
        };
        let pos = offset + rel;
        let boundary_ok = pos == 0 || !is_css_ident_byte(bytes[pos - 1]);
        offset = pos + 4;
        if !boundary_ok {
            continue;
        }
        let after_ws = trimmed[offset..].trim_start();
        if !after_ws.starts_with("--") {
            continue;
        }
        let end = after_ws
            .bytes()
            .take_while(|&b| is_css_ident_byte(b))
            .count();
        if end > 2 {
            let token = &after_ws[..end];
            let key = (caller, token.to_owned());
            if seen.insert(key) {
                calls.push(RawCall {
                    caller_sym_idx: caller,
                    receiver: None,
                    callee: token.to_owned(),
                    line: line_no,
                });
            }
        }
    }
}
