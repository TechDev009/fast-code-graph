/// Conservative token estimator (~3.8 bytes per token for code/paths).
pub fn estimate_tokens(text: &str) -> usize {
    text.len().saturating_mul(10).div_ceil(38)
}

/// Exact maximum byte length whose `estimate_tokens` is `<= max_tokens`.
pub fn max_bytes_for_tokens(max_tokens: usize) -> usize {
    max_tokens.saturating_mul(38) / 10
}

/// Largest valid UTF-8 char boundary `<= max_bytes.min(s.len())`.
pub fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut idx = max_bytes.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// UTF-8-safe prefix truncation to at most `max_bytes` bytes.
pub fn truncate_utf8_to_bytes(s: &str, max_bytes: usize) -> &str {
    &s[..floor_char_boundary(s, max_bytes)]
}

/// Hard invariant guard: guarantees `estimate_tokens(&result) <= max_tokens`
/// regardless of line length, banners, or multi-byte UTF-8 sequences.
pub fn enforce_token_budget(text: &str, max_tokens: usize) -> String {
    if estimate_tokens(text) <= max_tokens {
        return text.to_owned();
    }
    let max_bytes = max_bytes_for_tokens(max_tokens);
    if max_bytes == 0 {
        return String::new();
    }
    const NOTICE: &str = "\n# ... (truncated to maxTokens)\n";
    if max_bytes <= NOTICE.len() {
        return truncate_utf8_to_bytes(text, max_bytes).to_owned();
    }
    let body_budget = max_bytes - NOTICE.len();
    let mut cut = floor_char_boundary(text, body_budget);
    // Prefer a clean newline boundary when it preserves most of the body.
    if let Some(nl) = text[..cut].rfind('\n') {
        if nl >= body_budget.saturating_mul(3) / 5 {
            cut = nl;
        }
    }
    let mut out = String::with_capacity(cut + NOTICE.len());
    out.push_str(&text[..cut]);
    out.push_str(NOTICE);
    out
}

/// Formats a single slice block (`header` + `content`) strictly within `max_tokens`,
/// truncating both multi-line spans and oversized single lines UTF-8-safely while reserving
/// space for the truncation notice. Returns `(formatted, was_truncated)`.
pub fn format_slice_block_truncated(
    header: &str,
    content: &str,
    max_tokens: usize,
) -> (String, bool) {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    if header.len().saturating_add(content.len()) <= max_bytes {
        let mut full = String::with_capacity(header.len() + content.len());
        full.push_str(header);
        full.push_str(content);
        return (full, false);
    }

    const LINE_TRUNC_NOTICE: &str = "# ... (truncated; raise maxTokens)\n";
    let mut out = String::with_capacity(max_bytes.min(32_768));
    if header.len().saturating_add(LINE_TRUNC_NOTICE.len()) >= max_bytes {
        let combined = format!("{header}{content}");
        return (enforce_token_budget(&combined, max_tokens), true);
    }

    out.push_str(header);
    let body_limit = max_bytes.saturating_sub(LINE_TRUNC_NOTICE.len());
    let lines: Vec<&str> = content.lines().collect();
    let mut kept = 0usize;
    let mut line_clipped = false;

    for line in &lines {
        let needed = line.len().saturating_add(1);
        if out.len().saturating_add(needed) <= body_limit {
            out.push_str(line);
            out.push('\n');
            kept += 1;
            continue;
        }
        // If no complete line fits (e.g., minified JS or huge single-line config),
        // include a UTF-8-safe prefix of this line rather than exceeding the budget.
        if kept == 0 {
            let avail = body_limit.saturating_sub(out.len());
            if avail > 4 {
                let prefix = truncate_utf8_to_bytes(line, avail - 4);
                out.push_str(prefix);
                out.push_str("...\n");
                line_clipped = true;
            }
        }
        break;
    }

    let dropped = lines.len().saturating_sub(kept);
    if dropped > 0 || line_clipped {
        let specific = if line_clipped {
            format!(
                "# ... (line truncated; {dropped} lines omitted; raise --max-tokens / maxTokens)\n"
            )
        } else {
            format!(
                "# ... ({dropped} lines truncated; raise --max-tokens / maxTokens or slice span)\n"
            )
        };
        if out.len().saturating_add(specific.len()) <= max_bytes {
            out.push_str(&specific);
        } else if out.len().saturating_add(LINE_TRUNC_NOTICE.len()) <= max_bytes {
            out.push_str(LINE_TRUNC_NOTICE);
        }
    }

    if estimate_tokens(&out) > max_tokens {
        (enforce_token_budget(&out, max_tokens), true)
    } else {
        (out, true)
    }
}

/// Accumulates compact pipe-delimited lines under a strict `max_tokens` budget.
pub struct BudgetedWriter {
    buf: String,
    max_tokens: usize,
    shown: usize,
    omitted: usize,
}

impl BudgetedWriter {
    pub fn new(header: &str, max_tokens: usize) -> Self {
        let max_tokens = max_tokens.max(16);
        let mut buf = String::with_capacity(max_tokens.saturating_mul(4).min(32_768));
        buf.push_str(header);
        if !buf.ends_with('\n') {
            buf.push('\n');
        }
        Self {
            buf,
            max_tokens,
            shown: 0,
            omitted: 0,
        }
    }

    pub fn push_line(&mut self, line: &str) -> bool {
        let projected = estimate_tokens(&self.buf) + estimate_tokens(line) + 12;
        if projected > self.max_tokens {
            if self.shown > 0 {
                self.omitted += 1;
                return false;
            }
            // First row exceeds budget: clip it to fit rather than blowing max_tokens.
            let max_bytes = max_bytes_for_tokens(self.max_tokens.saturating_sub(12));
            let avail = max_bytes.saturating_sub(self.buf.len());
            if avail > 5 {
                let prefix = truncate_utf8_to_bytes(line, avail - 4);
                self.buf.push_str(prefix);
                self.buf.push_str("...\n");
                self.shown += 1;
                return true;
            }
            self.omitted += 1;
            return false;
        }
        self.buf.push_str(line);
        if !line.ends_with('\n') {
            self.buf.push('\n');
        }
        self.shown += 1;
        true
    }

    /// Counts rows the caller held back itself, so the footer reports them.
    pub fn omit(&mut self, rows: usize) {
        self.omitted += rows;
    }

    pub fn shown(&self) -> usize {
        self.shown
    }

    pub fn omitted(&self) -> usize {
        self.omitted
    }

    pub fn finish(mut self, extra_footer: Option<&str>) -> String {
        if self.omitted > 0 || extra_footer.is_some() {
            let mut footer = format!("# omitted: {}", self.omitted);
            if let Some(hint) = extra_footer {
                footer.push_str(" (");
                footer.push_str(hint);
                footer.push(')');
            }
            footer.push('\n');
            if estimate_tokens(&self.buf) + estimate_tokens(&footer) <= self.max_tokens {
                self.buf.push_str(&footer);
            } else {
                let short = format!("# omitted: {}\n", self.omitted);
                if estimate_tokens(&self.buf) + estimate_tokens(&short) <= self.max_tokens {
                    self.buf.push_str(&short);
                }
            }
        }
        enforce_token_budget(&self.buf, self.max_tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforce_token_budget_respects_utf8_boundaries_and_limit() {
        let text = "αβγδεζηθικλμνξοπρστυφχψω ".repeat(40);
        let trimmed = enforce_token_budget(&text, 20);
        assert!(estimate_tokens(&trimmed) <= 20);
        assert!(trimmed.is_char_boundary(trimmed.len()));
    }

    #[test]
    fn budgeted_writer_stops_when_budget_reached() {
        let mut w = BudgetedWriter::new("# header", 15);
        assert!(w.push_line("header line"));
        let mut pushed_all = true;
        for i in 0..30 {
            if !w.push_line(&format!("item number {i} with extra words")) {
                pushed_all = false;
                break;
            }
        }
        assert!(!pushed_all);
        let out = w.finish(None);
        assert!(estimate_tokens(&out) <= 15);
    }
}
