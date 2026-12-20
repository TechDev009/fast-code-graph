//! High-signal, low-noise security rules for `fcg audit`:
//! - `FCG-SEC-001`: hardcoded private key, JWT, AWS access key, or bearer secret literals
//! - `FCG-TAINT-003`: path traversal sinks receiving unsanitized request/env/CLI input
//! - `FCG-SQL-001`: string-interpolated SQL queries passed to `.query` / `.execute`

use std::collections::HashSet;

use super::{AuditCategory, AuditFinding, AuditSeverity};

const MAX_SECURITY_FINDINGS: usize = 64;

const PATH_SINKS: &[&str] = &[
    "fs::read(",
    "fs::read_to_string(",
    "fs::write(",
    "File::open(",
    "readFileSync(",
    "os.Open(",
];

const SQL_VERBS: &[&str] = &["select ", "insert ", "update ", "delete "];

const SQL_EXEC_CALLS: &[&str] = &[".query(", ".execute(", ".queryRaw(", ".executeRaw("];

/// Returns `true` for test fixtures, mocks, examples, and `.env.example` paths where
/// dummy credentials are expected.
pub(super) fn is_fixture_or_example_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    let has_seg = |seg: &str| lower.starts_with(seg) || lower.contains(&format!("/{seg}"));
    lower.ends_with(".env.example")
        || has_seg("fixtures/")
        || has_seg("fixture/")
        || has_seg("mocks/")
        || has_seg("mock/")
        || has_seg("examples/")
        || has_seg("example/")
        || has_seg("tests/")
        || lower.ends_with("_test.rs")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".test.js")
        || lower.ends_with(".spec.js")
        || lower.ends_with("_test.py")
        || lower.ends_with("_test.go")
}

/// Scans raw file lines for hardcoded secrets (`FCG-SEC-001`), skipping fixture/example files
/// and obvious placeholder strings.
pub(super) fn scan_hardcoded_secrets(
    rel_path: &str,
    bytes: &[u8],
    findings: &mut Vec<AuditFinding>,
) {
    if is_fixture_or_example_path(rel_path) {
        return;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    for (idx, raw_line) in text.lines().enumerate() {
        if findings.len() >= MAX_SECURITY_FINDINGS {
            return;
        }
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('#')
            || trimmed.starts_with('*')
        {
            continue;
        }
        if let Some(kind) = detect_secret_literal(trimmed) {
            let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
            findings.push(AuditFinding {
                rule_id: "FCG-SEC-001".to_owned(),
                severity: AuditSeverity::High,
                category: AuditCategory::Security,
                file_path: rel_path.to_owned(),
                line: line_no,
                col: 1,
                symbol: kind.to_owned(),
                message: format!("hardcoded {kind} literal detected"),
                trace: Vec::new(),
                lsp_verified: false,
                lsp_type: None,
            });
        }
    }
}

fn detect_secret_literal(line: &str) -> Option<&'static str> {
    if contains_private_key_header(line) {
        return Some("private key");
    }
    if contains_aws_access_key(line) {
        return Some("AWS access key");
    }
    if contains_jwt_literal(line) {
        return Some("JWT token");
    }
    if contains_bearer_secret(line) {
        return Some("bearer token");
    }
    None
}

fn is_placeholder(token: &str) -> bool {
    let upper = token.to_ascii_uppercase();
    upper.contains("EXAMPLE")
        || upper.contains("YOUR_")
        || upper.contains("PLACEHOLDER")
        || upper.contains("DUMMY")
        || upper.contains("REPLACE")
        || upper.contains("XXX")
        || token.contains('{')
        || token.contains('<')
        || token.contains('$')
}

fn contains_private_key_header(line: &str) -> bool {
    // Split marker prefix so this detector does not trigger on its own source file.
    const BEGIN_PREFIX: &str = "-----BEG";
    const BEGIN_TAIL: &str = "IN ";
    let mut start = 0usize;
    while let Some(rel) = line[start..].find(BEGIN_PREFIX) {
        let pos = start + rel;
        let rest = &line[pos + BEGIN_PREFIX.len()..];
        if let Some(after_begin) = rest.strip_prefix(BEGIN_TAIL) {
            for label in [
                "PRIVATE KEY-----",
                "RSA PRIVATE KEY-----",
                "EC PRIVATE KEY-----",
                "OPENSSH PRIVATE KEY-----",
            ] {
                if after_begin.starts_with(label) {
                    return true;
                }
            }
        }
        start = pos + BEGIN_PREFIX.len();
    }
    false
}

fn contains_aws_access_key(line: &str) -> bool {
    let prefix = ["AK", "IA"].concat();
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = line[start..].find(&prefix) {
        let pos = start + rel;
        let end = pos + 20;
        if end <= bytes.len() {
            let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            let candidate = &line[pos..end];
            if left_ok
                && right_ok
                && candidate[4..]
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && !is_placeholder(candidate)
            {
                return true;
            }
        }
        start = pos + 4;
    }
    false
}

fn contains_jwt_literal(line: &str) -> bool {
    let prefix = ["ey", "J"].concat();
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = line[start..].find(&prefix) {
        let pos = start + rel;
        let left_ok =
            pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
        if left_ok {
            let tail = &line[pos..];
            let token_len = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                .count();
            let token = &tail[..token_len];
            let mut parts = token.split('.');
            if let (Some(h), Some(p), Some(s), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                if h.len() >= 10 && p.len() >= 10 && s.len() >= 10 && !is_placeholder(token) {
                    return true;
                }
            }
        }
        start = pos + prefix.len();
    }
    false
}

fn contains_bearer_secret(line: &str) -> bool {
    let needle = ["Bea", "rer "].concat();
    let mut start = 0usize;
    while let Some(rel) = line[start..].find(&needle) {
        let pos = start + rel;
        // Require the literal to be inside quotes so headers built dynamically or comments skip.
        let before = &line[..pos];
        let in_quotes = before.contains('"') || before.contains('\'');
        if in_quotes {
            let rest = &line[pos + needle.len()..];
            let token_len = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
                .count();
            let token = &rest[..token_len];
            let has_digit = token.bytes().any(|b| b.is_ascii_digit());
            if token.len() >= 20 && has_digit && !is_placeholder(token) {
                return true;
            }
        }
        start = pos + needle.len();
    }
    false
}

/// Checks whether a line invokes a path traversal sink with unsanitized tainted input (`FCG-TAINT-003`).
pub(super) fn check_path_traversal_line(
    rel_path: &str,
    fn_name: &str,
    line_no: u32,
    trimmed: &str,
    is_unsanitized_taint: bool,
    findings: &mut Vec<AuditFinding>,
) {
    if !is_unsanitized_taint || findings.len() >= MAX_SECURITY_FINDINGS {
        return;
    }
    for &sink in PATH_SINKS {
        if line_contains_path_sink(trimmed, sink) {
            findings.push(AuditFinding {
                rule_id: "FCG-TAINT-003".to_owned(),
                severity: AuditSeverity::High,
                category: AuditCategory::Taint,
                file_path: rel_path.to_owned(),
                line: line_no,
                col: 1,
                symbol: fn_name.to_owned(),
                message: format!(
                    "untrusted input reaches filesystem sink `{}` without path validation",
                    sink.trim_end_matches('(')
                ),
                trace: Vec::new(),
                lsp_verified: false,
                lsp_type: None,
            });
            return;
        }
    }
    if has_standalone_open_call(trimmed) {
        findings.push(AuditFinding {
            rule_id: "FCG-TAINT-003".to_owned(),
            severity: AuditSeverity::High,
            category: AuditCategory::Taint,
            file_path: rel_path.to_owned(),
            line: line_no,
            col: 1,
            symbol: fn_name.to_owned(),
            message: "untrusted input reaches filesystem sink `open` without path validation"
                .to_owned(),
            trace: Vec::new(),
            lsp_verified: false,
            lsp_type: None,
        });
    }
}

fn line_contains_path_sink(trimmed: &str, sink: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = trimmed[start..].find(sink) {
        let pos = start + rel;
        let left_ok =
            pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
        if left_ok {
            return true;
        }
        start = pos + sink.len();
    }
    false
}

/// Matches Python/POSIX `open(` while ignoring qualified methods like `Engine::open(`.
fn has_standalone_open_call(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = trimmed[start..].find("open(") {
        let pos = start + rel;
        let prev = pos.checked_sub(1).map(|i| bytes[i]);
        let standalone = match prev {
            None => true,
            Some(b) => !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':')),
        };
        if standalone {
            return true;
        }
        start = pos + 5;
    }
    false
}

/// Returns `true` when `trimmed` constructs a string-interpolated SQL query string.
pub(super) fn is_interpolated_sql(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    let has_sql = SQL_VERBS.iter().any(|v| lower.contains(v));
    if !has_sql {
        return false;
    }
    let rust_fmt = lower.contains("format!(") && trimmed.contains('{');
    let js_tpl = trimmed.contains('`') && trimmed.contains("${");
    let py_fstr = (lower.contains("f\"") || lower.contains("f'")) && trimmed.contains('{');
    rust_fmt || js_tpl || py_fstr
}

/// Checks whether a line executes a string-interpolated SQL query (`FCG-SQL-001`),
/// either directly on the same line or via a previously assigned interpolated SQL variable.
pub(super) fn check_sql_injection_line(
    rel_path: &str,
    fn_name: &str,
    line_no: u32,
    trimmed: &str,
    assigned_ident: Option<&str>,
    sql_vars: &mut HashSet<String>,
    findings: &mut Vec<AuditFinding>,
) {
    let interp = is_interpolated_sql(trimmed);
    if interp {
        if let Some(lhs) = assigned_ident {
            sql_vars.insert(lhs.to_owned());
        }
    }
    if findings.len() >= MAX_SECURITY_FINDINGS {
        return;
    }
    let exec_call = SQL_EXEC_CALLS.iter().find(|c| trimmed.contains(*c));
    let Some(call) = exec_call else {
        return;
    };
    let refs_sql_var = sql_vars
        .iter()
        .any(|v| super::rules::contains_ident(trimmed, v));
    if interp || refs_sql_var {
        findings.push(AuditFinding {
            rule_id: "FCG-SQL-001".to_owned(),
            severity: AuditSeverity::High,
            category: AuditCategory::Security,
            file_path: rel_path.to_owned(),
            line: line_no,
            col: 1,
            symbol: fn_name.to_owned(),
            message: format!(
                "string-interpolated SQL query passed to `{}` (use parameterized placeholders)",
                call.trim_end_matches('(')
            ),
            trace: Vec::new(),
            lsp_verified: false,
            lsp_type: None,
        });
    }
}
