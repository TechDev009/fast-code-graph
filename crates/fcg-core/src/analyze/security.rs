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
    let has_seg = |seg: &str| {
        if lower.starts_with(seg) {
            return true;
        }
        let mut rest = lower.as_str();
        while let Some(slash) = rest.find('/') {
            rest = &rest[slash + 1..];
            if rest.starts_with(seg) {
                return true;
            }
        }
        false
    };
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

fn find_bytes(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < start + needle.len() {
        return None;
    }
    haystack[start..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|rel| start + rel)
}

fn contains_aws_access_key(line: &str) -> bool {
    // Byte-level scan avoids both per-line heap allocation and UTF-8 char-boundary panics.
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = find_bytes(bytes, b"AK", start) {
        let end = pos + 20;
        if end <= bytes.len() && &bytes[pos + 2..pos + 4] == b"IA" {
            let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            let candidate_bytes = &bytes[pos..end];
            if left_ok
                && right_ok
                && candidate_bytes[4..]
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            {
                if let Ok(candidate) = std::str::from_utf8(candidate_bytes) {
                    if !is_placeholder(candidate) {
                        return true;
                    }
                }
            }
        }
        start = pos + 2;
    }
    false
}

fn contains_jwt_literal(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = find_bytes(bytes, b"ey", start) {
        if pos + 3 <= bytes.len() && bytes[pos + 2] == b'J' {
            let left_ok =
                pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
            if left_ok {
                let tail = &bytes[pos..];
                let token_len = tail
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                    .count();
                if let Ok(token) = std::str::from_utf8(&tail[..token_len]) {
                    let mut parts = token.split('.');
                    if let (Some(h), Some(p), Some(s), None) =
                        (parts.next(), parts.next(), parts.next(), parts.next())
                    {
                        if h.len() >= 10 && p.len() >= 10 && s.len() >= 10 && !is_placeholder(token)
                        {
                            return true;
                        }
                    }
                }
            }
        }
        start = pos + 2;
    }
    false
}

fn is_inside_open_quote(bytes: &[u8], end: usize) -> bool {
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < end {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'/' && i + 1 < end && bytes[i + 1] == b'/' {
            return false;
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        }
        i += 1;
    }
    quote.is_some()
}

fn contains_bearer_secret(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = find_bytes(bytes, b"Bea", start) {
        if pos + 7 <= bytes.len()
            && &bytes[pos + 3..pos + 7] == b"rer "
            && is_inside_open_quote(bytes, pos)
        {
            let rest = &bytes[pos + 7..];
            let token_len = rest
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
                .count();
            let token_bytes = &rest[..token_len];
            let has_digit = token_bytes.iter().any(|b| b.is_ascii_digit());
            if token_len >= 20 && has_digit {
                if let Ok(token) = std::str::from_utf8(token_bytes) {
                    if !is_placeholder(token) {
                        return true;
                    }
                }
            }
        }
        start = pos + 3;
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

/// Checks a single non-comment code line for high-signal unsafe deserialization (`FCG-DESER-001`),
/// shell-command injection (`FCG-CMD-001`), and weak hash algorithms (`FCG-CRYPTO-001`).
pub(super) fn check_hardened_sinks_line(
    rel_path: &str,
    fn_name: &str,
    line_no: u32,
    trimmed: &str,
    code_no_strings: &str,
    findings: &mut Vec<AuditFinding>,
) {
    if is_fixture_or_example_path(rel_path) || findings.len() >= MAX_SECURITY_FINDINGS {
        return;
    }
    let push =
        |findings: &mut Vec<AuditFinding>, rule_id: &str, severity: AuditSeverity, msg: &str| {
            if findings.len() < MAX_SECURITY_FINDINGS {
                findings.push(AuditFinding {
                    rule_id: rule_id.to_owned(),
                    severity,
                    category: AuditCategory::Security,
                    file_path: rel_path.to_owned(),
                    line: line_no,
                    col: 1,
                    symbol: fn_name.to_owned(),
                    message: msg.to_owned(),
                    trace: Vec::new(),
                    lsp_verified: false,
                    lsp_type: None,
                });
            }
        };

    // FCG-DESER-001: unsafe deserialization calls
    let lower_code = code_no_strings.to_ascii_lowercase();
    let unsafe_deser = lower_code.contains("pickle.loads(")
        || lower_code.contains("pickle.load(")
        || (lower_code.contains("yaml.load(")
            && !lower_code.contains("safeloader")
            && !lower_code.contains("safe_load"))
        || lower_code.contains("marshal.load(")
        || (lower_code.contains("unserialize(") && !lower_code.contains("allowed_classes"));
    if unsafe_deser {
        push(
            findings,
            "FCG-DESER-001",
            AuditSeverity::High,
            "unsafe deserialization sink (use safe loader or structured JSON/schema parsing)",
        );
    }

    // FCG-CMD-001: shell-command injection sinks
    let lower_raw = trimmed.to_ascii_lowercase();
    let has_shell_true = lower_code.contains("shell=true") || lower_code.contains("shell = true");
    let has_os_popen = lower_code.contains("os.popen(");
    let has_interp_exec = (code_no_strings.contains("exec(")
        || code_no_strings.contains("execSync("))
        && (trimmed.contains("${") || trimmed.contains(" + "));
    if has_shell_true && lower_raw.contains("subprocess.") || has_os_popen || has_interp_exec {
        push(
            findings,
            "FCG-CMD-001",
            AuditSeverity::High,
            "shell command execution with shell=True or dynamic string interpolation",
        );
    }

    // FCG-CRYPTO-001: weak cryptographic hash algorithms (md5/sha1)
    let weak_py = lower_code.contains("hashlib.md5(") || lower_code.contains("hashlib.sha1(");
    let weak_node = lower_code.contains("createhash(")
        && (lower_raw.contains("'md5'")
            || lower_raw.contains("\"md5\"")
            || lower_raw.contains("'sha1'")
            || lower_raw.contains("\"sha1\""));
    if weak_py || weak_node {
        push(
            findings,
            "FCG-CRYPTO-001",
            AuditSeverity::Medium,
            "weak cryptographic hash algorithm (MD5/SHA-1); prefer SHA-256 or BLAKE3",
        );
    }
}
