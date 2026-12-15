#!/usr/bin/env python3
"""
Rust anti-slop ratchet (ported from nifra).

Scans git-tracked production Rust source files under `crates/` (skipping `target/`,
`tests/`, `benches/`, and `#[cfg(test)]` / `#[test]` items) for high-signal anti-slop
patterns:

  - `undocumentedUnsafe`      : `unsafe { ... }` or `unsafe impl` without a `// SAFETY:` comment
  - `unjustifiedAllow`        : `#[allow(...)]` / `#![allow(...)]` without an explanatory comment
  - `noBlanketAllow`          : blanket `#[allow(warnings)]`, `#[allow(clippy::all)]`, `#[allow(clippy::perf)]`
  - `noUnwrapOrExpectInProd`  : `.unwrap()` or `.expect(...)` in production code
  - `noPanicInProd`           : `panic!(...)` or `unreachable!(...)` in production code
  - `noTodoOrDebugMacro`      : `todo!(...)`, `unimplemented!(...)`, or `dbg!(...)` in production code

Any finding can be explicitly justified with an inline or preceding-line
`// fcg-allow(<rule>): <reason>` comment (except `undocumentedUnsafe`, which requires
`// SAFETY: <reason>`).

Usage:
  python3 scripts/check_rust_anti_slop.py
  python3 scripts/check_rust_anti_slop.py --update
  python3 scripts/check_rust_anti_slop.py --update --accept-increase
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path

from rust_lexer import RustToken, find_matching_close, mark_test_code_tokens, tokenize_rust

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BASELINE = ROOT / "rust-anti-slop-baseline.json"
DEFAULT_SCAN_ROOTS = ("crates",)

BLANKET_ALLOW_TARGETS = frozenset(
    {
        "warnings",
        "clippy::all",
        "clippy::perf",
        "clippy::correctness",
        "clippy::suspicious",
    }
)
SKIP_PATH_SEGMENTS = frozenset({"target", "node_modules", "dist", ".git", "tests", "benches"})
SAFETY_RE = re.compile(r"//\s*SAFETY:\s*\S+", re.IGNORECASE)
COMMENT_RE = re.compile(r"//[!/]?\s*(.+)$")


@dataclass(frozen=True, slots=True)
class Finding:
    file: str
    line: int
    col: int
    rule: str
    snippet: str


def _is_excluded_path(rel_path: str) -> bool:
    parts = rel_path.split("/")
    if any(part in SKIP_PATH_SEGMENTS for part in parts):
        return True
    base = parts[-1] if parts else ""
    return base.endswith("_test.rs") or base == "tests.rs"


def collect_rust_files(root: Path, scan_roots: tuple[str, ...]) -> list[str]:
    """Collect git-tracked production `.rs` files under `scan_roots`."""
    res = subprocess.run(
        ["git", "ls-files", "-z", "--", *scan_roots],
        cwd=root,
        capture_output=True,
        check=False,
    )
    if res.returncode != 0:
        raise RuntimeError(f"git ls-files failed:\n{res.stderr.decode('utf-8', 'replace')}")
    paths = [
        p
        for p in res.stdout.decode("utf-8", "replace").split("\0")
        if p.endswith(".rs") and not _is_excluded_path(p) and (root / p).is_file()
    ]
    paths.sort()
    return paths


def _has_rule_suppression(lines: list[str], line1: int, rule: str) -> bool:
    marker = f"fcg-allow({rule}):"
    start = max(0, line1 - 2)
    end = min(len(lines) - 1, line1 - 1)
    for idx in range(start, end + 1):
        text = lines[idx]
        pos = text.find(marker)
        if pos != -1 and len(text[pos + len(marker) :].strip()) >= 4:
            return True
    return False


def _has_safety_comment(lines: list[str], line1: int, open_brace_line1: int) -> bool:
    for idx in range(line1 - 2, max(-1, line1 - 13), -1):
        raw = lines[idx].strip()
        if not raw:
            break
        if SAFETY_RE.search(raw):
            return True
        if raw.startswith("//") or raw.startswith("#[") or raw.startswith("#!["):
            continue
        break
    if 0 <= line1 - 1 < len(lines) and SAFETY_RE.search(lines[line1 - 1]):
        return True
    if open_brace_line1 >= line1 and open_brace_line1 < len(lines) and SAFETY_RE.search(lines[open_brace_line1]):
        return True
    return False


def _has_allow_justification(lines: list[str], line1: int) -> bool:
    if 0 <= line1 - 1 < len(lines):
        m = COMMENT_RE.search(lines[line1 - 1])
        if m and len(m.group(1).strip()) >= 8:
            return True
    for idx in range(line1 - 2, max(-1, line1 - 7), -1):
        trimmed = lines[idx].strip()
        if not trimmed:
            break
        if trimmed.startswith("//"):
            m = COMMENT_RE.search(trimmed)
            if m and len(m.group(1).strip()) >= 8:
                return True
            continue
        if trimmed.startswith("#[") or trimmed.startswith("#!["):
            continue
        break
    return False


def _parse_allow_targets(body: list[RustToken]) -> list[str]:
    targets: list[str] = []
    current = ""
    depth = 0
    for tok in body:
        if tok.kind == "punct" and tok.text == "(":
            depth += 1
            current += tok.text
        elif tok.kind == "punct" and tok.text == ")":
            depth = max(0, depth - 1)
            current += tok.text
        elif depth == 0 and tok.kind == "punct" and tok.text == ",":
            if current:
                targets.append(current)
                current = ""
        else:
            current += tok.text
    if current:
        targets.append(current)
    return targets


def scan_rust_source(rel_path: str, src: str) -> list[Finding]:
    """Scan a single Rust source string and return all anti-slop findings."""
    all_tokens = tokenize_rust(src)
    code_tokens = [t for t in all_tokens if t.kind != "comment"]
    is_test = mark_test_code_tokens(code_tokens)
    lines = src.split("\n")
    findings: list[Finding] = []

    def push(tok: RustToken, rule: str, snippet: str) -> None:
        if rule != "undocumentedUnsafe" and _has_rule_suppression(lines, tok.line, rule):
            return
        findings.append(Finding(rel_path, tok.line, tok.col, rule, snippet))

    n = len(code_tokens)
    i = 0
    while i < n:
        if is_test[i]:
            i += 1
            continue
        tok = code_tokens[i]

        # 1. #[allow(...)] / #![allow(...)]
        if tok.kind == "punct" and tok.text == "#":
            inner = i + 1 < n and code_tokens[i + 1].kind == "punct" and code_tokens[i + 1].text == "!"
            bracket_idx = i + 2 if inner else i + 1
            if (
                bracket_idx < n
                and code_tokens[bracket_idx].kind == "punct"
                and code_tokens[bracket_idx].text == "["
            ):
                close_bracket = find_matching_close(code_tokens, bracket_idx, "[", "]")
                if (
                    bracket_idx + 2 < n
                    and code_tokens[bracket_idx + 1].kind == "ident"
                    and code_tokens[bracket_idx + 1].text == "allow"
                    and code_tokens[bracket_idx + 2].kind == "punct"
                    and code_tokens[bracket_idx + 2].text == "("
                ):
                    close_paren = find_matching_close(code_tokens, bracket_idx + 2, "(", ")")
                    targets = _parse_allow_targets(code_tokens[bracket_idx + 3 : close_paren])
                    blanket = next((t for t in targets if t in BLANKET_ALLOW_TARGETS), None)
                    if blanket is not None:
                        push(tok, "noBlanketAllow", f"allow({blanket})")
                    elif not _has_allow_justification(lines, tok.line):
                        push(tok, "unjustifiedAllow", f"allow({', '.join(targets)})")
                i = close_bracket + 1
                continue

        # 2. Undocumented `unsafe { ... }` or `unsafe impl`
        if tok.kind == "ident" and tok.text == "unsafe" and i + 1 < n:
            nxt = code_tokens[i + 1]
            if nxt.kind == "punct" and nxt.text == "{":
                if not _has_safety_comment(lines, tok.line, nxt.line):
                    push(tok, "undocumentedUnsafe", "unsafe { ... }")
                i += 1
                continue
            if nxt.kind == "ident" and nxt.text == "impl":
                if not _has_safety_comment(lines, tok.line, nxt.line):
                    push(tok, "undocumentedUnsafe", "unsafe impl")
                i += 1
                continue

        # 3. `.unwrap()` or `.expect(...)` in production code
        if (
            tok.kind == "ident"
            and tok.text in ("unwrap", "expect")
            and i > 0
            and code_tokens[i - 1].kind == "punct"
            and code_tokens[i - 1].text == "."
            and i + 1 < n
            and code_tokens[i + 1].kind == "punct"
            and code_tokens[i + 1].text == "("
        ):
            push(tok, "noUnwrapOrExpectInProd", f".{tok.text}(...)")
            i += 1
            continue

        # 4. `panic!(...)`, `unreachable!(...)`, `todo!(...)`, `unimplemented!(...)`, `dbg!(...)`
        if (
            tok.kind == "ident"
            and i + 2 < n
            and code_tokens[i + 1].kind == "punct"
            and code_tokens[i + 1].text == "!"
            and code_tokens[i + 2].kind == "punct"
            and code_tokens[i + 2].text in ("(", "[", "{")
        ):
            if tok.text in ("panic", "unreachable"):
                push(tok, "noPanicInProd", f"{tok.text}!(...)")
            elif tok.text in ("todo", "unimplemented", "dbg"):
                push(tok, "noTodoOrDebugMacro", f"{tok.text}!(...)")

        i += 1

    return findings


def _read_baseline(path: Path) -> dict[str, int]:
    if not path.exists():
        return {}
    raw = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        raise ValueError(f"Invalid baseline JSON at {path}")
    return {k: v for k, v in raw.items() if isinstance(v, int) and not isinstance(v, bool) and v >= 0}


def _write_baseline(path: Path, counts: dict[str, int]) -> None:
    sorted_counts = {k: counts[k] for k in sorted(counts) if counts[k] > 0}
    path.write_text(json.dumps(sorted_counts, indent=2) + "\n", encoding="utf-8")


def run(argv: list[str], root: Path = ROOT, baseline_path: Path = DEFAULT_BASELINE) -> tuple[int, list[str]]:
    update = "--update" in argv
    accept_increase = "--accept-increase" in argv
    if accept_increase and not update:
        return 2, ["[rust-anti-slop] --accept-increase requires --update"]

    try:
        files = collect_rust_files(root, DEFAULT_SCAN_ROOTS)
    except Exception as exc:
        return 2, [f"[rust-anti-slop] could not list tracked files: {exc}"]

    all_findings: list[Finding] = []
    for rel in files:
        src = (root / rel).read_text(encoding="utf-8")
        all_findings.extend(scan_rust_source(rel, src))

    current: dict[str, int] = defaultdict(int)
    by_key: dict[str, list[Finding]] = defaultdict(list)
    for f in all_findings:
        key = f"{f.file}#{f.rule}"
        current[key] += 1
        by_key[key].append(f)

    baseline_exists = baseline_path.exists()
    if not baseline_exists and not update:
        return 2, [f"[rust-anti-slop] missing baseline {baseline_path}. Run with --update to initialize."]

    baseline = _read_baseline(baseline_path)

    if update:
        nxt: dict[str, int] = {}
        refused: list[str] = []
        for key in sorted(set(baseline) | set(current)):
            cur = current.get(key, 0)
            base = baseline.get(key, 0)
            if baseline_exists and cur > base and not accept_increase:
                refused.append(f"  {key}: {base} -> {cur}")
                nxt[key] = base
            elif cur > 0:
                nxt[key] = cur
        if refused:
            return 1, [
                "[rust-anti-slop] --update refuses to raise baseline entries (pass --update --accept-increase to allow):",
                *refused,
            ]
        _write_baseline(baseline_path, nxt)
        return 0, [
            f"[rust-anti-slop] updated baseline ({len(files)} files, {sum(nxt.values())} findings across {len(nxt)} entries)"
        ]

    regressions: list[str] = []
    improvements: list[str] = []
    for key in sorted(set(baseline) | set(current)):
        cur = current.get(key, 0)
        base = baseline.get(key, 0)
        if cur > base:
            regressions.append(f"  {key}: {cur} (baseline {base}, +{cur - base})")
            for s in by_key[key][:5]:
                regressions.append(f"    {s.file}:{s.line}:{s.col} {s.snippet}")
        elif cur < base:
            improvements.append(f"  {key}: {base} -> {cur}")

    if regressions:
        return 1, [
            "[rust-anti-slop] FAIL — new findings above baseline:",
            *regressions,
            "Fix the findings, justify with // SAFETY: or // fcg-allow(<rule>): <reason>, or run `python3 scripts/check_rust_anti_slop.py --update --accept-increase` only if explicitly justified.",
        ]

    report = [
        f"[rust-anti-slop] ok ({len(files)} files, {len(all_findings)} findings, baseline {sum(baseline.values())})"
    ]
    if improvements:
        report.append(
            f"[rust-anti-slop] {len(improvements)} entries improved — run `python3 scripts/check_rust_anti_slop.py --update` to tighten the baseline."
        )
    return 0, report


if __name__ == "__main__":
    code, lines = run(sys.argv[1:])
    stream = sys.stdout if code == 0 else sys.stderr
    for line in lines:
        print(line, file=stream)
    sys.exit(code)
