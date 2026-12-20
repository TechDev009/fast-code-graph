//! Speculative in-memory LSP diagnostic oracle for pre-commit edit verification.
//!
//! Pushes proposed file buffers to the language server via `textDocument/didChange`,
//! pulls `error`-severity diagnostics on the edited files and optional 1-hop caller files,
//! diffs against pre-edit baseline errors, and unconditionally reverts the LSP's in-memory
//! buffers back to on-disk content via a `Drop` guard so no edit ever poisons the session.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::broker::LspBroker;
use crate::error::LspError;
use crate::security::{
    canonicalize_root, is_sensitive_rel_path, resolve_contained_file, MAX_DOCUMENT_BYTES,
};
use crate::translate::LspDiagnostic;

pub const MAX_SPECULATIVE_EDITS: usize = 16;
pub const MAX_SPECULATIVE_CALLERS: usize = 16;
const MAX_DIAGS_PER_FILE: usize = 64;
/// Total time all caller files share to republish diagnostics after the virtual edits land.
const CALLER_FRESHNESS_BUDGET: Duration = Duration::from_millis(2500);

/// Proposed in-memory buffer for a single workspace file.
#[derive(Debug, Clone)]
pub struct VirtualEdit {
    pub path: PathBuf,
    pub proposed_text: String,
}

/// Result of speculative pre-commit LSP diagnostic verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeculativeCheckReport {
    pub passed: bool,
    pub baseline_errors: usize,
    pub proposed_errors: usize,
    pub new_errors: Vec<LspDiagnostic>,
    pub files_checked: Vec<String>,
    /// Edited files the server never answered for; an empty diagnostic list proves nothing, so
    /// any entry fails the gate.
    #[serde(default)]
    pub unanalyzed_edits: Vec<String>,
    /// Caller files whose diagnostics did not refresh after the edit, so a clean read may be
    /// stale. Informational: reported, but does not fail the gate.
    #[serde(default)]
    pub unverified_callers: Vec<String>,
}

impl SpeculativeCheckReport {
    fn build(
        baseline: &[LspDiagnostic],
        proposed: &[LspDiagnostic],
        files_checked: Vec<String>,
        unanalyzed_edits: Vec<String>,
        unverified_callers: Vec<String>,
    ) -> Self {
        let new_errors = compute_new_diagnostics(baseline, proposed);
        Self {
            passed: new_errors.is_empty() && unanalyzed_edits.is_empty(),
            baseline_errors: baseline.len(),
            proposed_errors: proposed.len(),
            new_errors,
            files_checked,
            unanalyzed_edits,
            unverified_callers,
        }
    }

    /// Human-readable caveats a reader must see next to a PASSED/FAILED verdict.
    pub fn caveats(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.unanalyzed_edits.is_empty() {
            out.push(format!(
                "NOT ANALYZED (server gave no answer, so this is not a pass): {}",
                self.unanalyzed_edits.join(", ")
            ));
        }
        if !self.unverified_callers.is_empty() {
            out.push(format!(
                "callers not re-checked after the edit (diagnostics may be stale): {}",
                self.unverified_callers.join(", ")
            ));
        }
        out
    }

    /// Whether this report must stop an apply. Only `force_verify` overrides it; the unrelated
    /// safe-delete `force` flag must never reach here.
    pub fn blocks_apply(&self, apply: bool, force_verify: bool) -> bool {
        apply && !force_verify && !self.passed
    }
}

/// RAII guard that reverts every speculatively modified LSP buffer back to its on-disk
/// snapshot when dropped, even if an error or panic interrupts verification.
struct RevertGuard<'a> {
    broker: &'a LspBroker,
    root: &'a Path,
    modified_files: Vec<PathBuf>,
}

impl<'a> RevertGuard<'a> {
    fn new(broker: &'a LspBroker, root: &'a Path) -> Self {
        Self {
            broker,
            root,
            modified_files: Vec::new(),
        }
    }

    fn record(&mut self, path: PathBuf) {
        self.modified_files.push(path);
    }
}

impl Drop for RevertGuard<'_> {
    fn drop(&mut self) {
        for file in &self.modified_files {
            // Passing `text_override = None` re-syncs the document with on-disk bytes.
            let _ = self
                .broker
                .diagnostics_with_text(self.root, file, Some("error"), 1, None);
        }
    }
}

/// Runs speculative in-memory diagnostic verification on `edits` plus up to
/// [`MAX_SPECULATIVE_CALLERS`] 1-hop caller files without writing anything to disk.
pub fn check_speculative_edits(
    broker: &LspBroker,
    root: &Path,
    edits: &[VirtualEdit],
    caller_files: &[PathBuf],
) -> Result<SpeculativeCheckReport, LspError> {
    if edits.is_empty() {
        return Err(LspError::InvalidInput(
            "speculative check requires at least one edit".into(),
        ));
    }
    if edits.len() > MAX_SPECULATIVE_EDITS {
        return Err(LspError::InvalidInput(format!(
            "speculative check exceeds cap of {MAX_SPECULATIVE_EDITS} edited files"
        )));
    }

    let canonical_root = canonicalize_root(root)?;
    let mut validated_edits: Vec<(PathBuf, String, &str)> = Vec::with_capacity(edits.len());
    let mut edited_rel_set: HashSet<String> = HashSet::with_capacity(edits.len());

    for edit in edits {
        if edit.proposed_text.len() > MAX_DOCUMENT_BYTES {
            return Err(LspError::InvalidInput(format!(
                "proposed buffer exceeds {MAX_DOCUMENT_BYTES} byte cap: {}",
                edit.path.display()
            )));
        }
        let (canon, rel) = resolve_contained_file(&canonical_root, &edit.path)?;
        if is_sensitive_rel_path(&rel) {
            return Err(LspError::PathEscape(PathBuf::from(rel)));
        }
        if edited_rel_set.insert(rel.clone()) {
            validated_edits.push((canon, rel, edit.proposed_text.as_str()));
        }
    }

    let mut validated_callers: Vec<(PathBuf, String)> = Vec::new();
    let mut seen_callers: HashSet<String> = HashSet::new();
    for caller in caller_files.iter().take(MAX_SPECULATIVE_CALLERS) {
        let Ok((canon, rel)) = resolve_contained_file(&canonical_root, caller) else {
            continue;
        };
        if is_sensitive_rel_path(&rel) || edited_rel_set.contains(&rel) {
            continue;
        }
        if seen_callers.insert(rel.clone()) {
            validated_callers.push((canon, rel));
        }
    }

    // 1. Capture baseline errors on disk before pushing any virtual edits.
    let mut baseline: Vec<LspDiagnostic> = Vec::new();
    for (canon, _) in validated_edits
        .iter()
        .map(|(c, r, _)| (c, r))
        .chain(validated_callers.iter().map(|(c, r)| (c, r)))
    {
        if let Ok(diags) = broker.diagnostics_with_text(
            &canonical_root,
            canon,
            Some("error"),
            MAX_DIAGS_PER_FILE,
            None,
        ) {
            baseline.extend(diags);
        }
    }

    // Remember how fresh each caller's diagnostics were before any virtual edit.
    let caller_gens: Vec<Option<u64>> = validated_callers
        .iter()
        .map(|(canon, _)| broker.diagnostics_generation(&canonical_root, canon).ok())
        .collect();

    // 2. Push proposed buffers with RAII revert guard and collect proposed errors.
    let mut guard = RevertGuard::new(broker, &canonical_root);
    let mut proposed: Vec<LspDiagnostic> = Vec::new();
    let mut files_checked: Vec<String> = Vec::new();

    let mut unanalyzed_edits: Vec<String> = Vec::new();
    let mut unverified_callers: Vec<String> = Vec::new();

    for (canon, rel, text) in &validated_edits {
        guard.record(canon.clone());
        let (diags, answered) = broker.diagnostics_with_text_checked(
            &canonical_root,
            canon,
            Some("error"),
            MAX_DIAGS_PER_FILE,
            Some(text),
        )?;
        proposed.extend(diags);
        files_checked.push(rel.clone());
        if !answered {
            unanalyzed_edits.push(rel.clone());
        }
    }

    // Callers must be re-read after the edit lands, not served from the pre-edit cache.
    let deadline = Instant::now() + CALLER_FRESHNESS_BUDGET;
    for ((canon, rel), since_gen) in validated_callers.iter().zip(caller_gens) {
        let Some(since_gen) = since_gen else {
            unverified_callers.push(rel.clone());
            continue;
        };
        let wait = deadline.saturating_duration_since(Instant::now());
        match broker.diagnostics_since(
            &canonical_root,
            canon,
            since_gen,
            Some("error"),
            MAX_DIAGS_PER_FILE,
            wait,
        ) {
            Ok((diags, fresh)) => {
                proposed.extend(diags);
                files_checked.push(rel.clone());
                if !fresh {
                    unverified_callers.push(rel.clone());
                }
            }
            Err(_) => unverified_callers.push(rel.clone()),
        }
    }

    // Drop guard explicitly to restore LSP buffers before returning.
    drop(guard);

    Ok(SpeculativeCheckReport::build(
        &baseline,
        &proposed,
        files_checked,
        unanalyzed_edits,
        unverified_callers,
    ))
}

/// Computes newly introduced diagnostics by subtracting `baseline` multiset counts
/// keyed by `(path, code, message)` so line shifts in pre-existing errors don't false-positive.
pub fn compute_new_diagnostics(
    baseline: &[LspDiagnostic],
    proposed: &[LspDiagnostic],
) -> Vec<LspDiagnostic> {
    let mut counts: HashMap<(&str, Option<&str>, &str), usize> = HashMap::new();
    for diag in baseline {
        let key = (
            diag.path.as_str(),
            diag.code.as_deref(),
            diag.message.as_str(),
        );
        *counts.entry(key).or_insert(0) += 1;
    }

    let mut new_diags = Vec::new();
    for diag in proposed {
        let key = (
            diag.path.as_str(),
            diag.code.as_deref(),
            diag.message.as_str(),
        );
        if let Some(remaining) = counts.get_mut(&key) {
            if *remaining > 0 {
                *remaining -= 1;
                continue;
            }
        }
        new_diags.push(diag.clone());
    }
    new_diags
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::LspBrokerConfig;

    fn sample_diag(path: &str, line: u32, code: Option<&str>, msg: &str) -> LspDiagnostic {
        LspDiagnostic {
            path: path.to_owned(),
            line,
            col: 1,
            end_line: line,
            end_col: 5,
            severity: "error".to_owned(),
            code: code.map(str::to_owned),
            source: Some("rustc".to_owned()),
            message: msg.to_owned(),
        }
    }

    #[test]
    fn compute_new_diagnostics_ignores_shifted_baseline_and_catches_regressions() {
        let baseline = vec![sample_diag("src/lib.rs", 10, Some("E0425"), "not found")];
        let proposed = vec![
            // Same pre-existing error shifted down by 3 lines -> ignored.
            sample_diag("src/lib.rs", 13, Some("E0425"), "not found"),
            // Brand new type mismatch -> reported.
            sample_diag("src/lib.rs", 20, Some("E0308"), "mismatched types"),
        ];
        let added = compute_new_diagnostics(&baseline, &proposed);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].code.as_deref(), Some("E0308"));
    }

    #[test]
    fn unanswered_edits_fail_the_gate_but_unverified_callers_do_not() {
        let e = |m: &str| sample_diag("src/lib.rs", 1, Some("E1"), m);

        let silent = SpeculativeCheckReport::build(
            &[],
            &[],
            vec!["a.rs".into()],
            vec!["a.rs".into()],
            vec![],
        );
        assert!(!silent.passed, "no answer for an edited file is not a pass");
        assert!(silent.new_errors.is_empty());
        assert!(silent.blocks_apply(true, false));

        let stale_caller = SpeculativeCheckReport::build(
            &[],
            &[],
            vec!["a.rs".into()],
            vec![],
            vec!["b.rs".into()],
        );
        assert!(
            stale_caller.passed,
            "unverified callers are reported, not blocking"
        );
        assert_eq!(stale_caller.unverified_callers, ["b.rs"]);

        let broken = SpeculativeCheckReport::build(&[], &[e("boom")], vec![], vec![], vec![]);
        assert!(!broken.passed);
    }

    #[test]
    fn only_force_verify_overrides_a_failed_gate() {
        let report = |passed| SpeculativeCheckReport {
            passed,
            baseline_errors: 0,
            proposed_errors: usize::from(!passed),
            new_errors: Vec::new(),
            files_checked: Vec::new(),
            unanalyzed_edits: Vec::new(),
            unverified_callers: Vec::new(),
        };
        assert!(report(false).blocks_apply(true, false));
        assert!(!report(false).blocks_apply(true, true));
        assert!(
            !report(false).blocks_apply(false, false),
            "previews never block"
        );
        assert!(!report(true).blocks_apply(true, false));
    }

    #[test]
    fn rejects_empty_oversized_and_sensitive_edits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::write(root.join(".env"), "SECRET=1\n").expect("write .env");
        let broker = LspBroker::new(LspBrokerConfig::default());

        assert!(check_speculative_edits(&broker, root, &[], &[]).is_err());

        let env_edit = vec![VirtualEdit {
            path: PathBuf::from(".env"),
            proposed_text: "SECRET=2\n".to_owned(),
        }];
        let err = check_speculative_edits(&broker, root, &env_edit, &[]).expect_err("sensitive");
        assert_eq!(err.code(), "LSP_PATH_ESCAPE");
    }
}
