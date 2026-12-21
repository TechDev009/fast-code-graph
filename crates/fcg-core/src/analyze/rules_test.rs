use super::*;

#[test]
fn hardened_security_rules_detect_vulns_and_skip_safe_and_quoted_code() {
    let py_bad = r#"
def handle(data, cmd, raw):
    obj = pickle.loads(data)
    doc = yaml.load(raw)
    subprocess.run(cmd, shell=True)
    h = hashlib.md5(data)
    return obj, doc, h
"#;
    let bad = analyze_file_bytes("src/vuln.py", Lang::Python, py_bad.as_bytes());
    let ids: Vec<&str> = bad.findings.iter().map(|f| f.rule_id.as_str()).collect();
    assert!(ids.contains(&"FCG-DESER-001"), "missing deser: {ids:?}");
    assert!(ids.contains(&"FCG-CMD-001"), "missing cmd: {ids:?}");
    assert!(ids.contains(&"FCG-CRYPTO-001"), "missing crypto: {ids:?}");

    let py_safe = r#"
def handle_safe(data, raw):
    doc = yaml.load(raw, Loader=yaml.SafeLoader)
    subprocess.run(["echo", "ok"], shell=False)
    h = hashlib.sha256(data)
    return doc, h
"#;
    let safe = analyze_file_bytes("src/safe.py", Lang::Python, py_safe.as_bytes());
    assert!(
        safe.findings.is_empty(),
        "safe Python must not trigger findings: {:?}",
        safe.findings
    );
}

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
