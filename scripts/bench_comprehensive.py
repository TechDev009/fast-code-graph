#!/usr/bin/env python3
"""Comprehensive reproducible benchmark suite for fast-code-graph (`fcg`).

Runs:
  1. fcg engine metrics: cold index, warm sync, disk footprint, graph counts
  2. fcg MCP stdio metrics (warm median of N runs): init, schema overhead,
     fcg_find, fcg_impact, fcg_slice (incl. outline:), fcg_explore
  3. fcg CLI architecture/analysis metrics: hotspots, communities, dead, cycles
  4. Optional competitor MCP comparisons (auto-detected if installed on PATH):
     - Serena (`serena start-mcp-server`)
     - narsil-mcp (`narsil-mcp`)
     - code-review-graph (`code-review-graph serve`)
  5. Optional Codex CLI AI eval (`--ai-eval`), defaulting to model `gpt-6-luna`
     with `--effort medium` (override with `--model` / `--effort`).

Writes:
  - bench/comprehensive.json
  - bench/COMPREHENSIVE.md
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import shutil
import statistics
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_OUT_JSON = REPO / "bench" / "comprehensive.json"
DEFAULT_OUT_MD = REPO / "bench" / "COMPREHENSIVE.md"
DEFAULT_TARGET_FILE = "crates/fcg-core/src/edit/mod.rs"
DEFAULT_TARGET_SYMBOL = "edit_batch"
DEFAULT_EXPLORE_QUERY = "how are symbolic edits syntax-checked and applied atomically"
DEFAULT_AI_MODEL = "gpt-6-luna"
DEFAULT_AI_EFFORT = "medium"


def est_tokens(text: str) -> int:
    return (len(text) + 3) // 4


def median_ms(samples: list[float]) -> float:
    return round(statistics.median(samples), 2) if samples else 0.0


def run_cmd(cmd: list[str], cwd: Path, env: dict[str, str], timeout_s: float = 180.0) -> tuple[int, str, str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout_s,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return proc.returncode, proc.stdout, proc.stderr, elapsed_ms


class McpClient:
    def __init__(self, cmd: list[str], cwd: Path, env: dict[str, str]):
        self.cmd = cmd
        self.proc = subprocess.Popen(
            cmd,
            cwd=str(cwd),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self._id = 0

    def _send(self, msg: dict) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def _recv_id(self, wanted_id: int, timeout_s: float = 90.0) -> dict:
        assert self.proc.stdout is not None
        deadline = time.perf_counter() + timeout_s
        while time.perf_counter() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                stderr = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"MCP exited early ({' '.join(self.cmd)}): {stderr[:500]}")
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("id") == wanted_id:
                return msg
        raise TimeoutError(f"Timed out waiting for MCP id={wanted_id}")

    def request(self, method: str, params: dict | None = None, timeout_s: float = 90.0) -> tuple[dict, float]:
        self._id += 1
        rid = self._id
        t0 = time.perf_counter()
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
        resp = self._recv_id(rid, timeout_s=timeout_s)
        return resp, (time.perf_counter() - t0) * 1000.0

    def notify(self, method: str, params: dict | None = None) -> None:
        self._send({"jsonrpc": "2.0", "method": method, "params": params or {}})

    def initialize(self, timeout_s: float = 90.0) -> tuple[float, list[dict]]:
        _, init_ms = self.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "fcg-bench", "version": "1.0"},
            },
            timeout_s=timeout_s,
        )
        self.notify("notifications/initialized")
        tools_resp, _ = self.request("tools/list", timeout_s=timeout_s)
        tools = tools_resp.get("result", {}).get("tools", [])
        return init_ms, tools

    def call_tool(self, name: str, arguments: dict, timeout_s: float = 90.0) -> tuple[str, float]:
        resp, ms = self.request(
            "tools/call",
            {"name": name, "arguments": arguments},
            timeout_s=timeout_s,
        )
        result = resp.get("result", {})
        if isinstance(result, dict) and "content" in result:
            text = "\n".join(
                str(item["text"])
                for item in result.get("content", [])
                if isinstance(item, dict) and "text" in item
            )
        else:
            text = json.dumps(result)
        return text, ms

    def close(self) -> None:
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            with contextlib.suppress(Exception):
                self.proc.kill()


def dir_size_mb(path: Path) -> float:
    if not path.exists():
        return 0.0
    total = sum(p.stat().st_size for p in path.rglob("*") if p.is_file())
    return round(total / (1024 * 1024), 2)


def bench_fcg_cli(bin_path: Path, repo: Path, env: dict[str, str]) -> dict:
    # Cold index (clean first)
    run_cmd([str(bin_path), "clean", str(repo), "--all-cas"], repo, env)
    rc, _, err, cold_ms = run_cmd([str(bin_path), "index", str(repo)], repo, env)
    if rc != 0:
        return {"error": f"cold index failed: {err[:300]}"}

    # Warm sync median (3 runs)
    warm_samples = []
    for _ in range(3):
        _, _, _, ms = run_cmd([str(bin_path), "index", str(repo)], repo, env)
        warm_samples.append(ms)

    # Status JSON for counts & disk
    status_rc, status_out, _, _ = run_cmd([str(bin_path), "status", str(repo), "--json"], repo, env)
    status_data = {}
    if status_rc == 0:
        try:
            status_data = json.loads(status_out)
        except json.JSONDecodeError:
            status_data = {"raw": status_out.strip()[:300]}

    # Check common CLI analysis commands
    cli_ops = {}
    for label, args in [
        ("hotspots", ["hotspots", str(repo), "--limit", "10"]),
        ("communities", ["communities", str(repo)]),
        ("dead", ["dead", "--path", str(repo)]),
        ("cycles", ["cycles", "--path", str(repo)]),
    ]:
        samples = []
        last_out = ""
        for _ in range(3):
            rc, out, _, ms = run_cmd([str(bin_path), *args], repo, env)
            if rc == 0:
                samples.append(ms)
                last_out = out
        cli_ops[label] = {
            "median_ms": median_ms(samples),
            "tokens": est_tokens(last_out),
            "ok": bool(samples),
        }

    return {
        "cold_index_ms": round(cold_ms, 2),
        "warm_sync_ms": median_ms(warm_samples),
        "status": status_data,
        "git_fcg_disk_mb": dir_size_mb(repo / ".git" / "fcg"),
        "cli_ops": cli_ops,
    }


def bench_fcg_mcp(
    bin_path: Path,
    repo: Path,
    target_file: str,
    target_symbol: str,
    explore_query: str,
    runs: int,
    env: dict[str, str],
) -> dict:
    client = McpClient([str(bin_path), "mcp", str(repo)], repo, env)
    try:
        init_ms, tools = client.initialize()
        schema_tok = est_tokens(json.dumps(tools))

        ops: dict[str, dict] = {}
        cases = [
            ("find", "fcg_find", {"query": target_symbol}),
            ("impact", "fcg_impact", {"target": target_symbol}),
            ("slice", "fcg_slice", {"spans": [f"{target_file}#{target_symbol}"]}),
            ("outline", "fcg_slice", {"spans": [f"outline:{target_file}"]}),
            ("explore", "fcg_explore", {"query": explore_query}),
        ]
        for label, tool_name, args in cases:
            # Warmup once
            client.call_tool(tool_name, args)
            samples = []
            last_text = ""
            for _ in range(runs):
                text, ms = client.call_tool(tool_name, args)
                samples.append(ms)
                last_text = text
            ops[label] = {
                "median_ms": median_ms(samples),
                "min_ms": round(min(samples), 2),
                "tokens": est_tokens(last_text),
            }

        return {
            "init_ms": round(init_ms, 2),
            "tool_count": len(tools),
            "schema_tok": schema_tok,
            "ops": ops,
        }
    finally:
        client.close()


def bench_serena(repo: Path, target_file: str, target_symbol: str, env: dict[str, str]) -> dict:
    serena_bin = shutil.which("serena")
    if not serena_bin:
        return {"skipped": "serena not found on PATH"}
    s_env = env.copy()
    s_env["SERENA_USAGE_REPORTING"] = "false"
    client = McpClient([serena_bin, "start-mcp-server", "--project", str(repo)], repo, s_env)
    try:
        init_ms, tools = client.initialize(timeout_s=120.0)
        names = {t.get("name") for t in tools}
        out: dict = {
            "init_ms": round(init_ms, 2),
            "tool_count": len(tools),
            "schema_tok": est_tokens(json.dumps(tools)),
            "ops": {},
        }
        if "get_symbols_overview" in names:
            text, ms = client.call_tool("get_symbols_overview", {"relative_path": target_file}, timeout_s=120.0)
            out["ops"]["outline"] = {"median_ms": round(ms, 2), "tokens": est_tokens(text)}
        if "find_symbol" in names:
            text, ms = client.call_tool(
                "find_symbol",
                {"name_path_pattern": target_symbol, "relative_path": target_file, "include_body": True},
                timeout_s=120.0,
            )
            out["ops"]["slice"] = {"median_ms": round(ms, 2), "tokens": est_tokens(text)}
        if "find_referencing_symbols" in names:
            text, ms = client.call_tool(
                "find_referencing_symbols",
                {"name_path": target_symbol, "relative_path": target_file},
                timeout_s=120.0,
            )
            out["ops"]["impact"] = {"median_ms": round(ms, 2), "tokens": est_tokens(text)}
        return out
    except Exception as exc:
        return {"error": str(exc)[:400]}
    finally:
        client.close()


def bench_generic_mcp(
    name: str,
    cmd: list[str],
    repo: Path,
    env: dict[str, str],
) -> dict:
    if not shutil.which(cmd[0]):
        return {"skipped": f"{cmd[0]} not found on PATH"}
    client = McpClient(cmd, repo, env)
    try:
        init_ms, tools = client.initialize(timeout_s=120.0)
        return {
            "init_ms": round(init_ms, 2),
            "tool_count": len(tools),
            "schema_tok": est_tokens(json.dumps(tools)),
        }
    except Exception as exc:
        return {"error": f"{name}: {str(exc)[:300]}"}
    finally:
        client.close()


def run_ai_eval(
    repo: Path,
    model: str,
    effort: str,
    env: dict[str, str],
) -> dict:
    codex_bin = shutil.which("codex")
    if not codex_bin:
        return {
            "skipped": "codex CLI not found on PATH",
            "command_hint": (
                f"codex exec --model {model} -c model_reasoning_effort=\"{effort}\" "
                "--full-auto \"Run the tasks in bench/tasks_fcg.json and report token usage\""
            ),
        }
    tasks_file = repo / "bench" / "tasks_fcg.json"
    if not tasks_file.exists():
        return {"skipped": f"{tasks_file} missing"}
    prompt = (
        f"Benchmark evaluation on {repo}. Use the tasks defined in {tasks_file}. "
        "Complete each task concisely with exact file:line citations and report summary metrics."
    )
    cmd = [
        codex_bin,
        "exec",
        "--model",
        model,
        "-c",
        f'model_reasoning_effort="{effort}"',
        "-c",
        "mcp_servers={}",
        "--json",
        prompt,
    ]
    rc, out, err, elapsed_ms = run_cmd(cmd, repo, env, timeout_s=600.0)
    return {
        "model": model,
        "effort": effort,
        "exit_code": rc,
        "elapsed_ms": round(elapsed_ms, 2),
        "stdout_bytes": len(out),
        "stderr_tail": err[-400:] if err else "",
    }


def render_markdown(data: dict) -> str:
    lines: list[str] = []
    lines.append("# Comprehensive fcg Benchmark Report")
    lines.append("")
    lines.append(f"- **Timestamp (UTC)**: `{data['timestamp_utc']}`")
    lines.append(f"- **Repository**: `{data['repo']}`")
    lines.append(f"- **Git commit**: `{data['git_commit']}`")
    lines.append(f"- **Target**: `{data['target_file']}#{data['target_symbol']}`")
    lines.append("")

    cli = data.get("fcg_cli", {})
    if "error" not in cli:
        lines.append("## 1. Engine Sync & CLI Analysis")
        lines.append("")
        lines.append("| Metric | Value |")
        lines.append("| :--- | ---: |")
        lines.append(f"| Cold index | {cli.get('cold_index_ms', 'n/a')} ms |")
        lines.append(f"| Warm sync (median of 3) | {cli.get('warm_sync_ms', 'n/a')} ms |")
        lines.append(f"| Disk size (`.git/fcg`) | {cli.get('git_fcg_disk_mb', 'n/a')} MB |")
        for k, v in cli.get("cli_ops", {}).items():
            lines.append(f"| `fcg {k}` | {v['median_ms']} ms / {v['tokens']} tok |")
        lines.append("")

    mcp = data.get("fcg_mcp", {})
    if "ops" in mcp:
        lines.append("## 2. fcg MCP Stdio Performance (Warm Medians)")
        lines.append("")
        lines.append(f"- **MCP init**: `{mcp['init_ms']} ms`")
        lines.append(f"- **Exposed tools**: `{mcp['tool_count']}` (`{mcp['schema_tok']}` est. schema tok/turn)")
        lines.append("")
        lines.append("| Tool | Median Latency | Min Latency | Output Tokens |")
        lines.append("| :--- | ---: | ---: | ---: |")
        for op, stats in mcp["ops"].items():
            lines.append(
                f"| `fcg_{op}` | {stats['median_ms']} ms | {stats['min_ms']} ms | {stats['tokens']} tok |"
            )
        lines.append("")

    lines.append("## 3. Competitor MCP Comparison")
    lines.append("")
    lines.append("| Server | Init (ms) | Tools | Schema Tok | Status |")
    lines.append("| :--- | ---: | ---: | ---: | :--- |")
    if "init_ms" in mcp:
        lines.append(
            f"| **`fcg`** | {mcp['init_ms']} | {mcp['tool_count']} | {mcp['schema_tok']} | measured |"
        )
    for name, comp in data.get("competitors", {}).items():
        if "init_ms" in comp:
            lines.append(
                f"| `{name}` | {comp['init_ms']} | {comp['tool_count']} | {comp['schema_tok']} | measured |"
            )
        elif "skipped" in comp:
            lines.append(f"| `{name}` | — | — | — | skipped ({comp['skipped']}) |")
        else:
            lines.append(f"| `{name}` | — | — | — | error ({comp.get('error', '')[:80]}) |")
    lines.append("")

    serena = data.get("competitors", {}).get("serena", {})
    if "ops" in serena and "ops" in mcp:
        lines.append("### Fresh Operation-Level Comparison: `fcg` vs `serena`")
        lines.append("")
        lines.append("| Operation | `fcg` | `serena` | Speedup |")
        lines.append("| :--- | ---: | ---: | ---: |")
        for op in ("outline", "slice", "impact"):
            if op in mcp["ops"] and op in serena["ops"]:
                f_ms = mcp["ops"][op]["median_ms"]
                s_ms = serena["ops"][op]["median_ms"]
                f_tok = mcp["ops"][op]["tokens"]
                s_tok = serena["ops"][op]["tokens"]
                spd = f"{s_ms / f_ms:,.1f}x" if f_ms > 0 else "—"
                lines.append(f"| `{op}` | {f_ms} ms / {f_tok} tok | {s_ms} ms / {s_tok} tok | {spd} |")
        lines.append("")

    ai = data.get("ai_eval")
    if ai:
        lines.append("## 4. Codex AI Evaluation")
        lines.append("")
        if "skipped" in ai:
            lines.append(f"Skipped: {ai['skipped']}")
            if "command_hint" in ai:
                lines.append("")
                lines.append("```bash")
                lines.append(ai["command_hint"])
                lines.append("```")
        else:
            lines.append(f"- **Model**: `{ai['model']}` (`effort={ai['effort']}`)")
            lines.append(f"- **Elapsed**: `{ai['elapsed_ms']} ms` (exit `{ai['exit_code']}`)")
            if ai.get("exit_code") != 0 and ai.get("stderr_tail"):
                lines.append("")
                lines.append("```text")
                lines.append(ai["stderr_tail"].strip())
                lines.append("```")
        lines.append("")

    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description="Run comprehensive fcg benchmarks.")
    parser.add_argument("--repo", type=Path, default=REPO, help="Target repository path")
    parser.add_argument("--target-file", default=DEFAULT_TARGET_FILE)
    parser.add_argument("--target-symbol", default=DEFAULT_TARGET_SYMBOL)
    parser.add_argument("--explore-query", default=DEFAULT_EXPLORE_QUERY)
    parser.add_argument("--runs", type=int, default=5, help="Warm MCP runs per tool")
    parser.add_argument("--skip-competitors", action="store_true")
    parser.add_argument("--ai-eval", action="store_true", help="Run Codex CLI AI eval")
    parser.add_argument("--model", default=DEFAULT_AI_MODEL, help="Codex model name")
    parser.add_argument("--effort", default=DEFAULT_AI_EFFORT, help="Reasoning effort")
    parser.add_argument("--out-json", type=Path, default=DEFAULT_OUT_JSON)
    parser.add_argument("--out-md", type=Path, default=DEFAULT_OUT_MD)
    args = parser.parse_args()

    repo = args.repo.resolve()
    bin_path = REPO / "target" / "release" / "fcg"
    if not bin_path.exists():
        print(f"Missing {bin_path}. Build first with: cargo build --release --offline", file=sys.stderr)
        return 1

    env = os.environ.copy()
    rc, commit_out, _, _ = run_cmd(["git", "rev-parse", "--short", "HEAD"], repo, env)
    git_commit = commit_out.strip() if rc == 0 else "unknown"

    data: dict = {
        "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "repo": str(repo),
        "git_commit": git_commit,
        "target_file": args.target_file,
        "target_symbol": args.target_symbol,
    }

    print(f"[1/4] Benchmarking fcg CLI on {repo.name} ({git_commit})...")
    data["fcg_cli"] = bench_fcg_cli(bin_path, repo, env)

    print(f"[2/4] Benchmarking fcg MCP stdio ({args.runs} warm runs/tool)...")
    data["fcg_mcp"] = bench_fcg_mcp(
        bin_path,
        repo,
        args.target_file,
        args.target_symbol,
        args.explore_query,
        args.runs,
        env,
    )

    competitors: dict[str, dict] = {}
    if not args.skip_competitors:
        print("[3/4] Checking installed competitors (serena, narsil-mcp, code-review-graph)...")
        competitors["serena"] = bench_serena(repo, args.target_file, args.target_symbol, env)
        competitors["narsil-mcp"] = bench_generic_mcp("narsil-mcp", ["narsil-mcp"], repo, env)
        competitors["code-review-graph"] = bench_generic_mcp(
            "code-review-graph", ["code-review-graph", "serve"], repo, env
        )
    data["competitors"] = competitors

    if args.ai_eval:
        print(f"[4/4] Running Codex AI eval ({args.model}, effort={args.effort})...")
        data["ai_eval"] = run_ai_eval(repo, args.model, args.effort, env)
    else:
        data["ai_eval"] = {
            "skipped": "pass --ai-eval to run Codex AI benchmark",
            "command_hint": (
                f"python3 scripts/bench_comprehensive.py --ai-eval "
                f"--model {args.model} --effort {args.effort}"
            ),
        }

    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    args.out_json.write_text(json.dumps(data, indent=2) + "\n")
    md = render_markdown(data)
    args.out_md.write_text(md)
    print(f"\nWrote {args.out_json}\nWrote {args.out_md}\n")
    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
