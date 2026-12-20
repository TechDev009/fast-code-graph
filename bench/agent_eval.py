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
  4. `--agent opencode` / `--agent opencode-ab`:
     Runs OpenCode CLI (`opencode run --format json -m <model>`) with repo-local
     `opencode.json` MCP toggling (`enabled: false` baseline vs. `fcg` Full vs. `fcg --explore-only`)
     and `fcg` CLI blocked on PATH.
  5. `--agent codex` / `--agent codex-ab`:
     Runs Codex CLI (`codex exec --json --ephemeral --sandbox read-only -m <model>`) with
     per-run `-c mcp_servers.fcg.*` overrides (`enabled=false` baseline vs. `fcg` Full vs.
     `fcg --explore-only`), `-c model_reasoning_effort=<variant>`, and `fcg` CLI blocked on PATH.

Usage:
  python3 bench/agent_eval.py --agent dry-run
  python3 bench/agent_eval.py --agent codex-ab --model gpt-6-luna --variant low --repo . --tasks bench/tasks_fcg.json
  python3 bench/agent_eval.py --agent gemini-ab --repo . --tasks bench/tasks_fcg.json
  python3 bench/agent_eval.py --agent opencode-ab --model opencode/deepseek-v4.1-flash-free --repo . --tasks bench/tasks_fcg.json
"""

from __future__ import annotations

import argparse
import contextlib
import glob
import json
import math
import os
import re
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

            # Arm 2: fcg Full (all 4 default tools, `fcg` CLI blocked so MCP is used cleanly)
            write_gemini_mcp_config(settings_path, existing, fcg_bin, repo, explore_only=False)
            fcg_prompt = (
                "Use the `fcg_*` MCP tools (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice` incl. `outline:<path>`) "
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
                with contextlib.suppress(OSError):
                    gemini_dir.rmdir()



def parse_opencode_ndjson(stdout: str) -> dict[str, Any]:
    """Parses newline-delimited JSON events from `opencode run --format json`."""
    text_parts: list[str] = []
    total_tokens = 0
    turns = 0
    has_error = False

    for raw_line in stdout.splitlines():
        line = raw_line.strip()
        if not line or not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(ev, dict):
            continue

        ev_type = str(ev.get("type", ""))
        part = ev.get("part") if isinstance(ev.get("part"), dict) else {}

        if ev_type == "text":
            chunk = part.get("text") or ev.get("text") or ""
            if isinstance(chunk, str) and chunk:
                text_parts.append(chunk)
        elif ev_type in ("step_finish", "step-finish", "message.updated"):
            toks = part.get("tokens") or ev.get("tokens") or ev.get("usage")
            if isinstance(toks, dict):
                step_tok = 0
                if isinstance(toks.get("total"), (int, float)):
                    step_tok = int(toks["total"])
                else:
                    step_tok += int(toks.get("input", 0) or 0)
                    step_tok += int(toks.get("output", 0) or 0)
                    step_tok += int(toks.get("reasoning", 0) or 0)
                    cache = toks.get("cache")
                    if isinstance(cache, dict):
                        step_tok += int(cache.get("read", 0) or 0)
                        step_tok += int(cache.get("write", 0) or 0)
                total_tokens += step_tok
            turns += 1
        elif ev_type == "error" or ev.get("error"):
            has_error = True

    combined_text = "".join(text_parts).strip()
    return {
        "text": combined_text,
        "tokens": total_tokens,
        "turns": turns,
        "error": has_error,
    }


def write_opencode_mcp_config(
    config_path: Path,
    existing: dict[str, Any],
    fcg_bin: str,
    repo: Path,
    enabled: bool,
    explore_only: bool,
) -> None:
    mcp_map = dict(existing.get("mcp", {}))
    cmd = [fcg_bin, "mcp", str(repo)]
    if explore_only:
        cmd.append("--explore-only")
    mcp_map["fcg"] = {
        "type": "local",
        "command": cmd,
        "enabled": enabled,
    }
    updated = dict(existing)
    updated["mcp"] = mcp_map
    config_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")


def run_opencode_once(
    prompt: str,
    repo: Path,
    model: str,
    variant: str | None,
    blocker_dir: Path | None = None,
    timeout: int = 240,
    arm_label: str = "opencode",
) -> dict[str, Any]:
    cmd = ["opencode", "run", "-m", model, "--format", "json"]
    if variant:
        cmd.extend(["--variant", variant])
    cmd.extend(["--", prompt])

    env = os.environ.copy()
    if blocker_dir is not None:
        env["PATH"] = f"{blocker_dir}:{env.get('PATH', '')}"

    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(repo),
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        ms = (time.perf_counter() - t0) * 1000.0
        print(f"  [{arm_label}] TIMEOUT after {timeout}s", file=sys.stderr)
        return {"text": "", "tokens": 0, "turns": 0, "ms": ms, "error": True, "error_detail": f"timeout after {timeout}s"}
    ms = (time.perf_counter() - t0) * 1000.0

    parsed = parse_opencode_ndjson(proc.stdout)
    if proc.returncode != 0 and not parsed["text"]:
        detail = (proc.stderr or proc.stdout or f"exit code {proc.returncode}").strip()
        print(f"  [{arm_label}] ERROR (rc={proc.returncode}): {detail[:500]}", file=sys.stderr)
        return {
            "text": detail,
            "tokens": parsed["tokens"],
            "turns": parsed["turns"],
            "ms": ms,
            "error": True,
            "error_detail": detail[:500],
        }
    if parsed["error"]:
        detail = (proc.stderr or proc.stdout).strip()
        print(f"  [{arm_label}] EVENT ERROR: {detail[:500]}", file=sys.stderr)
        return {
            "text": parsed["text"] or proc.stdout.strip(),
            "tokens": parsed["tokens"],
            "turns": parsed["turns"],
            "ms": ms,
            "error": True,
            "error_detail": detail[:500],
        }
    return {
        "text": parsed["text"] or proc.stdout.strip(),
        "tokens": parsed["tokens"],
        "turns": parsed["turns"],
        "ms": ms,
        "error": False,
        "error_detail": "",
    }


def run_opencode_suite(
    fcg_bin: str,
    repo: Path,
    tasks: list[dict[str, Any]],
    model: str | None,
    variant: str | None,
    ab_explore: bool = False,
) -> list[dict[str, Any]]:
    """Temporarily configures repo-local `opencode.json` for Baseline vs. `fcg` MCP and restores it on exit."""
    use_model = model or "opencode/deepseek-v4.1-flash-free"
    config_path = repo / "opencode.json"
    orig_bytes = config_path.read_bytes() if config_path.is_file() else None
    blocker_dir = make_cli_blocker_dir()

    try:
        existing: dict[str, Any] = {}
        if orig_bytes is not None:
            try:
                existing = json.loads(orig_bytes.decode("utf-8"))
            except json.JSONDecodeError:
                existing = {}

        rows: list[dict[str, Any]] = []
        for task in tasks:
            print(f"[opencode:{use_model}] running {task['id']} ...", file=sys.stderr)

            # Arm 1: Baseline (fcg MCP explicitly disabled; fcg CLI blocked on PATH)
            write_opencode_mcp_config(
                config_path, existing, fcg_bin, repo, enabled=False, explore_only=False
            )
            base = run_opencode_once(
                task["prompt"], repo, use_model, variant, blocker_dir=blocker_dir, arm_label="baseline"
            )

            # Arm 2: fcg Full (all 6 MCP tools)
            write_opencode_mcp_config(
                config_path, existing, fcg_bin, repo, enabled=True, explore_only=False
            )
            fcg_prompt = (
                "Use the `fcg` MCP tools (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice` incl. `outline:<path>`) "
                "instead of reading full files. " + task["prompt"]
            )
            fcg_res = run_opencode_once(
                fcg_prompt, repo, use_model, variant, blocker_dir=blocker_dir, arm_label="fcg-full"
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
            if base.get("error_detail"):
                row["baseline_error_detail"] = base["error_detail"]
            if fcg_res.get("error_detail"):
                row["fcg_error_detail"] = fcg_res["error_detail"]

            # Arm 3 (optional A/B): fcg Explore-Only (1 MCP tool: `fcg_explore`)
            if ab_explore:
                write_opencode_mcp_config(
                    config_path, existing, fcg_bin, repo, enabled=True, explore_only=True
                )
                exp_prompt = (
                    "Use the `fcg_explore` MCP tool instead of reading full files. " + task["prompt"]
                )
                exp_res = run_opencode_once(
                    exp_prompt, repo, use_model, variant, blocker_dir=blocker_dir, arm_label="fcg-explore"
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
                if exp_res.get("error_detail"):
                    row["explore_error_detail"] = exp_res["error_detail"]
            rows.append(row)
        return rows
    finally:
        shutil.rmtree(blocker_dir, ignore_errors=True)
        if orig_bytes is not None:
            config_path.write_bytes(orig_bytes)
        elif config_path.exists():
            config_path.unlink()


def parse_codex_jsonl(stdout: str) -> dict[str, Any]:
    """Parses newline-delimited JSON events from `codex exec --json`."""
    text_parts: list[str] = []
    total_tokens = 0
    cached_tokens = 0
    turns = 0
    mcp_calls = 0
    shell_calls = 0
    has_error = False
    error_msg = ""

    for raw_line in stdout.splitlines():
        line = raw_line.strip()
        if not line or not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(ev, dict):
            continue

        ev_type = str(ev.get("type", ""))
        if ev_type == "item.completed":
            item = ev.get("item")
            if isinstance(item, dict):
                item_type = str(item.get("type", ""))
                if item_type == "agent_message":
                    chunk = item.get("text") or ""
                    if isinstance(chunk, str) and chunk:
                        text_parts.append(chunk)
                elif item_type == "mcp_tool_call":
                    mcp_calls += 1
                elif item_type == "command_execution":
                    shell_calls += 1
        elif ev_type == "turn.completed":
            usage = ev.get("usage")
            if isinstance(usage, dict):
                if isinstance(usage.get("total_tokens"), (int, float)):
                    total_tokens += int(usage["total_tokens"])
                else:
                    # In OpenAI Responses usage, input_tokens already includes cached_input_tokens
                    # and output_tokens already includes reasoning_output_tokens.
                    total_tokens += int(usage.get("input_tokens", 0) or 0) + int(
                        usage.get("output_tokens", 0) or 0
                    )
                cached_tokens += int(usage.get("cached_input_tokens", 0) or 0)
            turns += 1
        elif ev_type == "turn.failed":
            has_error = True
            err = ev.get("error")
            if isinstance(err, dict) and err.get("message"):
                error_msg = str(err["message"])
            elif err:
                error_msg = str(err)
        elif ev_type == "error":
            msg = str(ev.get("message", ""))
            if not msg.lower().startswith("reconnecting"):
                has_error = True
                error_msg = msg or error_msg

    uncached_tokens = max(0, total_tokens - cached_tokens)
    return {
        "text": "\n".join(text_parts).strip(),
        "tokens": total_tokens,
        "cached_tokens": cached_tokens,
        "uncached_tokens": uncached_tokens,
        "turns": turns,
        "mcp_calls": mcp_calls,
        "shell_calls": shell_calls,
        "error": has_error,
        "error_detail": error_msg,
    }


def run_codex_once(
    prompt: str,
    repo: Path,
    fcg_bin: str,
    model: str,
    effort: str | None,
    mcp_mode: str,
    blocker_dir: Path | None = None,
    timeout: int = 240,
    arm_label: str = "codex",
    extra_config_args: list[str] | None = None,
) -> dict[str, Any]:
    codex_bin = shutil.which("codex") or (
        "/usr/local/bin/codex" if Path("/usr/local/bin/codex").exists() else "codex"
    )
    cmd = [
        codex_bin,
        "exec",
        "--json",
        "--ephemeral",
        "--sandbox",
        "read-only",
        "-m",
        model,
    ]
    if effort:
        cmd.extend(["-c", f"model_reasoning_effort={json.dumps(effort)}"])

    if mcp_mode == "none":
        cmd.extend([
            "-c", "mcp_servers.fcg.enabled=false",
            "-c", f"mcp_servers.fcg.command={json.dumps(fcg_bin)}",
            "-c", f"mcp_servers.fcg.args={json.dumps(['mcp', str(repo)])}",
        ])
    elif mcp_mode == "full":
        cmd.extend([
            "-c", "mcp_servers.fcg.enabled=true",
            "-c", f"mcp_servers.fcg.command={json.dumps(fcg_bin)}",
            "-c", f"mcp_servers.fcg.args={json.dumps(['mcp', str(repo)])}",
        ])
    elif mcp_mode == "explore":
        cmd.extend([
            "-c", "mcp_servers.fcg.enabled=true",
            "-c", f"mcp_servers.fcg.command={json.dumps(fcg_bin)}",
            "-c", f"mcp_servers.fcg.args={json.dumps(['mcp', str(repo), '--explore-only'])}",
        ])

    if extra_config_args:
        cmd.extend(extra_config_args)

    cmd.extend(["--", prompt])

    env = os.environ.copy()
    if blocker_dir is not None:
        env["PATH"] = f"{blocker_dir}:{env.get('PATH', '')}"

    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(repo),
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        ms = (time.perf_counter() - t0) * 1000.0
        print(f"  [{arm_label}] TIMEOUT after {timeout}s", file=sys.stderr)
        return {
            "text": "",
            "tokens": 0,
            "cached_tokens": 0,
            "uncached_tokens": 0,
            "turns": 0,
            "mcp_calls": 0,
            "shell_calls": 0,
            "ms": ms,
            "error": True,
            "error_detail": f"timeout after {timeout}s",
        }
    ms = (time.perf_counter() - t0) * 1000.0

    parsed = parse_codex_jsonl(proc.stdout)
    if proc.returncode != 0 and not parsed["text"]:
        detail = (parsed["error_detail"] or proc.stderr or proc.stdout or f"exit code {proc.returncode}").strip()
        print(f"  [{arm_label}] ERROR (rc={proc.returncode}): {detail[:500]}", file=sys.stderr)
        return {
            "text": detail,
            "tokens": parsed["tokens"],
            "cached_tokens": parsed["cached_tokens"],
            "uncached_tokens": parsed["uncached_tokens"],
            "turns": parsed["turns"],
            "mcp_calls": parsed["mcp_calls"],
            "shell_calls": parsed["shell_calls"],
            "ms": ms,
            "error": True,
            "error_detail": detail[:500],
        }
    if parsed["error"]:
        detail = (parsed["error_detail"] or proc.stderr or proc.stdout).strip()
        print(f"  [{arm_label}] EVENT ERROR: {detail[:500]}", file=sys.stderr)
        return {
            "text": parsed["text"] or proc.stdout.strip(),
            "tokens": parsed["tokens"],
            "cached_tokens": parsed["cached_tokens"],
            "uncached_tokens": parsed["uncached_tokens"],
            "turns": parsed["turns"],
            "mcp_calls": parsed["mcp_calls"],
            "shell_calls": parsed["shell_calls"],
            "ms": ms,
            "error": True,
            "error_detail": detail[:500],
        }
    print(
        f"  [{arm_label}] ok: {parsed['tokens']:,} tok ({parsed['uncached_tokens']:,} new), "
        f"{ms:.0f} ms, mcp={parsed['mcp_calls']}, shell={parsed['shell_calls']}",
        file=sys.stderr,
    )
    return {
        "text": parsed["text"] or proc.stdout.strip(),
        "tokens": parsed["tokens"],
        "cached_tokens": parsed["cached_tokens"],
        "uncached_tokens": parsed["uncached_tokens"],
        "turns": parsed["turns"],
        "mcp_calls": parsed["mcp_calls"],
        "shell_calls": parsed["shell_calls"],
        "ms": ms,
        "error": False,
        "error_detail": "",
    }


def run_codex_suite(
    fcg_bin: str,
    repo: Path,
    tasks: list[dict[str, Any]],
    model: str | None,
    effort: str | None,
    ab_explore: bool = False,
) -> list[dict[str, Any]]:
    """Runs Codex CLI with per-run `-c mcp_servers.fcg.*` overrides (no config.toml edits)."""
    use_model = model or "gpt-6-luna"
    use_effort = effort or "low"
    blocker_dir = make_cli_blocker_dir()

    try:
        rows: list[dict[str, Any]] = []
        for task in tasks:
            print(f"[codex:{use_model} effort={use_effort}] running {task['id']} ...", file=sys.stderr)

            # Arm 1: Baseline (fcg MCP disabled; fcg CLI blocked on PATH)
            base = run_codex_once(
                task["prompt"],
                repo,
                fcg_bin,
                use_model,
                use_effort,
                mcp_mode="none",
                blocker_dir=blocker_dir,
                arm_label="baseline",
            )

            # Arm 2: fcg Full (all 6 MCP tools)
            fcg_prompt = (
                "Use the `fcg` MCP tools (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice` incl. `outline:<path>`) "
                "instead of reading full files or running shell grep. " + task["prompt"]
            )
            fcg_res = run_codex_once(
                fcg_prompt,
                repo,
                fcg_bin,
                use_model,
                use_effort,
                mcp_mode="full",
                blocker_dir=blocker_dir,
                arm_label="fcg-full",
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
                "baseline_uncached_tokens": base["uncached_tokens"],
                "fcg_uncached_tokens": fcg_res["uncached_tokens"],
                "token_reduction_pct": round((1.0 - fcg_tok / base_tok) * 100.0, 1),
                "baseline_ms": round(base["ms"], 1),
                "fcg_ms": round(fcg_res["ms"], 1),
                "baseline_turns": base["turns"],
                "fcg_turns": fcg_res["turns"],
                "baseline_shell_calls": base["shell_calls"],
                "fcg_mcp_calls": fcg_res["mcp_calls"],
                "fcg_shell_calls": fcg_res["shell_calls"],
                "baseline_pass": base_pass,
                "fcg_pass": fcg_pass,
                "baseline_recall": round(base_recall, 2),
                "fcg_recall": round(fcg_recall, 2),
                "baseline_error": base["error"],
                "fcg_error": fcg_res["error"],
            }
            if base.get("error_detail"):
                row["baseline_error_detail"] = base["error_detail"]
            if fcg_res.get("error_detail"):
                row["fcg_error_detail"] = fcg_res["error_detail"]

            # Arm 3 (optional A/B): fcg Explore-Only (1 MCP tool: `fcg_explore`)
            if ab_explore:
                exp_prompt = (
                    "Use the `fcg_explore` MCP tool instead of reading full files or running shell grep. "
                    + task["prompt"]
                )
                exp_res = run_codex_once(
                    exp_prompt,
                    repo,
                    fcg_bin,
                    use_model,
                    use_effort,
                    mcp_mode="explore",
                    blocker_dir=blocker_dir,
                    arm_label="fcg-explore",
                )
                exp_pass, exp_recall = check_recall(exp_res["text"], task["must_contain"])
                exp_tok = max(1, exp_res["tokens"])
                row.update(
                    {
                        "explore_tokens": exp_res["tokens"],
                        "explore_uncached_tokens": exp_res["uncached_tokens"],
                        "explore_reduction_pct": round((1.0 - exp_tok / base_tok) * 100.0, 1),
                        "explore_ms": round(exp_res["ms"], 1),
                        "explore_turns": exp_res["turns"],
                        "explore_mcp_calls": exp_res["mcp_calls"],
                        "explore_shell_calls": exp_res["shell_calls"],
                        "explore_pass": exp_pass,
                        "explore_recall": round(exp_recall, 2),
                        "explore_error": exp_res["error"],
                    }
                )
                if exp_res.get("error_detail"):
                    row["explore_error_detail"] = exp_res["error_detail"]
            rows.append(row)
        return rows
    finally:
        shutil.rmtree(blocker_dir, ignore_errors=True)


def make_cli_allow_dir(fcg_bin: str) -> Path:
    """Creates a temporary bin directory exposing the real `fcg` binary on PATH."""
    d = Path(tempfile.mkdtemp(prefix="fcg-allow-cli-"))
    (d / "fcg").symlink_to(Path(fcg_bin).resolve())
    return d


def run_codex_cli_suite(
    fcg_bin: str,
    repo: Path,
    tasks: list[dict[str, Any]],
    model: str | None,
    effort: str | None,
) -> list[dict[str, Any]]:
    """Runs Codex CLI Baseline vs. `fcg explore` via shell (zero MCP `tool_search` turn overhead)."""
    use_model = model or "gpt-6-luna"
    use_effort = effort or "low"
    blocker_dir = make_cli_blocker_dir()
    allow_dir = make_cli_allow_dir(fcg_bin)

    try:
        rows: list[dict[str, Any]] = []
        for task in tasks:
            print(f"[codex-cli:{use_model} effort={use_effort}] running {task['id']} ...", file=sys.stderr)

            # Arm 1: Baseline (fcg MCP disabled; fcg CLI blocked on PATH)
            base = run_codex_once(
                task["prompt"],
                repo,
                fcg_bin,
                use_model,
                use_effort,
                mcp_mode="none",
                blocker_dir=blocker_dir,
                arm_label="baseline",
            )

            # Arm 2: fcg CLI (`fcg explore` via built-in shell — no deferred MCP tool_search turn!)
            cli_prompt = (
                "Run `fcg explore \"<query>\"` via shell as your first command instead of grepping or reading full files. "
                + task["prompt"]
            )
            fcg_res = run_codex_once(
                cli_prompt,
                repo,
                fcg_bin,
                use_model,
                use_effort,
                mcp_mode="none",
                blocker_dir=allow_dir,
                arm_label="fcg-cli",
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
                "baseline_uncached_tokens": base["uncached_tokens"],
                "fcg_uncached_tokens": fcg_res["uncached_tokens"],
                "token_reduction_pct": round((1.0 - fcg_tok / base_tok) * 100.0, 1),
                "baseline_ms": round(base["ms"], 1),
                "fcg_ms": round(fcg_res["ms"], 1),
                "baseline_turns": base["turns"],
                "fcg_turns": fcg_res["turns"],
                "baseline_shell_calls": base["shell_calls"],
                "fcg_mcp_calls": fcg_res["mcp_calls"],
                "fcg_shell_calls": fcg_res["shell_calls"],
                "baseline_pass": base_pass,
                "fcg_pass": fcg_pass,
                "baseline_recall": round(base_recall, 2),
                "fcg_recall": round(fcg_recall, 2),
                "baseline_error": base["error"],
                "fcg_error": fcg_res["error"],
            }
            if base.get("error_detail"):
                row["baseline_error_detail"] = base["error_detail"]
            if fcg_res.get("error_detail"):
                row["fcg_error_detail"] = fcg_res["error_detail"]
            rows.append(row)
        return rows
    finally:
        shutil.rmtree(blocker_dir, ignore_errors=True)
        shutil.rmtree(allow_dir, ignore_errors=True)


def find_supported_node(explicit: str | None = None) -> tuple[str | None, str]:
    """Locate a Node.js binary in the supported 20..=24 range for CodeGraph."""
    candidates: list[str] = []
    if explicit:
        candidates.append(explicit)
    env_node = os.environ.get("FCG_BENCH_NODE")
    if env_node:
        candidates.append(env_node)
    candidates.extend([
        "/tmp/fcg-bench-tools/node22/bin/node",
        "/tmp/fcg-bench-tools/node24/bin/node",
        "/opt/homebrew/opt/node@22/bin/node",
        "/opt/homebrew/opt/node@24/bin/node",
        "/opt/homebrew/opt/node@20/bin/node",
        "/usr/local/opt/node@22/bin/node",
        "/usr/local/opt/node@24/bin/node",
    ])
    for pattern in [
        str(Path.home() / ".nvm/versions/node/v22.*/bin/node"),
        str(Path.home() / ".nvm/versions/node/v24.*/bin/node"),
        str(Path.home() / ".nvm/versions/node/v20.*/bin/node"),
    ]:
        candidates.extend(sorted(glob.glob(pattern), reverse=True))
    sys_node = shutil.which("node")
    if sys_node:
        candidates.append(sys_node)

    seen: set[str] = set()
    for cand in candidates:
        if not cand or cand in seen or not os.path.isfile(cand):
            continue
        seen.add(cand)
        proc = subprocess.run([cand, "-v"], capture_output=True, text=True, timeout=5)
        if proc.returncode != 0:
            continue
        ver = proc.stdout.strip()
        m = re.match(r"^v?(\d+)\.", ver)
        if m and 20 <= int(m.group(1)) <= 24:
            return cand, ver
    return None, ""


def _write_cli_blocker(directory: Path, name: str) -> None:
    stub = directory / name
    stub.write_text(
        f"#!/bin/sh\necho '{name} CLI is disabled during this benchmark arm' >&2\nexit 126\n",
        encoding="utf-8",
    )
    stub.chmod(stub.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def make_codegraph_cli_dir(node_bin: str, codegraph_js: str) -> Path:
    """Creates a temporary bin directory exposing `codegraph` via Node 20-24 while blocking `fcg`."""
    import shlex

    d = Path(tempfile.mkdtemp(prefix="cg-allow-cli-"))
    wrapper = d / "codegraph"
    wrapper.write_text(
        f"#!/bin/sh\nexec {shlex.quote(node_bin)} {shlex.quote(codegraph_js)} \"$@\"\n",
        encoding="utf-8",
    )
    wrapper.chmod(wrapper.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    _write_cli_blocker(d, "fcg")
    return d


def run_codex_vs_codegraph_suite(
    fcg_bin: str,
    repo: Path,
    tasks: list[dict[str, Any]],
    model: str | None,
    effort: str | None,
    node_bin: str | None = None,
    codegraph_js: str = "/tmp/fcg-bench-tools/codegraph/dist/bin/codegraph.js",
) -> list[dict[str, Any]]:
    """3-way apples-to-apples live Codex CLI eval: Baseline vs. `fcg explore` CLI vs. `codegraph explore` CLI."""
    use_model = model or "gpt-6-luna"
    use_effort = effort or "low"
    resolved_node, node_ver = find_supported_node(node_bin)
    if not resolved_node:
        raise RuntimeError("CodeGraph requires Node.js 20-24 (pass --node-bin or set FCG_BENCH_NODE)")
    if not Path(codegraph_js).is_file():
        raise FileNotFoundError(f"CodeGraph binary not found: {codegraph_js}")

    cg_dir = repo / ".codegraph"
    had_cg_dir = cg_dir.exists()
    cg_env = os.environ.copy()
    cg_env["PATH"] = f"{Path(resolved_node).parent}:{cg_env.get('PATH', '')}"
    print(f"[setup] indexing repo with CodeGraph (Node {node_ver}) ...", file=sys.stderr)
    if not had_cg_dir:
        subprocess.run(
            [resolved_node, codegraph_js, "init", "-y", "--local-only", str(repo)],
            cwd=str(repo),
            env=cg_env,
            check=True,
            capture_output=True,
        )
    else:
        subprocess.run(
            [resolved_node, codegraph_js, "index", "-q", str(repo)],
            cwd=str(repo),
            env=cg_env,
            check=True,
            capture_output=True,
        )

    blocker_dir = make_cli_blocker_dir()
    _write_cli_blocker(blocker_dir, "codegraph")
    allow_dir = make_cli_allow_dir(fcg_bin)
    _write_cli_blocker(allow_dir, "codegraph")
    cg_cli_dir = make_codegraph_cli_dir(resolved_node, codegraph_js)
    cg_disable_args = [
        "-c", "mcp_servers.codegraph.enabled=false",
        "-c", f"mcp_servers.codegraph.command={json.dumps(resolved_node)}",
        "-c", f"mcp_servers.codegraph.args={json.dumps([codegraph_js, 'serve', '--mcp', '--no-telemetry'])}",
    ]

    try:
        rows: list[dict[str, Any]] = []
        for task in tasks:
            print(f"[codex-vs-codegraph:{use_model} effort={use_effort}] running {task['id']} ...", file=sys.stderr)

            # Arm 1: Baseline (no MCP; both `fcg` and `codegraph` CLIs blocked)
            base = run_codex_once(
                task["prompt"],
                repo,
                fcg_bin,
                use_model,
                use_effort,
                mcp_mode="none",
                blocker_dir=blocker_dir,
                arm_label="baseline",
                extra_config_args=cg_disable_args,
            )

            # Arm 2: fcg CLI (full CLI toolset with smart routing: use graph for multi-file/impact/trace/affected, skip for trivial 1-file reads)
            cli_prompt = (
                "You have the `fcg` code-graph CLI on PATH: `fcg impact <symbol> --hops 2`, `fcg trace <from> <to>`, "
                "`fcg affected <file>`, `fcg explore \"<query>\"`, `fcg find <q>`, `fcg slice <span|symbol>`. "
                "Use `fcg` for multi-file exploration, multi-hop callers/blast radius, call traces, and affected tests; "
                "for trivial single-file reads where you already know the exact file path (e.g. root package.json), read it directly without calling `fcg`. "
                + task["prompt"]
            )
            fcg_res = run_codex_once(
                cli_prompt,
                repo,
                fcg_bin,
                use_model,
                use_effort,
                mcp_mode="none",
                blocker_dir=allow_dir,
                arm_label="fcg-cli",
                extra_config_args=cg_disable_args,
            )

            # Arm 3: CodeGraph CLI (symmetric full CLI toolset with the exact same smart routing rule)
            cg_prompt = (
                "You have the `codegraph` code-graph CLI on PATH: `codegraph impact <symbol>`, `codegraph callers <symbol>`, "
                "`codegraph callees <symbol>`, `codegraph affected <file>`, `codegraph explore \"<query>\"`, `codegraph node <name>`, `codegraph query <q>`. "
                "Use `codegraph` for multi-file exploration, multi-hop callers/blast radius, call traces, and affected tests; "
                "for trivial single-file reads where you already know the exact file path (e.g. root package.json), read it directly without calling `codegraph`. "
                + task["prompt"]
            )
            cg_res = run_codex_once(
                cg_prompt,
                repo,
                fcg_bin,
                use_model,
                use_effort,
                mcp_mode="none",
                blocker_dir=cg_cli_dir,
                arm_label="codegraph-cli",
                extra_config_args=cg_disable_args,
            )

            base_pass, base_recall = check_recall(base["text"], task["must_contain"])
            fcg_pass, fcg_recall = check_recall(fcg_res["text"], task["must_contain"])
            cg_pass, cg_recall = check_recall(cg_res["text"], task["must_contain"])
            base_tok = max(1, base["tokens"])
            fcg_tok = max(1, fcg_res["tokens"])
            cg_tok = max(1, cg_res["tokens"])

            row: dict[str, Any] = {
                "id": task["id"],
                "category": task["category"],
                "baseline_tokens": base["tokens"],
                "fcg_tokens": fcg_res["tokens"],
                "competitor_name": "codegraph",
                "competitor_tokens": cg_res["tokens"],
                "baseline_uncached_tokens": base["uncached_tokens"],
                "fcg_uncached_tokens": fcg_res["uncached_tokens"],
                "competitor_uncached_tokens": cg_res["uncached_tokens"],
                "token_reduction_pct": round((1.0 - fcg_tok / base_tok) * 100.0, 1),
                "competitor_reduction_pct": round((1.0 - cg_tok / base_tok) * 100.0, 1),
                "baseline_ms": round(base["ms"], 1),
                "fcg_ms": round(fcg_res["ms"], 1),
                "competitor_ms": round(cg_res["ms"], 1),
                "baseline_turns": base["turns"],
                "fcg_turns": fcg_res["turns"],
                "competitor_turns": cg_res["turns"],
                "baseline_shell_calls": base["shell_calls"],
                "fcg_mcp_calls": fcg_res["mcp_calls"],
                "fcg_shell_calls": fcg_res["shell_calls"],
                "competitor_mcp_calls": cg_res["mcp_calls"],
                "competitor_shell_calls": cg_res["shell_calls"],
                "baseline_pass": base_pass,
                "fcg_pass": fcg_pass,
                "competitor_pass": cg_pass,
                "baseline_recall": round(base_recall, 2),
                "fcg_recall": round(fcg_recall, 2),
                "competitor_recall": round(cg_recall, 2),
                "baseline_error": base["error"],
                "fcg_error": fcg_res["error"],
                "competitor_error": cg_res["error"],
            }
            if base.get("error_detail"):
                row["baseline_error_detail"] = base["error_detail"]
            if fcg_res.get("error_detail"):
                row["fcg_error_detail"] = fcg_res["error_detail"]
            if cg_res.get("error_detail"):
                row["competitor_error_detail"] = cg_res["error_detail"]
            rows.append(row)
        return rows
    finally:
        shutil.rmtree(blocker_dir, ignore_errors=True)
        shutil.rmtree(allow_dir, ignore_errors=True)
        shutil.rmtree(cg_cli_dir, ignore_errors=True)
        if not had_cg_dir and cg_dir.exists():
            shutil.rmtree(cg_dir, ignore_errors=True)


def render_markdown(agent: str, rows: list[dict[str, Any]]) -> str:
    has_explore = any("explore_tokens" in r for r in rows)
    has_comp = any("competitor_tokens" in r for r in rows)
    comp_name = str(rows[0].get("competitor_name", "competitor")) if rows and has_comp else "competitor"
    has_uncached = any("baseline_uncached_tokens" in r for r in rows)
    total_base = sum(r["baseline_tokens"] for r in rows)
    total_fcg = sum(r["fcg_tokens"] for r in rows)
    overall_red = round((1.0 - total_fcg / max(1, total_base)) * 100.0, 1)
    base_passes = sum(1 for r in rows if r["baseline_pass"])
    fcg_passes = sum(1 for r in rows if r["fcg_pass"])
    med_base_ms = statistics.median([r["baseline_ms"] for r in rows]) if rows else 0.0
    med_fcg_ms = statistics.median([r["fcg_ms"] for r in rows]) if rows else 0.0
    fcg_label = "`fcg` CLI" if agent in ("codex-cli", "codex-vs-codegraph") else "`fcg` full"

    title = (
        f"# Real-Task Agent Evaluation (`{agent}`): Baseline vs. `fcg` vs. `{comp_name}`"
        if has_comp
        else f"# Real-Task Agent Evaluation (`{agent}`): Baseline vs. `fcg`"
    )
    lines = [
        title,
        "",
        f"- **Tasks:** {len(rows)} real-world engineering queries (architecture, security audit, blast radius, framework bridges, type dispatch, CI impact, non-code configs)",
        f"- **Total Context Tokens:** `{total_base:,}` (Baseline) vs. **`{total_fcg:,}` ({fcg_label})** -> **`{overall_red:.1f}%` reduction**",
        f"- **Ground-Truth Pass Rate:** `{base_passes}/{len(rows)}` (Baseline) vs. **`{fcg_passes}/{len(rows)}` ({fcg_label})**",
        f"- **Median Latency:** `{med_base_ms:.1f} ms` (Baseline) vs. **`{med_fcg_ms:.1f} ms` ({fcg_label})**",
    ]
    if has_comp:
        total_comp = sum(r.get("competitor_tokens", 0) for r in rows)
        comp_red = round((1.0 - total_comp / max(1, total_base)) * 100.0, 1)
        comp_passes = sum(1 for r in rows if r.get("competitor_pass"))
        med_comp_ms = statistics.median([r.get("competitor_ms", 0.0) for r in rows]) if rows else 0.0
        comp_mode = "competitor CLI" if agent == "codex-vs-codegraph" else "competitor MCP"
        lines.append(
            f"- **`{comp_name}` ({comp_mode}):** `{total_comp:,}` tokens (**`{comp_red:.1f}%` vs Baseline**), **`{comp_passes}/{len(rows)}`** pass rate, `{med_comp_ms:.1f} ms` median latency"
        )
    if has_explore:
        total_exp = sum(r.get("explore_tokens", 0) for r in rows)
        exp_red = round((1.0 - total_exp / max(1, total_base)) * 100.0, 1)
        exp_passes = sum(1 for r in rows if r.get("explore_pass"))
        med_exp_ms = statistics.median([r.get("explore_ms", 0.0) for r in rows]) if rows else 0.0
        lines.append(
            f"- **`fcg_explore` (1-call / 1-tool):** `{total_exp:,}` tokens (**`{exp_red:.1f}%` reduction**), **`{exp_passes}/{len(rows)}`** pass rate, `{med_exp_ms:.1f} ms` median latency"
        )
    if has_uncached:
        u_base = sum(r.get("baseline_uncached_tokens", 0) for r in rows)
        u_fcg = sum(r.get("fcg_uncached_tokens", 0) for r in rows)
        u_red = round((1.0 - u_fcg / max(1, u_base)) * 100.0, 1)
        u_line = f"- **Uncached / New Tokens:** `{u_base:,}` (Baseline) vs. **`{u_fcg:,}` ({fcg_label}, `{u_red:.1f}%`)**"
        if has_comp:
            u_comp = sum(r.get("competitor_uncached_tokens", 0) for r in rows)
            u_comp_red = round((1.0 - u_comp / max(1, u_base)) * 100.0, 1)
            u_line += f" vs. **`{u_comp:,}` (`{comp_name}`, `{u_comp_red:.1f}%`)**"
        if has_explore:
            u_exp = sum(r.get("explore_uncached_tokens", 0) for r in rows)
            u_exp_red = round((1.0 - u_exp / max(1, u_base)) * 100.0, 1)
            u_line += f" vs. **`{u_exp:,}` (`fcg_explore`, `{u_exp_red:.1f}%`)**"
        lines.append(u_line)
        s_base = sum(r.get("baseline_shell_calls", 0) for r in rows)
        m_fcg = sum(r.get("fcg_mcp_calls", 0) for r in rows)
        s_fcg = sum(r.get("fcg_shell_calls", 0) for r in rows)
        tool_line = f"- **Tool Calls:** Baseline `{s_base}` shell | {fcg_label} `{m_fcg}` MCP + `{s_fcg}` shell"
        if has_comp:
            m_comp = sum(r.get("competitor_mcp_calls", 0) for r in rows)
            s_comp = sum(r.get("competitor_shell_calls", 0) for r in rows)
            tool_line += f" | `{comp_name}` `{m_comp}` MCP + `{s_comp}` shell"
        if has_explore:
            m_exp = sum(r.get("explore_mcp_calls", 0) for r in rows)
            s_exp = sum(r.get("explore_shell_calls", 0) for r in rows)
            tool_line += f" | `fcg_explore` `{m_exp}` MCP + `{s_exp}` shell"
        lines.append(tool_line)

    lines.append("")
    if has_comp:
        lines.extend([
            f"| Task | Category | Baseline Tok | {fcg_label} Tok | `{comp_name}` Tok | `fcg` Savings | `{comp_name}` Savings | Recall (Base / `fcg` / `{comp_name}`) |",
            "| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |",
        ])
        for r in rows:
            lines.append(
                f"| `{r['id']}` | {r['category']} | {r['baseline_tokens']:,} | **{r['fcg_tokens']:,}** | {r.get('competitor_tokens', 0):,} "
                f"| **{r['token_reduction_pct']:.1f}%** | {r.get('competitor_reduction_pct', 0.0):.1f}% "
                f"| {r['baseline_recall']:.0%} / **{r['fcg_recall']:.0%}** / {r.get('competitor_recall', 0.0):.0%} |"
            )
    elif has_explore:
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
        choices=["dry-run", "gemini", "gemini-ab", "opencode", "opencode-ab", "codex", "codex-ab", "codex-cli", "codex-vs-codegraph"],
        default="dry-run",
        help="Execution mode: `dry-run`, `gemini`, `gemini-ab`, `opencode`, `opencode-ab`, `codex`, `codex-ab`, `codex-cli`, or `codex-vs-codegraph`",
    )
    parser.add_argument(
        "--model",
        default=None,
        help="Model override (e.g. `gpt-6-luna`, `opencode/deepseek-v4.1-flash-free`, or `gemini-2.5-flash`)",
    )
    parser.add_argument(
        "--variant",
        default=None,
        help="Optional reasoning effort (e.g. `low`, `medium`, `high`, `max`)",
    )
    parser.add_argument("--fcg", default="./target/release/fcg", help="Path to fcg binary")
    parser.add_argument("--node-bin", default=None, help="Supported Node.js 20-24 binary for CodeGraph")
    parser.add_argument(
        "--codegraph-js",
        default="/tmp/fcg-bench-tools/codegraph/dist/bin/codegraph.js",
        help="Path to CodeGraph CLI entrypoint",
    )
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
    elif args.agent == "opencode":
        rows = run_opencode_suite(fcg_bin, repo, tasks, args.model, args.variant, ab_explore=False)
    elif args.agent == "opencode-ab":
        rows = run_opencode_suite(fcg_bin, repo, tasks, args.model, args.variant, ab_explore=True)
    elif args.agent == "codex":
        rows = run_codex_suite(fcg_bin, repo, tasks, args.model, args.variant, ab_explore=False)
    elif args.agent == "codex-ab":
        rows = run_codex_suite(fcg_bin, repo, tasks, args.model, args.variant, ab_explore=True)
    elif args.agent == "codex-cli":
        rows = run_codex_cli_suite(fcg_bin, repo, tasks, args.model, args.variant)
    elif args.agent == "codex-vs-codegraph":
        rows = run_codex_vs_codegraph_suite(
            fcg_bin, repo, tasks, args.model, args.variant, args.node_bin, args.codegraph_js
        )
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
