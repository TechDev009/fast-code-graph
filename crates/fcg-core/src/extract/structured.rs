use crate::ir::{compact_signature, Lang, ParsedFile, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED};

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
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let inner = trimmed.trim_matches(|c| c == '[' || c == ']').trim();
            if !inner.is_empty() {
                current_section = Some(inner.to_owned());
                parsed.symbols.push(RawSymbol {
                    name: inner.to_owned(),
                    parent: None,
                    kind: SymbolKind::ConfigKey,
                    line_start: line_no,
                    line_end: line_no,
                    signature: compact_signature(trimmed, 120),
                    flags: SYM_FLAG_EXPORTED,
                });
            }
        } else if let Some((key, _)) = trimmed.split_once('=') {
            let key = key.trim().trim_matches('"');
            if !key.is_empty() && parsed.symbols.len() < 256 {
                parsed.symbols.push(RawSymbol {
                    name: key.to_owned(),
                    parent: current_section.clone(),
                    kind: SymbolKind::ConfigKey,
                    line_start: line_no,
                    line_end: line_no,
                    signature: compact_signature(trimmed, 120),
                    flags: 0,
                });
            }
        }
    }
}

fn extract_yaml(text: &str, parsed: &mut ParsedFile) {
    let mut top_key: Option<String> = None;
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.bytes().take_while(|&b| b == b' ').count();
        let trimmed = line.trim();
        let Some((key, _)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches('"').trim_matches('\'');
        if key.is_empty() || key.starts_with('-') {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        if indent == 0 {
            top_key = Some(key.to_owned());
            parsed.symbols.push(RawSymbol {
                name: key.to_owned(),
                parent: None,
                kind: SymbolKind::ConfigKey,
                line_start: line_no,
                line_end: line_no,
                signature: compact_signature(trimmed, 120),
                flags: SYM_FLAG_EXPORTED,
            });
        } else if indent == 2 && top_key.as_deref() == Some("jobs") && parsed.symbols.len() < 256 {
            parsed.symbols.push(RawSymbol {
                name: key.to_owned(),
                parent: top_key.clone(),
                kind: SymbolKind::ConfigKey,
                line_start: line_no,
                line_end: line_no,
                signature: compact_signature(trimmed, 120),
                flags: 0,
            });
        }
    }
}

fn extract_json(text: &str, parsed: &mut ParsedFile) {
    let mut current_top: Option<String> = None;
    for (idx, line) in text.lines().enumerate() {
        let indent = line.bytes().take_while(|&b| b == b' ').count();
        let trimmed = line.trim();
        if !trimmed.starts_with('"') {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some((key, after)) = rest.split_once("\":") else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        if indent <= 2 {
            current_top = Some(key.to_owned());
            parsed.symbols.push(RawSymbol {
                name: key.to_owned(),
                parent: None,
                kind: SymbolKind::ConfigKey,
                line_start: line_no,
                line_end: line_no,
                signature: compact_signature(&format!("\"{key}\": {}", after.trim()), 120),
                flags: SYM_FLAG_EXPORTED,
            });
        } else if indent <= 4
            && matches!(
                current_top.as_deref(),
                Some(
                    "scripts"
                        | "exports"
                        | "dependencies"
                        | "devDependencies"
                        | "compilerOptions"
                        | "mcpServers"
                )
            )
            && parsed.symbols.len() < 256
        {
            parsed.symbols.push(RawSymbol {
                name: key.to_owned(),
                parent: current_top.clone(),
                kind: SymbolKind::ConfigKey,
                line_start: line_no,
                line_end: line_no,
                signature: compact_signature(&format!("\"{key}\": {}", after.trim()), 120),
                flags: 0,
            });
        }
    }
}
