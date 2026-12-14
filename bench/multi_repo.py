#!/usr/bin/env python3
"""Multi-repo scale & polyglot benchmark for `fcg` (Fast Code Graph).

Pure Python 3 stdlib. Measures:
  - Cold index latency (after `fcg clean --all-cas`)
  - Warm no-op sync latency
  - Single-file edit incremental sync latency (using a temporary untracked file)
  - Disk footprint (`fcg status --json`)
  - MCP `initialize` + `tools/list` schema token budget
  - p50 / p95 MCP query latency & token reduction across exact symbol, BM25,
    impact (callers/callees), symbol slice vs. full-file read, and non-code lookups.

Usage:
  python3 bench/multi_repo.py --repos . "/Users/a2/Desktop/apps/nifra"
  python3 bench/multi_repo.py --fcg ./target/release/fcg --repos /path/to/repo1 /path/to/repo2
"""

from __future__ import annotations

import argparse
import json
import math
import os
import statistics
import subprocess
import sys
import time
from pathlib import Path
from typing import Any


def est_tokens(text: str) -> int:
    return math.ceil(len(text.encode("utf-8", errors="replace")) / 4)


def run_cmd(cmd: list[str], cwd: Path, timeout: int = 300) -> tuple[int, str, str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return proc.returncode, proc.stdout, proc.stderr, elapsed_ms


class McpClient:
    def __init__(self, fcg_bin: str, repo: Path) -> None:
        self.proc = subprocess.Popen(
            [fcg_bin, "mcp", str(repo)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self._id = 0

    def request(self, method: str, params: dict[str, Any] | None = None) -> tuple[dict[str, Any], float]:
        self._id += 1
        req: dict[str, Any] = {"jsonrpc": "2.0", "id": self._id, "method": method}
        if params is not None:
            req["params"] = params
        assert self.proc.stdin is not None and self.proc.stdout is not None
        t0 = time.perf_counter()
        self.proc.stdin.write(json.dumps(req) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        if not line:
            raise RuntimeError(f"MCP server closed stdout on {method}")
        return json.loads(line), elapsed_ms

    def notify(self, method: str, params: dict[str, Any] | None = None) -> None:
        msg: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def close(self) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
            self.proc.terminate()
            self.proc.wait(timeout=3)
        except Exception:
            self.proc.kill()


def pick_sample_symbols(fcg_bin: str, repo: Path, limit: int = 8) -> list[tuple[str, str]]:
    """Auto-selects real function/class symbols from the repo for latency/slice tests."""
    picked: list[tuple[str, str]] = []
    seen: set[str] = set()
    for probe in ("create", "handle", "parse", "build", "render", "with", "init", "get"):
        rc, out, _, _ = run_cmd(
            [fcg_bin, "find", probe, "--path", str(repo), "--kind", "symbol", "--json"],
            repo,
        )
        if rc != 0:
            continue
        try:
            hits = json.loads(out)
        except json.JSONDecodeError:
            continue
        for h in hits:
            if h.get("kind") not in ("fn", "method", "class", "struct"):
                continue
            label = str(h.get("label", ""))
            path = str(h.get("path", ""))
            # Extract identifier token from signature across Rust/TS/JS/Python/Go/Java/PHP
            name = ""
            for kw in ("fn ", "function ", "def ", "class ", "struct ", "func ", "const ", "let ", "var "):
                if kw in label:
                    tail = label.split(kw, 1)[1].strip()
                    token = tail.split("(")[0].split("<")[0].split(":")[0].split("=")[0].split()[0]
                    name = "".join(ch for ch in token if ch.isalnum() or ch == "_")
                    if len(name) >= 5:
                        break
            if len(name) < 5:
                # Method signature fallback like `public fooBar(...)` or `async fooBar(...)`
                head = label.split("(")[0].strip()
                if head:
                    token = head.split()[-1].split("<")[0].split(":")[0]
                    name = "".join(ch for ch in token if ch.isalnum() or ch == "_")
            if len(name) >= 5 and name not in seen and path:
                seen.add(name)
                picked.append((name, path))
            if len(picked) >= limit:
                return picked
    return picked


def pct(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    s = sorted(values)
    idx = min(len(s) - 1, max(0, int(math.ceil((p / 100.0) * len(s))) - 1))
    return round(s[idx], 2)


def benchmark_repo(fcg_bin: str, repo: Path) -> dict[str, Any]:
    repo = repo.resolve()
    name = repo.name

    # 1. Clean + Cold Index
    run_cmd([fcg_bin, "clean", str(repo), "--all-cas"], repo)
    rc, out, err, cold_ms = run_cmd([fcg_bin, "index", str(repo), "--json"], repo)
    if rc != 0:
        raise RuntimeError(f"fcg index failed on {repo}: {err}")
    cold_stats = json.loads(out)

    # 2. Warm no-op sync
    _, _, _, warm_ms = run_cmd([fcg_bin, "index", str(repo), "--json"], repo)

    # 3. Single-file incremental edit sync (untracked temp file, cleaned up immediately)
    tmp_file = repo / ".fcg_bench_tmp_probe.ts"
    inc_ms = 0.0
    try:
        tmp_file.write_text("export function fcgBenchTempProbe(x: number) { return x + 1; }\n", encoding="utf-8")
        _, _, _, inc_ms = run_cmd([fcg_bin, "index", str(repo), "--json"], repo)
    finally:
        if tmp_file.exists():
            tmp_file.unlink()
        run_cmd([fcg_bin, "index", str(repo), "--json"], repo)

    # 4. Disk footprint
    _, status_out, _, _ = run_cmd([fcg_bin, "status", str(repo), "--json"], repo)
    status = json.loads(status_out)
    disk_bytes = (
        status.get("cas_db_bytes", 0)
        + status.get("manifest_db_bytes", 0)
        + status.get("graph_csr_bytes", 0)
        + status.get("trigram_idx_bytes", 0)
        + status.get("bm25_idx_bytes", 0)
    )
    disk_mb = round(disk_bytes / (1024 * 1024), 2)

    # 5. Live MCP session
    samples = pick_sample_symbols(fcg_bin, repo, limit=6)
    client = McpClient(fcg_bin, repo)
    try:
        _, init_ms = client.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "fcg-multi-repo-bench", "version": "1.0"},
            },
        )
        client.notify("notifications/initialized")
        tools_resp, _ = client.request("tools/list")
        tools_list = tools_resp.get("result", {}).get("tools", [])
        schema_tok = est_tokens(json.dumps(tools_list))

        find_ms: list[float] = []
        bm25_ms: list[float] = []
        impact_ms: list[float] = []
        slice_ms: list[float] = []
        slice_savings_pct: list[float] = []

        for sym, rel_path in samples:
            for _ in range(3):
                _, ms = client.request(
                    "tools/call",
                    {"name": "fcg_find", "arguments": {"query": sym, "kind": "symbol"}},
                )
                find_ms.append(ms)

                _, ms = client.request(
                    "tools/call",
                    {"name": "fcg_impact", "arguments": {"target": sym, "hops": 2}},
                )
                impact_ms.append(ms)

                resp, ms = client.request(
                    "tools/call",
                    {"name": "fcg_slice", "arguments": {"spans": [sym]}},
                )
                slice_ms.append(ms)
                slice_txt = "\n".join(
                    c.get("text", "") for c in resp.get("result", {}).get("content", [])
                )
                full_path = repo / rel_path
                if full_path.is_file() and slice_txt.strip():
                    full_tok = max(1, est_tokens(full_path.read_text(encoding="utf-8", errors="replace")))
                    s_tok = est_tokens(slice_txt)
                    slice_savings_pct.append(max(0.0, (1.0 - s_tok / full_tok) * 100.0))

        for nl_query in [
            "parse configuration file",
            "handle http request route",
            "index graph edges",
            "validate path security",
        ]:
            _, ms = client.request(
                "tools/call",
                {"name": "fcg_find", "arguments": {"query": nl_query, "kind": "all"}},
            )
            bm25_ms.append(ms)
    finally:
        client.close()

    return {
        "repo": name,
        "path": str(repo),
        "files": cold_stats.get("files_indexed", 0),
        "symbols": cold_stats.get("symbols_indexed", 0),
        "edges": cold_stats.get("edges_indexed", 0),
        "cold_index_ms": round(cold_ms, 2),
        "warm_sync_ms": round(warm_ms, 2),
        "single_edit_sync_ms": round(inc_ms, 2),
        "disk_mb": disk_mb,
        "mcp_init_ms": round(init_ms, 2),
        "mcp_tools": len(tools_list),
        "mcp_schema_tok": schema_tok,
        "find_p50_ms": pct(find_ms, 50),
        "find_p95_ms": pct(find_ms, 95),
        "bm25_p50_ms": pct(bm25_ms, 50),
        "impact_p50_ms": pct(impact_ms, 50),
        "impact_p95_ms": pct(impact_ms, 95),
        "slice_p50_ms": pct(slice_ms, 50),
        "avg_slice_token_reduction_pct": round(statistics.mean(slice_savings_pct), 1)
        if slice_savings_pct
        else 0.0,
    }


def render_markdown(rows: list[dict[str, Any]]) -> str:
    lines = [
        "# Multi-Repo Scale & Latency Benchmark (`fcg`)",
        "",
        "| Repository | Files | Symbols | Edges | Cold Index | Warm Sync | 1-File Edit | Disk | MCP Init | Find p50/p95 | Impact p50/p95 | Slice p50 | Avg Token Savings |",
        "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for r in rows:
        lines.append(
            f"| `{r['repo']}` | {r['files']:,} | {r['symbols']:,} | {r['edges']:,} "
            f"| {r['cold_index_ms']:.1f} ms | {r['warm_sync_ms']:.1f} ms | {r['single_edit_sync_ms']:.1f} ms "
            f"| {r['disk_mb']:.2f} MB | {r['mcp_init_ms']:.2f} ms "
            f"| {r['find_p50_ms']:.2f} / {r['find_p95_ms']:.2f} ms "
            f"| {r['impact_p50_ms']:.2f} / {r['impact_p95_ms']:.2f} ms "
            f"| {r['slice_p50_ms']:.2f} ms | **{r['avg_slice_token_reduction_pct']:.1f}%** |"
        )
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Multi-repo scale benchmark for fcg")
    parser.add_argument(
        "--fcg",
        default="./target/release/fcg",
        help="Path to the fcg binary (default: ./target/release/fcg)",
    )
    parser.add_argument(
        "--repos",
        nargs="+",
        default=[],
        help="Repository paths to benchmark",
    )
    parser.add_argument(
        "--out-dir",
        default="bench",
        help="Output directory for multi_repo.json and MULTI_REPO.md",
    )
    args = parser.parse_args()

    repos = [Path(p) for p in args.repos]
    if not repos:
        repos = [Path(".")]
        nifra = Path("/Users/a2/Desktop/apps/nifra")
        if nifra.is_dir():
            repos.append(nifra)

    fcg_path = Path(args.fcg)
    if fcg_path.exists():
        fcg_bin = str(fcg_path.resolve())
    else:
        import shutil

        resolved = shutil.which(args.fcg)
        if not resolved:
            raise FileNotFoundError(f"fcg binary not found: {args.fcg}")
        fcg_bin = resolved

    results = []
    for repo in repos:
        if not repo.is_dir():
            print(f"skipping missing repo: {repo}", file=sys.stderr)
            continue
        print(f"benchmarking {repo} ...", file=sys.stderr)
        results.append(benchmark_repo(fcg_bin, repo))

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "multi_repo.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    md = render_markdown(results)
    (out_dir / "MULTI_REPO.md").write_text(md, encoding="utf-8")
    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
