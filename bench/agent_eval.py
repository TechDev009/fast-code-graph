#!/usr/bin/env python3
"""Real-world agent & retrieval evaluation benchmark: Baseline vs. `fcg` (Fast Code Graph).

Pure Python 3 stdlib. Supports three modes:
  1. `--agent dry-run` (default, $0 cost):
     Deterministically compares:
       - Baseline (`git grep` + full-file reading)
       - `fcg` structured queries (`find` / `impact` / `slice`)
       - `fcg explore` single-call natural-language exploration (`fcg explore <prompt>`)
     on all tasks in `bench/tasks_fcg.json`.
  2. `--agent gemini`:
     Runs Gemini CLI (`gemini -p <prompt> --output-format json --approval-mode yolo`)
     twice per task:
       - Baseline (no `fcg` MCP server; `fcg` CLI blocked on PATH to prevent contamination)
       - With `fcg` full MCP server configured in `.gemini/settings.json`
  3. `--agent gemini-ab`:
     3-way live A/B test per task:
       - Baseline (no MCP, `fcg` CLI blocked)
       - `fcg` Full (all 6 MCP tools)
       - `fcg` Explore-Only (1 MCP tool via `fcg mcp --explore-only`)

Usage:
  python3 bench/agent_eval.py --agent dry-run
  python3 bench/agent_eval.py --agent gemini --repo . --tasks bench/tasks_fcg.json
  python3 bench/agent_eval.py --agent gemini-ab --repo . --tasks bench/tasks_fcg.json
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import stat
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

    # 2. fcg multi-call: run the structured fcg queries (`find` / `impact` / `slice`)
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

    # 3. fcg explore single-call: pass the natural-language task prompt directly to `fcg explore`
    t2 = time.perf_counter()
    explore_proc = subprocess.run(
        [fcg_bin, "explore", task["prompt"], "--path", str(repo)],
        cwd=str(repo),
        capture_output=True,
        text=True,
    )
    explore_text = explore_proc.stdout
    explore_ms = (time.perf_counter() - t2) * 1000.0
    explore_pass, explore_recall = check_recall(explore_text, task["must_contain"])

    base_tok = max(1, est_tokens(baseline_text))
    fcg_tok = max(1, est_tokens(fcg_text))
    explore_tok = max(1, est_tokens(explore_text))
    reduction_pct = round((1.0 - fcg_tok / base_tok) * 100.0, 1)
    explore_reduction_pct = round((1.0 - explore_tok / base_tok) * 100.0, 1)

    return {
        "id": task["id"],
        "category": task["category"],
        "baseline_tokens": base_tok,
        "fcg_tokens": fcg_tok,
        "explore_tokens": explore_tok,
        "token_reduction_pct": reduction_pct,
        "explore_reduction_pct": explore_reduction_pct,
        "baseline_ms": round(baseline_ms, 2),
        "fcg_ms": round(fcg_ms, 2),
        "explore_ms": round(explore_ms, 2),
        "baseline_files_read": min(8, len(matched_files)),
        "fcg_calls": len(task["fcg_queries"]),
        "baseline_pass": base_pass,
        "fcg_pass": fcg_pass,
        "explore_pass": explore_pass,
        "baseline_recall": round(base_recall, 2),
        "fcg_recall": round(fcg_recall, 2),
        "explore_recall": round(explore_recall, 2),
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


def make_cli_blocker_dir() -> Path:
    """Creates a temporary bin directory with a stub `fcg` binary so the baseline arm cannot
    invoke `fcg` over Bash/shell and contaminate the control measurement."""
    d = Path(tempfile.mkdtemp(prefix="fcg-block-cli-"))
    stub = d / "fcg"
    stub.write_text(
        "#!/bin/sh\necho 'fcg CLI is disabled during baseline benchmark' >&2\nexit 126\n",
        encoding="utf-8",
    )
    stub.chmod(stub.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return d


def run_gemini_once(
    prompt: str,
    repo: Path,
    model: str | None,
    allow_fcg_mcp: bool,
    blocker_dir: Path | None = None,
    timeout: int = 180,
) -> dict[str, Any]:
    cmd = ["gemini", "-p", prompt, "--output-format", "json", "--approval-mode", "yolo"]
    if model:
        cmd.extend(["-m", model])
    if allow_fcg_mcp:
        cmd.extend(["--allowed-mcp-server-names", "fcg"])
    else:
        cmd.extend(["--allowed-mcp-server-names", "__none__"])

    env = os.environ.copy()
    env["GEMINI_CLI_TRUST_WORKSPACE"] = "true"
    if blocker_dir is not None:
        env["PATH"] = f"{blocker_dir}:{env.get('PATH', '')}"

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


def write_gemini_mcp_config(
    settings_path: Path,
    existing: dict[str, Any],
    fcg_bin: str,
    repo: Path,
    explore_only: bool,
) -> None:
    mcp_servers = dict(existing.get("mcpServers", {}))
    args = ["mcp", str(repo)]
    if explore_only:
        args.append("--explore-only")
    mcp_servers["fcg"] = {
        "command": fcg_bin,
        "args": args,
        "trust": True,
    }
    updated = dict(existing)
    updated["mcpServers"] = mcp_servers
    settings_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")


def run_gemini_suite(
    fcg_bin: str,
    repo: Path,
    tasks: list[dict[str, Any]],
    model: str | None,
    ab_explore: bool = False,
) -> list[dict[str, Any]]:
    """Configures `.gemini/settings.json` temporarily for the `fcg` MCP server and restores it on exit."""
    gemini_dir = repo / ".gemini"
    settings_path = gemini_dir / "settings.json"
    had_dir = gemini_dir.exists()
    orig_bytes = settings_path.read_bytes() if settings_path.is_file() else None
    blocker_dir = make_cli_blocker_dir()

    try:
        gemini_dir.mkdir(parents=True, exist_ok=True)
        existing: dict[str, Any] = {}
        if orig_bytes is not None:
            try:
                existing = json.loads(orig_bytes.decode("utf-8"))
            except json.JSONDecodeError:
                existing = {}

        rows: list[dict[str, Any]] = []
        for task in tasks:
            print(f"[gemini] running {task['id']} ...", file=sys.stderr)
            # Arm 1: Baseline (no MCP, `fcg` CLI blocked on PATH)
            base = run_gemini_once(
                task["prompt"], repo, model, allow_fcg_mcp=False, blocker_dir=blocker_dir
            )

            # Arm 2: fcg Full (all 6 tools, `fcg` CLI blocked so MCP is used cleanly)
            write_gemini_mcp_config(settings_path, existing, fcg_bin, repo, explore_only=False)
            fcg_prompt = (
                "Use the `fcg_*` MCP tools (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice`, `fcg_outline`) "
                "instead of reading full files. " + task["prompt"]
            )
            fcg_res = run_gemini_once(
                fcg_prompt, repo, model, allow_fcg_mcp=True, blocker_dir=blocker_dir
            )

            base_pass, base_recall = check_recall(base["text"], task["must_contain"])
            fcg_pass, fcg_recall = check_recall(fcg_res["text"], task["must_contain"])
            base_tok = max(1, base["tokens"])
            fcg_tok = max(1, fcg_res["tokens"])

            row: dict[str, Any] = {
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
                "baseline_error": base["error"],
                "fcg_error": fcg_res["error"],
            }

            # Arm 3 (optional A/B): fcg Explore-Only (1 tool: `fcg_explore`)
            if ab_explore:
                write_gemini_mcp_config(settings_path, existing, fcg_bin, repo, explore_only=True)
                exp_prompt = (
                    "Use the `fcg_explore` MCP tool instead of reading full files. " + task["prompt"]
                )
                exp_res = run_gemini_once(
                    exp_prompt, repo, model, allow_fcg_mcp=True, blocker_dir=blocker_dir
                )
                exp_pass, exp_recall = check_recall(exp_res["text"], task["must_contain"])
                exp_tok = max(1, exp_res["tokens"])
                row.update(
                    {
                        "explore_tokens": exp_res["tokens"],
                        "explore_reduction_pct": round((1.0 - exp_tok / base_tok) * 100.0, 1),
                        "explore_ms": round(exp_res["ms"], 1),
                        "explore_turns": exp_res["turns"],
                        "explore_pass": exp_pass,
                        "explore_recall": round(exp_recall, 2),
                        "explore_error": exp_res["error"],
                    }
                )
            rows.append(row)
        return rows
    finally:
        shutil.rmtree(blocker_dir, ignore_errors=True)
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
    has_explore = any("explore_tokens" in r for r in rows)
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
        f"- **Total Context Tokens:** `{total_base:,}` (Baseline) vs. **`{total_fcg:,}` (`fcg` full)** -> **`{overall_red:.1f}%` reduction**",
        f"- **Ground-Truth Pass Rate:** `{base_passes}/{len(rows)}` (Baseline) vs. **`{fcg_passes}/{len(rows)}` (`fcg` full)**",
        f"- **Median Latency:** `{med_base_ms:.1f} ms` (Baseline) vs. **`{med_fcg_ms:.1f} ms` (`fcg` full)**",
    ]
    if has_explore:
        total_exp = sum(r.get("explore_tokens", 0) for r in rows)
        exp_red = round((1.0 - total_exp / max(1, total_base)) * 100.0, 1)
        exp_passes = sum(1 for r in rows if r.get("explore_pass"))
        med_exp_ms = statistics.median([r.get("explore_ms", 0.0) for r in rows]) if rows else 0.0
        lines.append(
            f"- **`fcg_explore` (1-call / 1-tool):** `{total_exp:,}` tokens (**`{exp_red:.1f}%` reduction**), **`{exp_passes}/{len(rows)}`** pass rate, `{med_exp_ms:.1f} ms` median latency"
        )

    lines.append("")
    if has_explore:
        lines.extend([
            "| Task | Category | Baseline Tok | `fcg` Full Tok | `fcg_explore` Tok | Full Savings | Explore Savings | Recall (Base / Full / Explore) |",
            "| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |",
        ])
        for r in rows:
            lines.append(
                f"| `{r['id']}` | {r['category']} | {r['baseline_tokens']:,} | **{r['fcg_tokens']:,}** | **{r.get('explore_tokens', 0):,}** "
                f"| **{r['token_reduction_pct']:.1f}%** | **{r.get('explore_reduction_pct', 0.0):.1f}%** "
                f"| {r['baseline_recall']:.0%} / **{r['fcg_recall']:.0%}** / **{r.get('explore_recall', 0.0):.0%}** |"
            )
    else:
        lines.extend([
            "| Task | Category | Baseline Tok | `fcg` Tok | Savings | Baseline ms | `fcg` ms | Recall (Base / `fcg`) |",
            "| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |",
        ])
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
        choices=["dry-run", "gemini", "gemini-ab"],
        default="dry-run",
        help="Execution mode: `dry-run`, `gemini`, or `gemini-ab` (3-way A/B test with fcg_explore-only)",
    )
    parser.add_argument("--model", default=None, help="Optional Gemini model override (e.g. gemini-2.5-flash)")
    parser.add_argument("--fcg", default="./target/release/fcg", help="Path to fcg binary")
    parser.add_argument("--repo", default=".", help="Target repository path")
    parser.add_argument("--tasks", default="bench/tasks_fcg.json", help="Tasks JSON file")
    parser.add_argument("--limit", type=int, default=0, help="Optional max number of tasks to run (0 = all)")
    parser.add_argument("--out-dir", default="bench", help="Output directory")
    args = parser.parse_args()

    repo = Path(args.repo).resolve()
    tasks = json.loads(Path(args.tasks).read_text(encoding="utf-8"))
    if args.limit > 0:
        tasks = tasks[: args.limit]

    fcg_path = Path(args.fcg)
    if fcg_path.exists():
        fcg_bin = str(fcg_path.resolve())
    else:
        resolved = shutil.which(args.fcg)
        if not resolved:
            raise FileNotFoundError(f"fcg binary not found: {args.fcg}")
        fcg_bin = resolved

    subprocess.run([fcg_bin, "index", str(repo)], cwd=str(repo), check=True, capture_output=True)

    if args.agent == "gemini":
        rows = run_gemini_suite(fcg_bin, repo, tasks, args.model, ab_explore=False)
    elif args.agent == "gemini-ab":
        rows = run_gemini_suite(fcg_bin, repo, tasks, args.model, ab_explore=True)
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
