#!/usr/bin/env python3
"""Enforce a 600-line cap on new Rust source files and ratchet existing large files."""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BASELINE = ROOT / "rust-file-sizes-baseline.json"
DEFAULT_CAP = 600
EXCLUDED_PARTS = {"tests", "benches", "target"}


def scan_files(root: Path) -> dict[str, int]:
    """Return {repo_rel_posix_path: line_count} for Rust files above DEFAULT_CAP."""
    over: dict[str, int] = {}
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return over
    for path in sorted(crates_dir.rglob("*.rs")):
        rel = path.relative_to(root)
        if any(part in EXCLUDED_PARTS for part in rel.parts) or rel.name == "tests.rs":
            continue
        lines = len(path.read_text(encoding="utf-8").splitlines())
        if lines > DEFAULT_CAP:
            over[rel.as_posix()] = lines
    return over


def run(
    argv: list[str],
    root: Path = ROOT,
    baseline_path: Path = DEFAULT_BASELINE,
) -> tuple[int, list[str]]:
    update = "--update" in argv
    current = scan_files(root)

    if not baseline_path.exists():
        if not update:
            return 2, [
                f"[rust-file-sizes] no {baseline_path}. "
                "Create it once with: python3 scripts/check_rust_file_sizes.py --update"
            ]
        baseline_path.write_text(json.dumps(current, indent=2) + "\n", encoding="utf-8")
        return 0, [f"[rust-file-sizes] baseline created: {len(current)} file(s) > {DEFAULT_CAP} lines"]

    baseline: dict[str, int] = json.loads(baseline_path.read_text(encoding="utf-8"))
    new_or_grown: list[tuple[str, int, int]] = []
    shrunk_or_gone: list[tuple[str, int, int]] = []

    for rel, lines in sorted(current.items()):
        limit = baseline.get(rel, DEFAULT_CAP)
        if lines > limit:
            new_or_grown.append((rel, limit, lines))

    for rel, limit in sorted(baseline.items()):
        lines = current.get(rel, 0)
        if lines < limit:
            shrunk_or_gone.append((rel, limit, lines))

    if update:
        if new_or_grown:
            msgs = [
                f"[rust-file-sizes] refusing to raise baseline for {len(new_or_grown)} file(s):"
            ]
            for rel, limit, lines in new_or_grown:
                msgs.append(f"  {rel}: {lines} lines (limit {limit})")
            return 1, msgs
        baseline_path.write_text(json.dumps(current, indent=2) + "\n", encoding="utf-8")
        return 0, [
            f"[rust-file-sizes] baseline updated: {len(current)} file(s) > {DEFAULT_CAP} lines"
        ]

    if new_or_grown:
        msgs = [f"[rust-file-sizes] FAIL - {len(new_or_grown)} file(s) exceed limit:"]
        for rel, limit, lines in new_or_grown:
            kind = "new file > cap" if rel not in baseline else "grew past baseline"
            msgs.append(f"  {rel}: {lines} lines > {limit} ({kind})")
        return 1, msgs

    suffix = ""
    if shrunk_or_gone:
        suffix = f" ({len(shrunk_or_gone)} file(s) shrunk - lock in with --update)"
    return 0, [f"[rust-file-sizes] ok - {len(current)} grandfathered file(s) > {DEFAULT_CAP} lines{suffix}"]


def main() -> int:
    code, lines = run(sys.argv[1:])
    for line in lines:
        print(line)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
