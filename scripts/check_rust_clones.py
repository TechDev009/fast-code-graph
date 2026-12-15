#!/usr/bin/env python3
"""
Rust clone ratchet (ported from nifra): no Rust crate's production sources may gain duplicated code.

Scans `crates/*/src/**` tracked `.rs` files, strips comments, `#[cfg(test)]` blocks, attributes,
and `use ...;` imports, and flags any run of >= WINDOW identical tokens appearing twice inside
one crate.

Usage:
  python3 scripts/check_rust_clones.py
  python3 scripts/check_rust_clones.py --update
  python3 scripts/check_rust_clones.py --update --accept-increase
"""

from __future__ import annotations

import json
import subprocess
import sys
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path

from rust_lexer import lex_rust

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BASELINE = ROOT / "rust-clones-baseline.json"
WINDOW = 60
BUCKET_CAP = 24
REPORTED = 20


@dataclass(frozen=True, slots=True)
class Tok:
    tid: int
    line: int


@dataclass(frozen=True, slots=True)
class CloneSite:
    path: str
    first_line: int
    last_line: int


@dataclass(frozen=True, slots=True)
class Clone:
    crate_name: str
    tokens: int
    a: CloneSite
    b: CloneSite


def crate_of(path: str) -> str:
    parts = path.split("/")
    if "crates" in parts:
        idx = parts.index("crates")
        if idx + 1 < len(parts):
            return parts[idx + 1]
    if "src" in parts:
        idx = parts.index("src")
        if idx > 0:
            return parts[idx - 1]
    return parts[0] if parts else path


def tokenize_for_clones(src: str, ids: dict[str, int]) -> list[Tok]:
    lexed = lex_rust(src)
    out: list[Tok] = []
    n = len(lexed)
    i = 0

    while i < n:
        tok = lexed[i]
        if tok.kind == "comment" or tok.in_test:
            i += 1
            continue

        # Skip #[...] and #![...]
        if tok.kind == "punct" and tok.text == "#":
            offset = 2 if (i + 1 < n and lexed[i + 1].text == "!") else 1
            if i + offset < n and lexed[i + offset].text == "[":
                depth = 0
                k = i + offset
                while k < n:
                    cur = lexed[k]
                    if cur.kind == "punct" and cur.text == "[":
                        depth += 1
                    elif cur.kind == "punct" and cur.text == "]":
                        depth -= 1
                        if depth == 0:
                            i = k + 1
                            break
                    k += 1
                else:
                    i = n
                continue

        # Skip `use ...;`
        if tok.kind == "ident" and tok.text == "use":
            while i < n and lexed[i].text != ";":
                i += 1
            i += 1
            continue

        tid = ids.get(tok.text)
        if tid is None:
            tid = len(ids) + 1
            ids[tok.text] = tid
        out.append(Tok(tid, tok.line))
        i += 1

    return out


def find_rust_clones(files: list[tuple[str, str]]) -> tuple[list[Clone], dict[str, int]]:
    ids: dict[str, int] = {}
    streams = [tokenize_for_clones(text, ids) for _, text in files]

    buckets: dict[tuple[int, int], list[tuple[int, int]]] = defaultdict(list)
    for f_idx, tokens in enumerate(streams):
        for at in range(0, len(tokens) - WINDOW + 1):
            h1 = 2166136261
            h2 = 5381
            for k in range(at, at + WINDOW):
                tid = tokens[k].tid
                h1 = ((h1 ^ tid) * 16777619) & 0xFFFFFFFF
                h2 = (h2 * 33 + tid) & 0xFFFFFFFF
            bucket = buckets[(h1, h2)]
            if len(bucket) <= BUCKET_CAP:
                bucket.append((f_idx, at))

    diagonals: dict[tuple[int, int, int], list[int]] = defaultdict(list)
    for bucket in buckets.values():
        if len(bucket) < 2 or len(bucket) > BUCKET_CAP:
            continue
        for x, (file_a, at_a) in enumerate(bucket):
            crate_a = crate_of(files[file_a][0])
            for file_b, at_b in bucket[x + 1 :]:
                if crate_a != crate_of(files[file_b][0]):
                    continue
                if file_a == file_b and abs(at_a - at_b) < WINDOW:
                    continue
                diagonals[(file_a, file_b, at_a - at_b)].append(at_a)

    covered = [[0] * len(tokens) for tokens in streams]

    def make_site(f_idx: int, start: int, end: int) -> CloneSite:
        for idx in range(start, end + 1):
            covered[f_idx][idx] = 1
        toks = streams[f_idx]
        return CloneSite(files[f_idx][0], toks[start].line, toks[end].line)

    clones: list[Clone] = []
    for (file_a, file_b, offset), starts in diagonals.items():
        starts.sort()
        first = starts[0]
        last = first
        crate = crate_of(files[file_a][0])

        def flush() -> None:
            clones.append(
                Clone(
                    crate,
                    last - first + WINDOW,
                    make_site(file_a, first, last + WINDOW - 1),
                    make_site(file_b, first - offset, last - offset + WINDOW - 1),
                )
            )

        for at in starts[1:]:
            if at == last + 1:
                last = at
                continue
            flush()
            first = at
            last = at
        flush()

    counts: dict[str, int] = defaultdict(int)
    for f_idx, marks in enumerate(covered):
        inside = sum(marks)
        if inside > 0:
            counts[crate_of(files[f_idx][0])] += inside

    clones.sort(key=lambda c: (-c.tokens, c.a.path, c.a.first_line, c.b.path, c.b.first_line))
    return clones, {k: counts[k] for k in sorted(counts)}


def _rust_sources(root: Path) -> list[tuple[str, str]]:
    res = subprocess.run(
        ["git", "ls-files", "-z", "crates/*/src/**"],
        cwd=root,
        capture_output=True,
        check=False,
    )
    if res.returncode != 0:
        raise RuntimeError(f"git ls-files failed:\n{res.stderr.decode('utf-8', 'replace')}")
    paths = sorted(p for p in res.stdout.decode("utf-8", "replace").split("\0") if p.endswith(".rs") and (root / p).is_file())
    return [(p, (root / p).read_text(encoding="utf-8")) for p in paths]


def run(argv: list[str], root: Path = ROOT, baseline_path: Path = DEFAULT_BASELINE) -> tuple[int, list[str]]:
    update = "--update" in argv
    accept_increase = "--accept-increase" in argv
    if accept_increase and not update:
        return 2, ["[rust-clones] --accept-increase does nothing without --update. Nothing was written."]

    try:
        clones, current = find_rust_clones(_rust_sources(root))
    except Exception as exc:
        return 2, [f"[rust-clones] could not run: {exc}"]

    total = sum(current.values())

    if not baseline_path.exists():
        if not update:
            return 2, [f"[rust-clones] no {baseline_path}. Create it once with: python3 scripts/check_rust_clones.py --update"]
        baseline_path.write_text(json.dumps(current, indent=2) + "\n", encoding="utf-8")
        return 0, [f"[rust-clones] baseline created: {total} cloned tokens"]

    baseline: dict[str, int] = json.loads(baseline_path.read_text(encoding="utf-8"))
    increased = [(c, baseline.get(c, 0), current.get(c, 0)) for c in sorted(set(baseline) | set(current)) if current.get(c, 0) > baseline.get(c, 0)]
    decreased = [(c, baseline.get(c, 0), current.get(c, 0)) for c in sorted(set(baseline) | set(current)) if current.get(c, 0) < baseline.get(c, 0)]

    if increased and not accept_increase:
        report = [f"[rust-clones] cloned tokens increased in {len(increased)} crate(s):", ""]
        for crate, was, now in increased:
            report.append(f"  {crate}: {was} -> {now}")
            own = [c for c in clones if c.crate_name == crate]
            for c in own[:REPORTED]:
                report.append(f"    {c.tokens} tokens: {c.a.path}:{c.a.first_line}-{c.a.last_line} = {c.b.path}:{c.b.first_line}-{c.b.last_line}")
            if len(own) > REPORTED:
                report.append(f"    ...and {len(own) - REPORTED} more")
        report.extend(
            [
                "",
                "Reuse the existing code instead of copying it. If the copy only moved, say so explicitly:",
                "  python3 scripts/check_rust_clones.py --update --accept-increase",
            ]
        )
        return 1, report

    if update:
        nxt = dict(baseline)
        for crate, _, now in decreased:
            nxt[crate] = now
        if accept_increase:
            for crate, _, now in increased:
                nxt[crate] = now
        nxt = {k: v for k, v in sorted(nxt.items()) if v > 0}
        baseline_path.write_text(json.dumps(nxt, indent=2) + "\n", encoding="utf-8")
        raised = [f"  raised {c}: {was} -> {now}" for c, was, now in increased] if accept_increase else []
        return 0, [f"[rust-clones] baseline updated: {total} cloned tokens", *raised]

    below = f" ({len(decreased)} crate(s) below it - lock them in with --update)" if decreased else ""
    return 0, [f"[rust-clones] ok - {total} cloned tokens, no crate above baseline{below}"]


if __name__ == "__main__":
    code, lines = run(sys.argv[1:])
    stream = sys.stdout if code == 0 else sys.stderr
    for line in lines:
        print(line, file=stream)
    sys.exit(code)
