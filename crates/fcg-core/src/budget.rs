/// Conservative token estimator (~3.8 bytes per token for code/paths).
pub fn estimate_tokens(text: &str) -> usize {
    (text.len() * 10).div_ceil(38)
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
        let mut buf = String::with_capacity(max_tokens.saturating_mul(4).min(32_768));
        buf.push_str(header);
        if !buf.ends_with('\n') {
            buf.push('\n');
        }
        Self {
            buf,
            max_tokens: max_tokens.max(64),
            shown: 0,
            omitted: 0,
        }
    }

    pub fn push_line(&mut self, line: &str) -> bool {
        let projected = estimate_tokens(&self.buf) + estimate_tokens(line) + 12;
        if self.shown > 0 && projected > self.max_tokens {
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

    pub fn shown(&self) -> usize {
        self.shown
    }

    pub fn omitted(&self) -> usize {
        self.omitted
    }

    pub fn finish(mut self, extra_footer: Option<&str>) -> String {
        if self.omitted > 0 || extra_footer.is_some() {
            self.buf.push_str("# omitted: ");
            self.buf.push_str(&self.omitted.to_string());
            if let Some(hint) = extra_footer {
                self.buf.push_str(" (");
                self.buf.push_str(hint);
                self.buf.push(')');
            }
            self.buf.push('\n');
        }
        self.buf
    }
}
