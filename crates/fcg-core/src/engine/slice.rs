use std::collections::HashSet;

use crate::budget::{enforce_token_budget, estimate_tokens, format_slice_block_truncated};
use crate::error::FcgError;
use crate::fs_guard::{is_safe_rel_path, read_confined_text};
use crate::seeds::resolve_slice_symbols;
use crate::types::SliceEntry;
use crate::walker;

use super::Engine;

const MAX_SLICE_SPANS: usize = 16;
const MAX_SLICE_LINES_PER_SPAN: u32 = 400;
const MAX_SLICE_CONTEXT_LINES: u32 = 50;

impl Engine {
    /// Reads exact line spans (`path:start-end`, `path:line`, `path#SymbolName`, or bare
    /// `SymbolName`) strictly confined to indexed, non-ignored files inside `repo_root`
    /// (blocks path traversal, symlink escapes, and reading gitignored secrets such as `.env`).
    pub fn slice(&self, spans: &[String], context_lines: u32) -> Result<Vec<SliceEntry>, FcgError> {
        let graph = self.load_graph()?;
        let mut resolved: Vec<(String, String, u32, u32)> = Vec::new();
        let mut seen: HashSet<(String, u32, u32)> = HashSet::new();

        for raw_span in spans.iter().take(MAX_SLICE_SPANS) {
            if resolved.len() >= MAX_SLICE_SPANS {
                break;
            }
            let line_range = raw_span.rsplit_once(':').filter(|(_, r)| {
                !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit() || b == b'-')
            });
            // `path:Symbol` reads like `path#Symbol`; `Type::method` has no indexed file before it.
            let symbol_span = raw_span.rsplit_once('#').or_else(|| {
                raw_span
                    .rsplit_once(':')
                    .filter(|(path, _)| graph.file_id_by_path(path).is_some())
            });
            if let Some((rel_path, range_str)) = line_range {
                let (start_req, end_req) = match range_str.split_once('-') {
                    Some((s, e)) => {
                        let (Ok(sv), Ok(ev)) = (s.parse::<u32>(), e.parse::<u32>()) else {
                            continue;
                        };
                        (sv, ev)
                    }
                    None => {
                        let Ok(line) = range_str.parse::<u32>() else {
                            continue;
                        };
                        (line, line)
                    }
                };
                if seen.insert((rel_path.to_owned(), start_req, end_req)) {
                    resolved.push((raw_span.clone(), rel_path.to_owned(), start_req, end_req));
                }
            } else if let Some((rel_path, sym_name)) = symbol_span {
                if !is_safe_rel_path(rel_path) || graph.file_id_by_path(rel_path).is_none() {
                    continue;
                }
                for sym in resolve_slice_symbols(&graph, Some(rel_path), sym_name, 4) {
                    if resolved.len() >= MAX_SLICE_SPANS {
                        break;
                    }
                    if seen.insert((rel_path.to_owned(), sym.line_start, sym.line_end)) {
                        resolved.push((
                            raw_span.clone(),
                            rel_path.to_owned(),
                            sym.line_start,
                            sym.line_end,
                        ));
                    }
                }
            } else {
                let sym_name = raw_span.trim();
                if sym_name.is_empty() {
                    continue;
                }
                for sym in resolve_slice_symbols(&graph, None, sym_name, 4) {
                    if resolved.len() >= MAX_SLICE_SPANS {
                        break;
                    }
                    let Some(rel_path) = graph.file_path(sym.file_id) else {
                        continue;
                    };
                    if seen.insert((rel_path.to_owned(), sym.line_start, sym.line_end)) {
                        resolved.push((
                            raw_span.clone(),
                            rel_path.to_owned(),
                            sym.line_start,
                            sym.line_end,
                        ));
                    }
                }
            }
        }

        if resolved.is_empty() {
            return Ok(Vec::new());
        }
        let readable = walker::readable_paths_with_config(
            &self.paths.repo_root,
            &self.config,
            resolved
                .iter()
                .map(|(_, path, _, _)| path.as_str())
                .filter(|p| graph.file_id_by_path(p).is_some()),
        )?;
        let mut out = Vec::with_capacity(resolved.len());
        for (raw_span, rel_path, start_req, end_req) in resolved {
            if graph.file_id_by_path(&rel_path).is_none() || !readable.contains(&rel_path) {
                continue;
            }
            let Some(text) = read_confined_text(
                &readable,
                &self.paths.repo_root,
                &rel_path,
                self.config.index.max_file_size_bytes,
            ) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            let total = u32::try_from(lines.len()).unwrap_or(u32::MAX);
            if total == 0 {
                continue;
            }
            let ctx = context_lines.min(MAX_SLICE_CONTEXT_LINES);
            let start = start_req.saturating_sub(ctx).max(1).min(total);
            let max_end = start.saturating_add(MAX_SLICE_LINES_PER_SPAN);
            let end = end_req
                .saturating_add(ctx)
                .max(start)
                .min(total)
                .min(max_end);
            let mut body = String::new();
            for line_no in start..=end {
                if let Some(line_txt) = lines.get((line_no - 1) as usize) {
                    body.push_str(&format!("{line_no:>4} | {line_txt}\n"));
                }
            }
            out.push(SliceEntry {
                span: raw_span,
                path: rel_path,
                line_start: start,
                line_end: end,
                content: body,
            });
        }
        Ok(out)
    }

    pub fn format_slice(&self, slices: &[SliceEntry], max_tokens: usize) -> String {
        const OMITTED_RESERVE_TOKENS: usize = 14;
        let mut out = String::new();
        let mut omitted = 0usize;
        for (idx, s) in slices.iter().enumerate() {
            let has_more = idx + 1 < slices.len();
            let header = format!("--- {}:{}-{} ---\n", s.path, s.line_start, s.line_end);
            let cleaned = dedent_and_collapse_slice(&s.content);
            let block = format!("{header}{cleaned}");
            let reserve = if has_more || omitted > 0 {
                OMITTED_RESERVE_TOKENS
            } else {
                0
            };
            let usable = max_tokens.saturating_sub(reserve);
            let used = estimate_tokens(&out);
            let block_tok = estimate_tokens(&block);
            if used.saturating_add(block_tok) > usable {
                if out.is_empty() {
                    let (trimmed, _) = format_slice_block_truncated(&header, &cleaned, usable);
                    out.push_str(&trimmed);
                    continue;
                }
                omitted += 1;
                continue;
            }
            out.push_str(&block);
        }
        if omitted > 0 {
            let note = format!("# omitted: {omitted} spans (raise --max-tokens / maxTokens)\n");
            if estimate_tokens(&out) + estimate_tokens(&note) <= max_tokens {
                out.push_str(&note);
            }
        }
        enforce_token_budget(&out, max_tokens)
    }
}

/// Strip common leading indentation across numbered code lines (`  42|     code`)
/// and collapse runs of 2+ consecutive blank lines into 1 to save tokens without
/// losing line numbers or relative indentation.
pub fn dedent_and_collapse_slice(content: &str) -> String {
    let parsed: Vec<(&str, &str)> = content
        .lines()
        .map(|line| {
            if let Some(pos) = line.find("| ") {
                let prefix = &line[..pos + 2];
                let code = &line[pos + 2..];
                if prefix[..pos].trim().bytes().all(|b| b.is_ascii_digit())
                    && !prefix[..pos].trim().is_empty()
                {
                    return (prefix, code);
                }
            }
            ("", line)
        })
        .collect();

    let min_indent = parsed
        .iter()
        .filter(|(_, code)| !code.trim().is_empty())
        .map(|(_, code)| code.bytes().take_while(|&b| b == b' ').count())
        .min()
        .unwrap_or(0);

    let mut out = String::with_capacity(content.len());
    let mut prev_blank = false;
    for (prefix, code) in parsed {
        let is_blank = code.trim().is_empty();
        if is_blank {
            if prev_blank {
                continue;
            }
            prev_blank = true;
            out.push_str(prefix.trim_end());
            out.push('\n');
        } else {
            prev_blank = false;
            out.push_str(prefix);
            let stripped = code.get(min_indent..).unwrap_or(code);
            out.push_str(stripped.trim_end());
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::dedent_and_collapse_slice;

    #[test]
    fn dedent_strips_common_indent_and_collapses_blank_runs() {
        let input = "  10|         fn foo() {
  11|             bar();
  12| 
  13| 
  14|             baz();
  15|         }";
        let out = dedent_and_collapse_slice(input);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "  10| fn foo() {");
        assert_eq!(lines[1], "  11|     bar();");
        // Consecutive blank lines collapsed to a single blank line
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[3], "  14|     baz();");
        assert_eq!(lines[4], "  15| }");
    }

    #[test]
    fn dedent_handles_empty_string() {
        assert_eq!(dedent_and_collapse_slice(""), "");
    }
}
