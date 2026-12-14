#!/usr/bin/env python3
"""Real-world agent & retrieval evaluation benchmark: Baseline vs. `fcg` (Fast Code Graph).

Pure Python 3 stdlib. Supports two modes:
  1. `--agent dry-run` (default, $0 cost):
     Deterministically compares naive `git grep` + full-file reading against `fcg`
     (`find` / `impact` / `slice`) on all tasks in `bench/tasks_fcg.json`,
     measuring exact context tokens, wall-clock latency, and ground-truth recall.
  2. `--agent gemini`:
     Runs Gemini CLI (`gemini -p <prompt> --output-format json --approval-mode yolo`)
     twice per task:
       - Baseline (no `fcg` MCP server)
       - With `fcg` MCP server configured in `.gemini/settings.json`
         (`--allowed-mcp-server-names fcg`)
     Captures real model token usage (`stats.models.*.tokens`), API turns, latency,
     and ground-truth recall, restoring any pre-existing `.gemini/settings.json`.

Usage:
  python3 bench/agent_eval.py --agent dry-run
  python3 bench/agent_eval.py --agent gemini --repo . --tasks bench/tasks_fcg.json
  python3 bench/agent_eval.py --agent gemini --model gemini-2.5-flash
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import statistics
import subprocess
import sys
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


def extract_gemini_json(stdout: str) -> dict[str, Any] | None:
    """Parses JSON output from `gemini -p ... --output-format json`, tolerating leading log lines."""
    raw = stdout.strip()
    if not raw:
        return None
    try:
        return json.loads(raw)
    except json.JSONDecodeError:
        idx = raw.find("{")
        if idx != -1:
            try:
                return json.loads(raw[idx:])
            except json.JSONDecodeError:
                return None
    return None


def run_gemini_once(
    prompt: str,
    repo: Path,
    model: str | None,
    allow_fcg_mcp: bool,
    timeout: int = 180,
) -> dict[str, Any]:
    cmd = ["gemini", "-p", prompt, "--output-format", "json", "--approval-mode", "yolo"]
    if model:
        cmd.extend(["-m", model])
    if allow_fcg_mcp:
        cmd.extend(["--allowed-mcp-server-names", "fcg"])
    else:
        # Disable MCP servers for the baseline run
        cmd.extend(["--allowed-mcp-server-names", "__none__"])

    env = os.environ.copy()
    env["GEMINI_CLI_TRUST_WORKSPACE"] = "true"

    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(repo),
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        ms = (time.perf_counter() - t0) * 1000.0
        return {"text": "", "tokens": 0, "turns": 0, "ms": ms, "error": True}
    ms = (time.perf_counter() - t0) * 1000.0
    data = extract_gemini_json(proc.stdout)
    if proc.returncode != 0 and data is None:
        return {"text": proc.stderr or proc.stdout, "tokens": 0, "turns": 0, "ms": ms, "error": True}
    if data is None:
        return {"text": proc.stdout, "tokens": est_tokens(proc.stdout), "turns": 0, "ms": ms, "error": False}

    stats = data.get("stats", {})
    models = stats.get("models", {})
    total_tok = 0
    total_turns = 0
    if isinstance(models, dict):
        for mstats in models.values():
            if not isinstance(mstats, dict):
                continue
            toks = mstats.get("tokens", {})
            if isinstance(toks, dict):
                if "total" in toks and isinstance(toks["total"], (int, float)):
                    total_tok += int(toks["total"])
                else:
                    total_tok += (
                        int(toks.get("prompt", 0))
                        + int(toks.get("input", 0))
                        + int(toks.get("candidates", 0))
                        + int(toks.get("response", 0))
                        + int(toks.get("cached", 0))
                    )
            api = mstats.get("api", {})
            if isinstance(api, dict):
                total_turns += int(api.get("totalRequests", 0))

    return {
        "text": str(data.get("response", "")),
        "tokens": total_tok,
        "turns": total_turns,
        "ms": ms,
        "error": bool(data.get("error")),
    }


def run_gemini_suite(
    fcg_bin: str,
    repo: Path,
    tasks: list[dict[str, Any]],
    model: str | None,
) -> list[dict[str, Any]]:
    """Configures `.gemini/settings.json` temporarily for the `fcg` MCP server and restores it on exit."""
    gemini_dir = repo / ".gemini"
    settings_path = gemini_dir / "settings.json"
    had_dir = gemini_dir.exists()
    orig_bytes = settings_path.read_bytes() if settings_path.is_file() else None

    try:
        gemini_dir.mkdir(parents=True, exist_ok=True)
        existing: dict[str, Any] = {}
        if orig_bytes is not None:
            try:
                existing = json.loads(orig_bytes.decode("utf-8"))
            except json.JSONDecodeError:
                existing = {}
        mcp_servers = dict(existing.get("mcpServers", {}))
        mcp_servers["fcg"] = {
            "command": fcg_bin,
            "args": ["mcp", str(repo)],
            "trust": True,
        }
        updated = dict(existing)
        updated["mcpServers"] = mcp_servers
        settings_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")

        rows: list[dict[str, Any]] = []
        for task in tasks:
            print(f"[gemini] running {task['id']} ...", file=sys.stderr)
            base = run_gemini_once(task["prompt"], repo, model, allow_fcg_mcp=False)
            fcg_prompt = (
                "Use the `fcg_*` MCP tools (`fcg_find`, `fcg_impact`, `fcg_slice`, `fcg_outline`) "
                "instead of reading full files. " + task["prompt"]
            )
            fcg_res = run_gemini_once(fcg_prompt, repo, model, allow_fcg_mcp=True)

            base_pass, base_recall = check_recall(base["text"], task["must_contain"])
            fcg_pass, fcg_recall = check_recall(fcg_res["text"], task["must_contain"])
            base_tok = max(1, base["tokens"])
            fcg_tok = max(1, fcg_res["tokens"])
            rows.append(
                {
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
            )
        return rows
    finally:
        if orig_bytes is not None:
            settings_path.write_bytes(orig_bytes)
        else:
            if settings_path.exists():
                settings_path.unlink()
            if not had_dir and gemini_dir.is_dir():
                try:
                    gemini_dir.rmdir()
                except OSError:
                    pass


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
        choices=["dry-run", "gemini"],
        default="dry-run",
        help="Execution mode: `dry-run` (deterministic $0 retrieval eval) or `gemini` (real Gemini CLI headless runs)",
    )
    parser.add_argument("--model", default=None, help="Optional Gemini model override (e.g. gemini-2.5-flash)")
    parser.add_argument("--fcg", default="./target/release/fcg", help="Path to fcg binary")
    parser.add_argument("--repo", default=".", help="Target repository path")
    parser.add_argument("--tasks", default="bench/tasks_fcg.json", help="Tasks JSON file")
    parser.add_argument("--out-dir", default="bench", help="Output directory")
    args = parser.parse_args()

    repo = Path(args.repo).resolve()
    tasks = json.loads(Path(args.tasks).read_text(encoding="utf-8"))

    fcg_path = Path(args.fcg)
    if fcg_path.exists():
        fcg_bin = str(fcg_path.resolve())
    else:
        resolved = shutil.which(args.fcg)
        if not resolved:
            raise FileNotFoundError(f"fcg binary not found: {args.fcg}")
        fcg_bin = resolved

    # Ensure index is warm before running evaluation
    subprocess.run([fcg_bin, "index", str(repo)], cwd=str(repo), check=True, capture_output=True)

    if args.agent == "gemini":
        rows = run_gemini_suite(fcg_bin, repo, tasks, args.model)
    else:
        rows = []
        for task in tasks:
            print(f"[dry-run] running {task['id']} ...", file=sys.stderr)
            rows.append(run_dry_run_task(fcg_bin, repo, task))

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "agent_eval.json").write_text(json.dumps(rows, indent=2) + "\n", encoding="utf-8")
    md = render_markdown(args.agent, rows)
    (out_dir / "AGENT_EVAL.md").write_text(md, encoding="utf-8")
    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
