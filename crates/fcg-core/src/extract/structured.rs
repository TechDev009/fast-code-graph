use crate::ir::{compact_signature, Lang, ParsedFile, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED};

const MAX_CONFIG_SYMBOLS: usize = 512;
const MAX_CONFIG_DEPTH: usize = 16;
const MAX_JSON_STACK: usize = 64;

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
