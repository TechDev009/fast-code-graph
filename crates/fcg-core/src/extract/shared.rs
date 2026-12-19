use crate::ir::{compact_signature, ParsedFile, RawCall, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED};

/// Strip surrounding single, double, or backtick quotes from a string literal.
pub(crate) fn unquote(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 {
        let bytes = t.as_bytes();
        let (first, last) = (bytes[0], bytes[t.len() - 1]);
        if (first == b'"' && last == b'"')
            || (first == b'\'' && last == b'\'')
            || (first == b'`' && last == b'`')
        {
            return &t[1..t.len() - 1];
        }
    }
    t
}

/// Push an exported `SymbolKind::Route` symbol with a compacted signature and return its index.
pub(crate) fn push_route_symbol(
    parsed: &mut ParsedFile,
    route_path: String,
    raw_signature: &str,
    line_start: u32,
    line_end: u32,
) -> u32 {
    let idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
    let signature = compact_signature(raw_signature, 150);
    parsed.symbols.push(RawSymbol {
        name: route_path,
        parent: None,
        kind: SymbolKind::Route,
        line_start,
        line_end,
        signature,
        flags: SYM_FLAG_EXPORTED,
    });
    idx
}

/// Push an exported `SymbolKind::Route` symbol and wire a single handler call from it.
pub(crate) fn push_route_handler(
    parsed: &mut ParsedFile,
    route_path: String,
    raw_signature: &str,
    line_start: u32,
    line_end: u32,
    receiver: Option<String>,
    callee: String,
) {
    let idx = push_route_symbol(parsed, route_path, raw_signature, line_start, line_end);
    parsed.calls.push(RawCall {
        caller_sym_idx: Some(idx),
        receiver,
        callee,
        line: line_start,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Lang;

    #[test]
    fn unquote_strips_matching_quotes_only() {
        assert_eq!(unquote("\"hello\""), "hello");
        assert_eq!(unquote("'world'"), "world");
        assert_eq!(unquote("`/api/v1`"), "/api/v1");
        assert_eq!(unquote("  'spaced'  "), "spaced");
        assert_eq!(unquote("\"mismatched'"), "\"mismatched'");
        assert_eq!(unquote("plain"), "plain");
    }

    #[test]
    fn push_route_handler_records_route_symbol_and_call() {
        let mut parsed = ParsedFile::empty(Lang::Python, b"");
        push_route_handler(
            &mut parsed,
            "/users".to_string(),
            "GET /users -> list_users",
            10,
            15,
            Some("UserController".to_string()),
            "list_users".to_string(),
        );
        assert_eq!(parsed.symbols.len(), 1);
        assert_eq!(parsed.symbols[0].kind, SymbolKind::Route);
        assert_eq!(parsed.symbols[0].name, "/users");
        assert_eq!(parsed.calls.len(), 1);
        assert_eq!(parsed.calls[0].caller_sym_idx, Some(0));
        assert_eq!(parsed.calls[0].callee, "list_users");
    }
}
