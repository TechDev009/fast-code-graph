use super::{
    ends_with_ignore_ascii_case, for_each_source_line, push_exported_symbol, push_unique_call,
    push_unique_import,
};
use crate::ir::{Lang, ParsedFile, RawImport, SymbolKind};
use std::collections::{HashMap, HashSet};

pub(super) fn extract_quoted_str(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let quote = trimmed.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let rest = &trimmed[1..];
    let end = rest.find(quote as char)?;
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_owned())
}

/// Extracts Dockerfile build stages (`FROM ... AS <stage>`), `COPY --from=<stage>` edges,
/// `ARG`/`ENV`/`EXPOSE` config keys, and local script/file `COPY`/`CMD`/`ENTRYPOINT`/`RUN` refs.
pub fn extract_dockerfile(bytes: &[u8]) -> ParsedFile {
    let mut parsed = ParsedFile::empty(Lang::Text, bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return parsed;
    };

    let mut active_stage: Option<u32> = None;
    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();
    let mut seen_imports: HashSet<String> = HashSet::new();

    for_each_source_line(text, None, |line_no, _raw_line, trimmed| {
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let Some(&instr) = tokens.first() else {
            return;
        };
        let up = instr.to_ascii_uppercase();

        match up.as_str() {
            "FROM" => {
                // Close previous stage span before starting a new stage.
                active_stage = None;
                for i in 1..tokens.len() {
                    if tokens[i].eq_ignore_ascii_case("AS") {
                        if let Some(&stage_name) = tokens.get(i + 1) {
                            if !stage_name.is_empty() {
                                active_stage = push_exported_symbol(
                                    &mut parsed.symbols,
                                    stage_name.to_owned(),
                                    SymbolKind::Module,
                                    line_no,
                                    trimmed,
                                    140,
                                );
                            }
                        }
                        break;
                    }
                }
            }
            "COPY" | "ADD" => {
                let mut from_stage: Option<&str> = None;
                let mut positional: Vec<&str> = Vec::new();
                for &tok in &tokens[1..] {
                    if let Some(stage) = tok.strip_prefix("--from=") {
                        from_stage = Some(stage);
                    } else if tok.starts_with("--") {
                        continue;
                    } else {
                        positional.push(tok);
                    }
                }
                if let Some(stage) = from_stage {
                    push_unique_call(
                        &mut parsed.calls,
                        &mut seen_calls,
                        active_stage,
                        stage.to_owned(),
                        line_no,
                    );
                } else if positional.len() >= 2 {
                    // All args except the final container destination are build-context sources.
                    for &src in &positional[..positional.len() - 1] {
                        if let Some(path) = clean_repo_path_token(src) {
                            push_unique_import(
                                &mut parsed.imports,
                                &mut seen_imports,
                                path,
                                line_no,
                            );
                        }
                    }
                }
            }
            "ARG" | "ENV" => {
                if let Some(&raw_kv) = tokens.get(1) {
                    let key = raw_kv.split('=').next().unwrap_or("").trim();
                    if !key.is_empty()
                        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        let _ = push_exported_symbol(
                            &mut parsed.symbols,
                            key.to_owned(),
                            SymbolKind::ConfigKey,
                            line_no,
                            trimmed,
                            120,
                        );
                    }
                }
            }
            "EXPOSE" => {
                for &port_tok in &tokens[1..] {
                    let port = port_tok.split('/').next().unwrap_or("");
                    if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
                        let _ = push_exported_symbol(
                            &mut parsed.symbols,
                            format!("port:{port}"),
                            SymbolKind::ConfigKey,
                            line_no,
                            trimmed,
                            120,
                        );
                    }
                }
            }
            "ENTRYPOINT" | "CMD" | "RUN" => {
                collect_local_script_imports(
                    trimmed,
                    line_no,
                    &mut parsed.imports,
                    &mut seen_imports,
                );
            }
            _ => {}
        }

        if let Some(sidx) = active_stage {
            if let Some(sym) = parsed.symbols.get_mut(sidx as usize) {
                sym.line_end = line_no;
            }
        }
    });

    parsed
}

/// Enriches a parsed GitHub Actions workflow YAML with cross-boundary edges:
/// - `needs:` job dependencies (`RawCall` between `jobs.<id>` symbols)
/// - local reusable workflows & composite actions (`uses: ./.github/...` -> `RawImport`)
/// - `run:` commands invoking local repo scripts (`RawImport`)
pub fn enrich_github_actions(text: &str, parsed: &mut ParsedFile) {
    // Map `(line_start, line_end, sym_idx)` for top-level job symbols (`parent == Some("jobs")`).
    let job_spans: Vec<(u32, u32, u32)> = parsed
        .symbols
        .iter()
        .enumerate()
        .filter_map(|(idx, sym)| {
            if sym.parent.as_deref() == Some("jobs") {
                Some((sym.line_start, sym.line_end, u32::try_from(idx).ok()?))
            } else {
                None
            }
        })
        .collect();

    let job_by_name: HashMap<String, u32> = parsed
        .symbols
        .iter()
        .enumerate()
        .filter_map(|(idx, sym)| {
            if sym.parent.as_deref() == Some("jobs") {
                Some((sym.name.clone(), u32::try_from(idx).ok()?))
            } else {
                None
            }
        })
        .collect();

    let mut seen_calls: HashSet<(Option<u32>, String)> = HashSet::new();
    let mut seen_imports: HashSet<String> = HashSet::new();
    let mut in_needs_list: Option<(usize, Option<u32>)> = None;

    for_each_source_line(text, None, |line_no, raw_line, trimmed| {
        let indent = raw_line.bytes().take_while(|&b| b == b' ').count();

        let enclosing_job = job_spans
            .iter()
            .find(|&&(s, e, _)| line_no >= s && line_no <= e)
            .map(|&(_, _, sid)| sid);

        // Multi-line `needs:\n  - lint\n  - test`
        if let Some((needs_indent, caller_job)) = in_needs_list {
            if indent > needs_indent && trimmed.starts_with("- ") {
                let dep = trimmed[2..]
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches(['"', '\'']);
                if job_by_name.contains_key(dep) {
                    push_unique_call(
                        &mut parsed.calls,
                        &mut seen_calls,
                        caller_job,
                        dep.to_owned(),
                        line_no,
                    );
                }
                return;
            }
            in_needs_list = None;
        }

        let body = trimmed.strip_prefix("- ").unwrap_or(trimmed).trim_start();
        if let Some(after_needs) = body.strip_prefix("needs:") {
            let val = after_needs.split('#').next().unwrap_or("").trim();
            if val.is_empty() {
                in_needs_list = Some((indent, enclosing_job));
            } else if val.starts_with('[') && val.ends_with(']') {
                for item in val[1..val.len() - 1].split(',') {
                    let dep = item.trim().trim_matches(['"', '\'']);
                    if job_by_name.contains_key(dep) {
                        push_unique_call(
                            &mut parsed.calls,
                            &mut seen_calls,
                            enclosing_job,
                            dep.to_owned(),
                            line_no,
                        );
                    }
                }
            } else {
                let dep = val.trim_matches(['"', '\'']);
                if job_by_name.contains_key(dep) {
                    push_unique_call(
                        &mut parsed.calls,
                        &mut seen_calls,
                        enclosing_job,
                        dep.to_owned(),
                        line_no,
                    );
                }
            }
            return;
        }

        if let Some(after_uses) = body.strip_prefix("uses:") {
            let val = after_uses
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['"', '\'']);
            if let Some(local_path) = val.strip_prefix("./") {
                let clean = local_path.split('@').next().unwrap_or(local_path).trim();
                if !clean.is_empty() {
                    push_unique_import(
                        &mut parsed.imports,
                        &mut seen_imports,
                        clean.to_owned(),
                        line_no,
                    );
                    if !ends_with_ignore_ascii_case(clean, ".yml")
                        && !ends_with_ignore_ascii_case(clean, ".yaml")
                    {
                        let trimmed_dir = clean.trim_end_matches('/');
                        push_unique_import(
                            &mut parsed.imports,
                            &mut seen_imports,
                            format!("{trimmed_dir}/action.yml"),
                            line_no,
                        );
                        push_unique_import(
                            &mut parsed.imports,
                            &mut seen_imports,
                            format!("{trimmed_dir}/action.yaml"),
                            line_no,
                        );
                    }
                }
            }
            return;
        }

        // Extract repo script paths invoked in `run:` steps (inline or multi-line block lines).
        collect_local_script_imports(trimmed, line_no, &mut parsed.imports, &mut seen_imports);
    });
}

pub(super) fn is_safe_repo_path_token(tok: &str) -> bool {
    !tok.is_empty()
        && tok.len() <= 200
        && !tok.starts_with('/')
        && !tok.starts_with('-')
        && !tok.contains("://")
        && !tok.contains('*')
        && !tok.contains('$')
        && !tok.contains("..")
}

fn clean_repo_path_token(raw: &str) -> Option<String> {
    let cleaned = raw
        .trim_matches(|c| matches!(c, '"' | '\'' | '[' | ']' | ',' | ';'))
        .trim_start_matches("./");
    if !is_safe_repo_path_token(cleaned) || (!cleaned.contains('.') && !cleaned.contains('/')) {
        return None;
    }
    Some(cleaned.to_owned())
}

fn collect_local_script_imports(
    line: &str,
    line_no: u32,
    imports: &mut Vec<RawImport>,
    seen: &mut HashSet<String>,
) {
    const SCRIPT_EXTS: &[&str] = &[
        ".sh", ".bash", ".py", ".js", ".mjs", ".cjs", ".ts", ".mts", ".rb", ".pl", ".ps1", ".sql",
        ".yml", ".yaml",
    ];
    for raw_tok in
        line.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '[' | ']' | ',' | ';'))
    {
        let tok = raw_tok.trim_start_matches("./");
        if !is_safe_repo_path_token(tok) {
            continue;
        }
        if SCRIPT_EXTS
            .iter()
            .any(|ext| ends_with_ignore_ascii_case(tok, ext))
        {
            push_unique_import(imports, seen, tok.to_owned(), line_no);
        }
    }
}
