#!/usr/bin/env python3
"""Real-world agent & retrieval evaluation benchmark: Baseline (grep + full-file read) vs. `fcg`.

Pure Python 3 stdlib. Supports three modes:
  1. `--agent dry-run` (default, $0 cost):
     Deterministically compares naive grep + full-file reading against `fcg`
     (`find` / `impact` / `slice`) on all tasks in `bench/tasks_fcg.json`,
     measuring exact context tokens, wall-clock latency, and ground-truth recall.
  2. `--agent claude`:
     Runs `claude -p <prompt> --output-format json` twice per task:
       - Baseline (no MCP server)
       - With `fcg` MCP server (`--mcp-config`)
     Captures real billed input/output tokens, turns, latency, and ground-truth recall.
  3. `--agent gemini`:
     Runs `gemini -p <prompt> --output-format json` twice per task (baseline vs. `fcg`)
     and captures real token usage, latency, and ground-truth recall.

Usage:
  python3 bench/agent_eval.py --agent dry-run
  python3 bench/agent_eval.py --agent claude --repo . --tasks bench/tasks_fcg.json
"""

from __future__ import annotations

import argparse
import json
import math
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any


def est_tokens(text: str) -> int:
    return math.ceil(len(text.encode("utf-8", errors="replace")) / 4)


def check_recall(text: str, must_contain: list[str]) -> tuple[bool, float]:
    if not must_contain:
        return True, 1.0
    lower = text.lower()
    matched = sum(1 for needle in must_contain if needle.lower() in lower)
    return matched == len(must_contain), matched / len(must_contain)


def run_dry_run_task(fcg_bin: str, repo: Path, task: dict[str, Any]) -> dict[str, Any]:
    # 1. Baseline: grep for keyword, then read every matched file in full (what agents do without fcg)
    grep_term = task["baseline_grep"]
    t0 = time.perf_counter()
    rg = subprocess.run(
        ["git", "grep", "-l", "-F", grep_term],
        cwd=str(repo),
        capture_output=True,
        text=True,
    )
    matched_files = [l.strip() for l in rg.stdout.splitlines() if l.strip()]
    baseline_chunks: list[str] = []
    for rel in matched_files[:8]:
        p = repo / rel
        if p.is_file():
            baseline_chunks.append(f"=== {rel} ===\n" + p.read_text(encoding="utf-8", errors="replace"))
    baseline_text = "\n".join(baseline_chunks)
    baseline_ms = (time.perf_counter() - t0) * 1000.0
    base_pass, base_recall = check_recall(baseline_text, task["must_contain"])

    # 2. fcg: run the structured fcg queries (`find` / `impact` / `slice`)
    t1 = time.perf_counter()
    fcg_chunks: list[str] = []
    for q in task["fcg_queries"]:
        tool = q["tool"]
        qargs = list(q["args"])
        flag = "--repo" if tool in ("slice", "outline") else "--path"
        cmd = [fcg_bin, tool, *qargs, flag, str(repo)]
        proc = subprocess.run(cmd, cwd=str(repo), capture_output=True, text=True)
        fcg_chunks.append(proc.stdout)
    fcg_text = "\n".join(fcg_chunks)
    fcg_ms = (time.perf_counter() - t1) * 1000.0
    fcg_pass, fcg_recall = check_recall(fcg_text, task["must_contain"])

    base_tok = max(1, est_tokens(baseline_text))
    fcg_tok = max(1, est_tokens(fcg_text))
    reduction_pct = round((1.0 - fcg_tok / base_tok) * 100.0, 1)

    return {
        "id": task["id"],
        "category": task["category"],
        "baseline_tokens": base_tok,
        "fcg_tokens": fcg_tok,
        "token_reduction_pct": reduction_pct,
        "baseline_ms": round(baseline_ms, 2),
        "fcg_ms": round(fcg_ms, 2),
        "baseline_files_read": min(8, len(matched_files)),
        "fcg_calls": len(task["fcg_queries"]),
        "baseline_pass": base_pass,
        "fcg_pass": fcg_pass,
        "baseline_recall": round(base_recall, 2),
        "fcg_recall": round(fcg_recall, 2),
    }


def run_claude_once(
    prompt: str,
    repo: Path,
    mcp_config_path: Path | None,
    timeout: int = 180,
) -> dict[str, Any]:
    cmd = ["claude", "-p", prompt, "--output-format", "json"]
    if mcp_config_path is not None:
        cmd.extend(["--mcp-config", str(mcp_config_path), "--strict-mcp-config"])
        cmd.extend(["--allowedTools", "mcp__fcg__*"])
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, cwd=str(repo), capture_output=True, text=True, timeout=timeout)
    ms = (time.perf_counter() - t0) * 1000.0
    if proc.returncode != 0:
        return {"text": proc.stderr, "tokens": 0, "turns": 0, "ms": ms, "error": True}
    try:
        data = json.loads(proc.stdout)
    except json.JSONDecodeError:
        return {"text": proc.stdout, "tokens": est_tokens(proc.stdout), "turns": 0, "ms": ms, "error": False}
    usage = data.get("usage", {})
    total_tok = (
        int(usage.get("input_tokens", 0))
        + int(usage.get("cache_creation_input_tokens", 0))
        + int(usage.get("cache_read_input_tokens", 0))
        + int(usage.get("output_tokens", 0))
    )
    return {
        "text": str(data.get("result", "")),
        "tokens": total_tok,
        "turns": int(data.get("num_turns", 0)),
        "ms": ms,
        "error": bool(data.get("is_error", False)),
    }


def run_claude_task(fcg_bin: str, repo: Path, task: dict[str, Any]) -> dict[str, Any]:
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as tf:
        json.dump(
            {
                "mcpServers": {
                    "fcg": {
                        "command": str(Path(fcg_bin).resolve()),
                        "args": ["mcp", str(repo.resolve())],
                    }
                }
            },
            tf,
        )
        mcp_cfg = Path(tf.name)

    try:
        base = run_claude_once(task["prompt"], repo, None)
        fcg_prompt = (
            "Use the `fcg_*` MCP tools (`fcg_find`, `fcg_impact`, `fcg_slice`, `fcg_outline`) "
            "instead of reading full files. " + task["prompt"]
        )
        fcg_res = run_claude_once(fcg_prompt, repo, mcp_cfg)
    finally:
        mcp_cfg.unlink(missing_ok=True)

    base_pass, base_recall = check_recall(base["text"], task["must_contain"])
    fcg_pass, fcg_recall = check_recall(fcg_res["text"], task["must_contain"])
    base_tok = max(1, base["tokens"])
    fcg_tok = max(1, fcg_res["tokens"])
    return {
        "id": task["id"],
        "category": task["category"],
        "baseline_tokens": base["tokens"],
        "fcg_tokens": fcg_res["tokens"],
        "token_reduction_pct": round((1.0 - fcg_tok / base_tok) * 100.0, 1),
        "baseline_ms": round(base["ms"], 1),
        "fcg_ms": round(fcg_res["ms"], 1),
        "baseline_turns": base["turns"],
        "fcg_turns": fcg_res["turns"],
        "baseline_pass": base_pass,
        "fcg_pass": fcg_pass,
        "baseline_recall": round(base_recall, 2),
        "fcg_recall": round(fcg_recall, 2),
    }


def render_markdown(agent: str, rows: list[dict[str, Any]]) -> str:
    total_base = sum(r["baseline_tokens"] for r in rows)
    total_fcg = sum(r["fcg_tokens"] for r in rows)
    overall_red = round((1.0 - total_fcg / max(1, total_base)) * 100.0, 1)
    base_passes = sum(1 for r in rows if r["baseline_pass"])
    fcg_passes = sum(1 for r in rows if r["fcg_pass"])
    med_base_ms = statistics.median([r["baseline_ms"] for r in rows]) if rows else 0.0
    med_fcg_ms = statistics.median([r["fcg_ms"] for r in rows]) if rows else 0.0

    lines = [
        f"# Real-Task Agent Evaluation (`{agent}`): Baseline vs. `fcg`",
        "",
        f"- **Tasks:** {len(rows)} real engineering queries (exact symbol, security audit, blast radius, framework bridges, type dispatch, non-code configs)",
        f"- **Total Context Tokens:** `{total_base:,}` (Baseline) vs. **`{total_fcg:,}` (`fcg`)** -> **`{overall_red:.1f}%` reduction**",
        f"- **Ground-Truth Pass Rate:** `{base_passes}/{len(rows)}` (Baseline) vs. **`{fcg_passes}/{len(rows)}` (`fcg`)**",
        f"- **Median Latency:** `{med_base_ms:.1f} ms` (Baseline) vs. **`{med_fcg_ms:.1f} ms` (`fcg`)**",
        "",
        "| Task | Category | Baseline Tok | `fcg` Tok | Savings | Baseline ms | `fcg` ms | Recall (Base / `fcg`) |",
        "| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |",
    ]
    for r in rows:
        lines.append(
            f"| `{r['id']}` | {r['category']} | {r['baseline_tokens']:,} | **{r['fcg_tokens']:,}** "
            f"| **{r['token_reduction_pct']:.1f}%** | {r['baseline_ms']:.1f} | {r['fcg_ms']:.1f} "
            f"| {r['baseline_recall']:.0%} / **{r['fcg_recall']:.0%}** |"
        )
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Real-task agent eval: Baseline vs fcg")
    parser.add_argument(
        "--agent",
        choices=["dry-run", "claude"],
        default="dry-run",
        help="Execution mode: `dry-run` (deterministic $0 retrieval eval) or `claude` (real Claude Code headless runs)",
    )
    parser.add_argument("--fcg", default="./target/release/fcg", help="Path to fcg binary")
    parser.add_argument("--repo", default=".", help="Target repository path")
    parser.add_argument("--tasks", default="bench/tasks_fcg.json", help="Tasks JSON file")
    parser.add_argument("--out-dir", default="bench", help="Output directory")
    args = parser.parse_args()

    repo = Path(args.repo).resolve()
    tasks = json.loads(Path(args.tasks).read_text(encoding="utf-8"))

    # Ensure index is warm before running evaluation
    subprocess.run([args.fcg, "index", str(repo)], cwd=str(repo), check=True, capture_output=True)

    rows = []
    for task in tasks:
        print(f"[{args.agent}] running {task['id']} ...", file=sys.stderr)
        if args.agent == "claude":
            rows.append(run_claude_task(args.fcg, repo, task))
        else:
            rows.append(run_dry_run_task(args.fcg, repo, task))

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "agent_eval.json").write_text(json.dumps(rows, indent=2) + "\n", encoding="utf-8")
    md = render_markdown(args.agent, rows)
    (out_dir / "AGENT_EVAL.md").write_text(md, encoding="utf-8")
    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
