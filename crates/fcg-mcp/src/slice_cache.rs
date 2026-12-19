use std::collections::HashMap;

use fcg_core::budget::{enforce_token_budget, estimate_tokens, format_slice_block_truncated};
use fcg_core::SliceEntry;

const MAX_SLICE_SESSION_CACHE: usize = 65_536;

/// Per-file cache of already-shown line numbers -> FNV-1a hash of the raw line text,
/// with an O(1) running count of cached lines for bounded eviction.
#[derive(Default)]
pub(crate) struct SliceSessionCache {
    files: HashMap<String, HashMap<u32, u64>>,
    total_lines: usize,
}

impl SliceSessionCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get(&self, path: &str) -> Option<&HashMap<u32, u64>> {
        self.files.get(path)
    }

    pub(crate) fn remove(&mut self, path: &str) {
        if let Some(removed) = self.files.remove(path) {
            self.total_lines = self.total_lines.saturating_sub(removed.len());
        }
    }

    fn clear(&mut self) {
        self.files.clear();
        self.total_lines = 0;
    }

    fn insert_lines(&mut self, path: &str, lines: &[(u32, u64, &str)]) {
        if self.total_lines.saturating_add(lines.len()) > MAX_SLICE_SESSION_CACHE {
            self.clear();
        }
        let entry = self.files.entry(path.to_owned()).or_default();
        for &(line_no, hash, _) in lines {
            if entry.insert(line_no, hash).is_none() {
                self.total_lines = self.total_lines.saturating_add(1);
            }
        }
    }
}

fn parse_numbered_slice_lines(content: &str, fallback_start: u32) -> Vec<(u32, u64, &str)> {
    content
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let line_no = line
                .find("| ")
                .and_then(|pos| line[..pos].trim().parse::<u32>().ok())
                .unwrap_or_else(|| fallback_start.saturating_add(u32::try_from(i).unwrap_or(0)));
            (line_no, fnv1a_64_bytes(line.as_bytes()), line)
        })
        .collect()
}

fn cache_slice_lines(seen_slices: &mut SliceSessionCache, path: &str, lines: &[(u32, u64, &str)]) {
    seen_slices.insert_lines(path, lines);
}

fn build_delta_slice_body(
    parsed: &[(u32, u64, &str)],
    file_cache: Option<&HashMap<u32, u64>>,
) -> (String, bool) {
    let Some(cache) = file_cache else {
        let raw: String = parsed.iter().map(|(_, _, l)| format!("{l}\n")).collect();
        return (fcg_core::dedent_and_collapse_slice(&raw), false);
    };
    let flags: Vec<bool> = parsed
        .iter()
        .map(|&(ln, h, _)| cache.get(&ln) == Some(&h))
        .collect();
    if !flags.is_empty() && flags.iter().all(|&c| c) {
        return (String::new(), true);
    }
    if flags.iter().all(|&c| !c) {
        let raw: String = parsed.iter().map(|(_, _, l)| format!("{l}\n")).collect();
        return (fcg_core::dedent_and_collapse_slice(&raw), false);
    }
    // Partial overlap: collapse contiguous cached runs of >= 3 lines into a marker.
    let mut out = String::new();
    let mut i = 0usize;
    while i < parsed.len() {
        if flags[i] {
            let run_start = i;
            while i < parsed.len() && flags[i] {
                i += 1;
            }
            if i - run_start >= 3 {
                let first_ln = parsed[run_start].0;
                let last_ln = parsed[i - 1].0;
                out.push_str(&format!(
                    "// ... lines {first_ln}-{last_ln} unchanged (already shown) ...\n"
                ));
            } else {
                for &(_, _, line) in &parsed[run_start..i] {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        } else {
            let run_start = i;
            while i < parsed.len() && !flags[i] {
                i += 1;
            }
            let chunk: String = parsed[run_start..i]
                .iter()
                .map(|(_, _, l)| format!("{l}\n"))
                .collect();
            out.push_str(&fcg_core::dedent_and_collapse_slice(&chunk));
        }
    }
    (out, false)
}

pub(crate) fn format_slice_deduped(
    slices: &[SliceEntry],
    max_tokens: usize,
    seen_slices: &mut SliceSessionCache,
) -> String {
    const OMITTED_RESERVE_TOKENS: usize = 14;
    let mut out = String::new();
    let mut omitted = 0usize;
    for (idx, s) in slices.iter().enumerate() {
        let has_more = idx + 1 < slices.len();
        let parsed = parse_numbered_slice_lines(&s.content, s.line_start);
        let (body, all_cached) = build_delta_slice_body(&parsed, seen_slices.get(&s.path));
        let header = format!("--- {}:{}-{} ---\n", s.path, s.line_start, s.line_end);
        let block = if all_cached {
            format!(
                "--- {}:{}-{} (unchanged; already shown earlier in session) ---\n",
                s.path, s.line_start, s.line_end
            )
        } else {
            format!("{header}{body}")
        };
        let reserve = if has_more || omitted > 0 {
            OMITTED_RESERVE_TOKENS
        } else {
            0
        };
        let usable = max_tokens.saturating_sub(reserve);
        let used = estimate_tokens(&out);
        let block_tok = estimate_tokens(&block);
        if used.saturating_add(block_tok) > usable {
            if out.is_empty() && !all_cached {
                let (trimmed, was_truncated) = format_slice_block_truncated(&header, &body, usable);
                if !was_truncated {
                    cache_slice_lines(seen_slices, &s.path, &parsed);
                }
                out.push_str(&trimmed);
                continue;
            }
            omitted += 1;
            continue;
        }
        if !all_cached {
            cache_slice_lines(seen_slices, &s.path, &parsed);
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

fn fnv1a_64_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
