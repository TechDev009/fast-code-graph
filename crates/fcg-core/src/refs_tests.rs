use super::*;

#[test]
fn scans_reads_writes_decls_and_skips_comments_strings() {
    let src = r#"
class Source {
  readonly asyncScope?: Scope;
  get asyncScope() { return this._scope; }
}
// source.asyncScope = ignoredInComment;
const msg = "source.asyncScope = ignoredInString";
function handle(source: Source) {
  source.asyncScope = createScope();
  if (source?.asyncScope && source.asyncScope === expected) {
    source.asyncScope.run();
  }
  delete source.asyncScope;
}
"#;
    let segs = split_member_segments("source.asyncScope");
    let hits = scan_file_references(src, &segs, "a.ts");
    assert_eq!(hits.len(), 5, "expected 5 code hits, got: {hits:?}");
    assert_eq!(hits[0].2, RefAccessKind::Write); // source.asyncScope = createScope()
    assert_eq!(hits[1].2, RefAccessKind::Read); // source?.asyncScope
    assert_eq!(hits[2].2, RefAccessKind::Read); // source.asyncScope === expected
    assert_eq!(hits[3].2, RefAccessKind::Read); // source.asyncScope.run()
    assert_eq!(hits[4].2, RefAccessKind::Write); // delete source.asyncScope

    let bare = split_member_segments("asyncScope");
    let bare_hits = scan_file_references(src, &bare, "a.ts");
    assert!(bare_hits.iter().any(|h| h.2 == RefAccessKind::Decl));
    assert!(bare_hits.iter().any(|h| h.2 == RefAccessKind::Write));
    assert!(bare_hits.iter().any(|h| h.2 == RefAccessKind::Read));
}

#[test]
fn only_rust_reads_a_lone_quote_as_a_lifetime() {
    let strings = "set('P3D');\nsetDates(1);\n";
    assert_eq!(
        scan_file_references(strings, &["setDates"], "a.php").len(),
        1
    );
    let lifetime = "fn f<'a>(x: &'a str) { set_dates(x) }\n";
    assert_eq!(
        scan_file_references(lifetime, &["set_dates"], "a.rs").len(),
        1
    );
}
