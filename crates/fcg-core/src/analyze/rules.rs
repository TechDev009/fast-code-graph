//! Iterative, depth-bounded Tree-sitter AST rules for `fcg audit`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::ast_scan::{parse_tree, walk_ast};
use crate::ir::Lang;

use super::{AuditCategory, AuditFinding, AuditSeverity};

const MAX_FINDINGS_PER_FILE: usize = 64;

const TAINT_SOURCES: &[&str] = &[
    "req.query",
    "req.body",
    "req.params",
    "req.headers",
    "request.query",
    "request.body",
    "request.args",
    "request.form",
    "request.json",
    "process.argv",
    "sys.argv",
    "env::var",
    "os.getenv",
    "searchParams.get",
];

const TAINT_SINKS: &[&str] = &[
    "eval",
    "exec",
    "execSync",
    "spawnSync",
    "Command::new",
    "os.system",
    "subprocess.run",
    "subprocess.Popen",
    "dangerouslySetInnerHTML",
    "innerHTML",
    "queryRaw",
    "executeRaw",
];

const SANITIZERS: &[&str] = &[
    "escape",
    "sanitize",
    "encode",
    "parseInt",
    "Number(",
    "validate",
    "canonicalize",
    "resolve_contained",
    "is_safe",
    "shell_escape",
];

/// Cached per-file semantic summary stored in `cas-sem` (`NS_FUNC_SUMMARY`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileSemanticSummary {
    pub findings: Vec<AuditFinding>,
    /// Ordered lock pairs `(lock_a, lock_b, line)` acquired within the same function.
    pub lock_pairs: Vec<(String, String, u32)>,
    /// Functions whose parameter directly reaches a dangerous sink: `(func_name, line, sink)`.
    pub param_to_sink_funcs: Vec<(String, u32, String)>,
    /// Calls passing a tainted identifier to another function: `(line, caller_sym, callee_name)`.
    pub tainted_calls: Vec<(u32, String, String)>,
}

/// Runs bounded Tree-sitter semantic analysis on a single source file.
pub fn analyze_file_bytes(rel_path: &str, lang: Lang, bytes: &[u8]) -> FileSemanticSummary {
    let mut summary = FileSemanticSummary::default();
    super::security::scan_hardcoded_secrets(rel_path, bytes, &mut summary.findings);
    let Some((_, tree)) = parse_tree(lang, bytes) else {
        return summary;
    };

    walk_ast(tree.root_node(), |node| {
        if summary.findings.len() >= MAX_FINDINGS_PER_FILE {
            return false;
        }
        let kind = node.kind();
        if is_catch_node(kind) {
            check_empty_catch(rel_path, node, bytes, &mut summary);
        } else if is_function_node(kind) {
            analyze_function_body(rel_path, lang, node, bytes, &mut summary);
        }
        true
    });

    summary
}

fn is_catch_node(kind: &str) -> bool {
    matches!(
        kind,
        "catch_clause" | "except_clause" | "rescue" | "catch_block"
    )
}

fn is_function_node(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "function_declaration"
            | "method_definition"
            | "function_definition"
            | "arrow_function"
            | "method_declaration"
    )
}

fn check_empty_catch(
    rel_path: &str,
    catch_node: Node<'_>,
    bytes: &[u8],
    summary: &mut FileSemanticSummary,
) {
    let mut cursor = catch_node.walk();
    for child in catch_node.children(&mut cursor) {
        if matches!(
            child.kind(),
            "statement_block" | "block" | "compound_statement"
        ) {
            let mut inner = child.walk();
            let has_code = child.named_children(&mut inner).any(|n| {
                !matches!(
                    n.kind(),
                    "comment" | "line_comment" | "block_comment" | "pass_statement"
                )
            });
            if !has_code {
                let pos = catch_node.start_position();
                summary.findings.push(AuditFinding {
                    rule_id: "FCG-ERR-001".to_owned(),
                    severity: AuditSeverity::Medium,
                    category: AuditCategory::ErrorHandling,
                    file_path: rel_path.to_owned(),
                    line: u32::try_from(pos.row + 1).unwrap_or(u32::MAX),
                    col: u32::try_from(pos.column + 1).unwrap_or(u32::MAX),
                    symbol: node_snippet(catch_node, bytes, 48),
                    message: "empty catch/except block silently swallows errors".to_owned(),
                    trace: Vec::new(),
                    lsp_verified: false,
                    lsp_type: None,
                });
            }
            return;
        }
    }
}

fn analyze_function_body(
    rel_path: &str,
    lang: Lang,
    fn_node: Node<'_>,
    bytes: &[u8],
    summary: &mut FileSemanticSummary,
) {
    let fn_name = extract_fn_name(fn_node, bytes).unwrap_or_else(|| "<anonymous>".to_owned());
    let params = extract_param_names(fn_node, bytes);
    let mut tainted_vars: HashSet<String> = HashSet::new();
    let mut sql_vars: HashSet<String> = HashSet::new();
    // Stack of currently held locks: (lock_name, acquired_line, lexical_brace_depth).
    let mut held_locks: Vec<(String, u32, i32)> = Vec::new();
    let mut brace_depth: i32 = 0;

    let body_text = node_text(fn_node, bytes);
    let fn_start_line = u32::try_from(fn_node.start_position().row + 1).unwrap_or(1);

    for (offset, raw_line) in body_text.lines().enumerate() {
        let line_no = fn_start_line.saturating_add(u32::try_from(offset).unwrap_or(0));
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('#')
            || trimmed.starts_with('*')
        {
            continue;
        }

        let depth_before = brace_depth;
        let min_depth = scan_line_brace_depths(trimmed, &mut brace_depth);
        // Release any lock whose enclosing block closed before/on this line.
        held_locks.retain(|(_, _, d)| *d <= min_depth);

        // 1. Track scope-aware lock acquisitions and lock-held-across-await.
        if let Some(lock_name) = extract_lock_target(trimmed) {
            if let Some((prev_lock, _, _)) = held_locks.last() {
                if prev_lock != &lock_name {
                    summary
                        .lock_pairs
                        .push((prev_lock.clone(), lock_name.clone(), line_no));
                }
            }
            // Temporary lock expressions without a binding drop at `;` (unless opening a block like `if let`).
            let opens_block = brace_depth > depth_before;
            let is_bound = trimmed.starts_with("let ")
                || trimmed.starts_with("if let ")
                || trimmed.starts_with("while let ")
                || trimmed.starts_with("const ")
                || trimmed.starts_with("var ")
                || trimmed.contains(" = ")
                || trimmed.contains(":=");
            if is_bound || opens_block {
                let lock_scope = if opens_block {
                    brace_depth
                } else {
                    depth_before
                };
                held_locks.push((lock_name, line_no, lock_scope));
            }
        }
        if trimmed.contains("drop(") || trimmed.contains(".unlock()") {
            held_locks.pop();
        }
        if let Some((lock_name, lock_line, _)) = held_locks.last().cloned() {
            if (trimmed.contains(".await")
                || trimmed.starts_with("await ")
                || trimmed.contains(" await "))
                && line_no > lock_line
                && summary.findings.len() < MAX_FINDINGS_PER_FILE
            {
                summary.findings.push(AuditFinding {
                    rule_id: "FCG-ASYNC-001".to_owned(),
                    severity: AuditSeverity::High,
                    category: AuditCategory::Concurrency,
                    file_path: rel_path.to_owned(),
                    line: line_no,
                    col: 1,
                    symbol: fn_name.clone(),
                    message: format!(
                        "lock `{lock_name}` acquired at L{lock_line} appears held across an `await` point"
                    ),
                    trace: Vec::new(),
                    lsp_verified: false,
                    lsp_type: None,
                });
                held_locks.pop();
            }
        }
        // Pop locks whose scope closed on the same line (e.g. `{ let _g = m.lock(); }`).
        held_locks.retain(|(_, _, d)| *d <= brace_depth);

        // 2. Track intra-procedural taint sources and local assignments (ignoring quoted strings).
        let code_owned = strip_quoted_strings(trimmed, lang);
        let code = code_owned.as_str();
        let sanitized = SANITIZERS.iter().any(|s| code.contains(s));
        let has_source = TAINT_SOURCES.iter().any(|src| code.contains(src));
        let refs_tainted = tainted_vars.iter().any(|v| contains_ident(code, v));
        let assigned = extract_assigned_ident(code);
        if !sanitized && (has_source || refs_tainted) {
            if let Some(ref lhs) = assigned {
                tainted_vars.insert(lhs.clone());
            }
        }

        // 2b. High-signal path traversal (`FCG-TAINT-003`) and interpolated SQL (`FCG-SQL-001`).
        super::security::check_path_traversal_line(
            rel_path,
            &fn_name,
            line_no,
            code,
            !sanitized && (has_source || refs_tainted),
            &mut summary.findings,
        );
        super::security::check_sql_injection_line(
            rel_path,
            &fn_name,
            line_no,
            trimmed,
            assigned.as_deref(),
            &mut sql_vars,
            &mut summary.findings,
        );

        // 3. Check dangerous sinks.
        for &sink in TAINT_SINKS {
            if !code.contains(sink) || sanitized {
                continue;
            }
            if has_source || refs_tainted {
                if summary.findings.len() < MAX_FINDINGS_PER_FILE {
                    summary.findings.push(AuditFinding {
                        rule_id: "FCG-TAINT-001".to_owned(),
                        severity: AuditSeverity::High,
                        category: AuditCategory::Taint,
                        file_path: rel_path.to_owned(),
                        line: line_no,
                        col: 1,
                        symbol: fn_name.clone(),
                        message: format!(
                            "untrusted input reaches dangerous sink `{sink}` without sanitization"
                        ),
                        trace: Vec::new(),
                        lsp_verified: false,
                        lsp_type: None,
                    });
                }
            } else if params.iter().any(|p| contains_ident(code, p)) {
                summary
                    .param_to_sink_funcs
                    .push((fn_name.clone(), line_no, sink.to_owned()));
            }
        }

        // 4. Record calls forwarding tainted vars for interprocedural CSR propagation.
        if !sanitized && (has_source || refs_tainted) {
            if let Some(callee) = extract_call_ident(code) {
                if !TAINT_SINKS.contains(&callee.as_str()) {
                    summary
                        .tainted_calls
                        .push((line_no, fn_name.clone(), callee));
                }
            }
        }
    }
}

fn node_text<'a>(node: Node<'_>, bytes: &'a [u8]) -> &'a str {
    node.utf8_text(bytes).unwrap_or("")
}

fn node_snippet(node: Node<'_>, bytes: &[u8], max_chars: usize) -> String {
    node_text(node, bytes)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

fn extract_fn_name(fn_node: Node<'_>, bytes: &[u8]) -> Option<String> {
    if let Some(name_node) = fn_node.child_by_field_name("name") {
        let txt = node_text(name_node, bytes).trim();
        if !txt.is_empty() {
            return Some(txt.to_owned());
        }
    }
    None
}

fn extract_param_names(fn_node: Node<'_>, bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let Some(params) = fn_node.child_by_field_name("parameters") else {
        return out;
    };
    let mut stack = vec![params];
    while let Some(n) = stack.pop() {
        if matches!(
            n.kind(),
            "identifier" | "shorthand_property_identifier_pattern"
        ) {
            let name = node_text(n, bytes).trim();
            if name.len() >= 2 && !matches!(name, "self" | "this" | "ctx") {
                out.push(name.to_owned());
            }
            continue;
        }
        let mut cursor = n.walk();
        for child in n.children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}

fn extract_lock_target(line: &str) -> Option<String> {
    for suffix in [".lock(", ".write(", ".read(", ".acquire("] {
        if let Some(pos) = line.find(suffix) {
            let before = &line[..pos];
            let ident: String = before
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if !ident.is_empty() {
                return Some(ident);
            }
        }
    }
    None
}

fn extract_assigned_ident(line: &str) -> Option<String> {
    let stripped = line
        .trim_start_matches("let mut ")
        .trim_start_matches("let ")
        .trim_start_matches("const ")
        .trim_start_matches("var ");
    let (lhs, _) = stripped.split_once('=')?;
    if lhs.ends_with('!') || lhs.ends_with('<') || lhs.ends_with('>') {
        return None;
    }
    let ident = lhs.split(':').next()?.trim().trim_start_matches('*');
    if !ident.is_empty()
        && ident != "_"
        && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        Some(ident.to_owned())
    } else {
        None
    }
}

fn extract_call_ident(line: &str) -> Option<String> {
    let paren = line.find('(')?;
    let before = &line[..paren];
    let ident: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if ident.len() >= 2 && !matches!(ident.as_str(), "if" | "for" | "while" | "match" | "return") {
        Some(ident)
    } else {
        None
    }
}

pub(super) fn contains_ident(haystack: &str, ident: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = ident.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(ident) {
        let pos = start + rel;
        let end = pos + needle.len();
        let left_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Updates `depth` across `line` while ignoring string/char literals and `//` comments,
/// returning the minimum brace depth reached on the line.
fn scan_line_brace_depths(line: &str, depth: &mut i32) -> i32 {
    let bytes = line.as_bytes();
    let mut min_depth = *depth;
    let mut i = 0usize;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        if b == b'"' || (b == b'\'' && i + 2 < bytes.len() && bytes[i + 2] == b'\'') {
            in_quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'{' {
            *depth += 1;
        } else if b == b'}' {
            *depth = (*depth - 1).max(0);
            min_depth = min_depth.min(*depth);
        }
        i += 1;
    }
    min_depth
}

/// Replaces contents of quoted string literals with spaces so inline fixture strings do not
/// trigger false-positive taint or sink matches. Preserves Rust lifetimes (`'a`) and JS template
/// literals (`` `...${x}...` ``).
fn strip_quoted_strings(line: &str, lang: Lang) -> String {
    let strip_single = !matches!(lang, Lang::Rust);
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut in_quote: Option<char> = None;
    while let Some(ch) = chars.next() {
        if let Some(q) = in_quote {
            if ch == '\\' {
                let _ = chars.next();
                out.push(' ');
                continue;
            }
            if ch == q {
                in_quote = None;
                out.push(q);
            } else {
                out.push(' ');
            }
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            break;
        }
        if ch == '"' || (strip_single && ch == '\'') {
            in_quote = Some(ch);
            out.push(ch);
            continue;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoted_fixture_strings_do_not_trigger_taint_findings() {
        let src = r#"
fn make_fixture() {
    let _s = "export function alpha(req: any) { const x = req.query.cmd; eval(x); }";
}
"#;
        let summary = analyze_file_bytes("src/fixture_helper.rs", Lang::Rust, src.as_bytes());
        assert!(
            summary.findings.is_empty(),
            "quoted fixture string must not emit taint findings: {:?}",
            summary.findings
        );
    }

    use super::*;

    #[test]
    fn scoped_sequential_locks_do_not_false_positive_while_nested_locks_do() {
        let safe_src = r#"
fn request(&self) {
    {
        let mut map = self.pending.lock().unwrap();
        map.insert(1, 2);
    }
    {
        let mut stdin = self.stdin.lock().unwrap();
        write(&mut stdin);
    }
    if let Ok(mut map) = self.pending.lock() {
        map.remove(&1);
    }
}
"#;
        let safe = analyze_file_bytes("src/client.rs", Lang::Rust, safe_src.as_bytes());
        assert!(
            safe.lock_pairs.is_empty(),
            "sequential scoped locks must not record lock_pairs: {:?}",
            safe.lock_pairs
        );

        let nested_src = r#"
fn bad_order(&self) {
    let _a = self.pending.lock().unwrap();
    let _b = self.stdin.lock().unwrap();
}
"#;
        let nested = analyze_file_bytes("src/bad.rs", Lang::Rust, nested_src.as_bytes());
        assert_eq!(nested.lock_pairs.len(), 1);
        assert_eq!(nested.lock_pairs[0].0, "self.pending");
        assert_eq!(nested.lock_pairs[0].1, "self.stdin");
    }
}
