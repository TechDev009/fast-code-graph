#!/usr/bin/env python3
"""
Reproducible head-to-head benchmark for fcg vs. local code-graph & MCP competitors
on a real 4,690-file polyglot TypeScript/Rust/TOML/JSON/MD/YAML monorepo (/Users/a2/Desktop/apps/nifra).

Outputs:
  - bench/head_to_head.json
  - bench/HEAD_TO_HEAD.md
"""

from __future__ import annotations

import json
import math
import os
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable, Optional

REPO_ROOT = Path(__file__).resolve().parent.parent
NIFRA_DIR = Path("/Users/a2/Desktop/apps/nifra")
OUT_JSON = REPO_ROOT / "bench" / "head_to_head.json"
OUT_MD = REPO_ROOT / "bench" / "HEAD_TO_HEAD.md"

FCG_BIN = str(REPO_ROOT / "target" / "release" / "fcg")
LEANGRAPH_BIN = "/tmp/fcg-bench-tools/bin/leangraph"
CANOPY_BIN = "/tmp/fcg-bench-tools/bin/canopy"
NARSIL_BIN = "/tmp/fcg-bench-tools/bin/narsil-mcp"
CRG_BIN = shutil.which("code-review-graph") or "/Library/Frameworks/Python.framework/Versions/3.14/bin/code-review-graph"
CGC_BIN = "/tmp/fcg-bench-tools/cgc-venv/bin/cgc"
CODEGRAPH_JS = "/tmp/fcg-bench-tools/codegraph/dist/bin/codegraph.js"

SYMBOL = "withToolMeta"
TARGET_FILE = "packages/cli/src/mcp-tool-meta.ts"

# Non-code queries across .toml, .json, .md, .yml
NON_CODE_QUERIES = {
    "toml": ("coverageThreshold", "bunfig.toml"),
    "json": ("nifra-monorepo", "package.json"),
    "md": ("Quick start", "README.md"),
    "yml": ("cli-isolation", ".github/workflows/ci.yml"),
}


def tok_count(text: str) -> int:
    return math.ceil(len(text.encode("utf-8")) / 4) if text else 0


def dir_size_mb(path: Path) -> float:
    if not path.exists():
        return 0.0
    if path.is_file():
        return round(path.stat().st_size / (1024 * 1024), 2)
    total = 0
    for root, _, files in os.walk(path):
        for f in files:
            fp = Path(root) / f
            try:
                total += fp.stat().st_size
            except OSError:
                pass
    return round(total / (1024 * 1024), 2)


def run_cmd(cmd: list[str], cwd: Optional[Path] = None, env: Optional[dict[str, str]] = None, timeout: int = 180) -> tuple[int, float, str, str]:
    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd) if cwd else None,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        ms = (time.perf_counter() - t0) * 1000.0
        return proc.returncode, round(ms, 2), proc.stdout, proc.stderr
    except subprocess.TimeoutExpired:
        ms = (time.perf_counter() - t0) * 1000.0
        return -1, round(ms, 2), "", f"TIMEOUT after {timeout}s"
    except Exception as e:
        ms = (time.perf_counter() - t0) * 1000.0
        return -2, round(ms, 2), "", str(e)


class McpClient:
    def __init__(self, cmd: list[str], cwd: Optional[Path] = None, env: Optional[dict[str, str]] = None, startup_timeout: float = 30.0):
        self.cmd = cmd
        self.cwd = str(cwd) if cwd else None
        self.env = env
        self.startup_timeout = startup_timeout
        self.proc: Optional[subprocess.Popen[bytes]] = None
        self._id = 0

    def start(self) -> tuple[float, dict[str, Any]]:
        t0 = time.perf_counter()
        self.proc = subprocess.Popen(
            self.cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=self.cwd,
            env=self.env,
        )
        init_resp = self._rpc(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "fcg-bench", "version": "1.0"},
            },
            timeout=self.startup_timeout,
        )
        init_ms = (time.perf_counter() - t0) * 1000.0
        self._notify("notifications/initialized")
        return round(init_ms, 2), init_resp

    def _notify(self, method: str, params: Optional[dict[str, Any]] = None) -> None:
        assert self.proc and self.proc.stdin
        msg: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self.proc.stdin.write((json.dumps(msg) + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def _rpc(self, method: str, params: Optional[dict[str, Any]] = None, timeout: float = 30.0) -> dict[str, Any]:
        assert self.proc and self.proc.stdin and self.proc.stdout
        self._id += 1
        req_id = self._id
        msg = {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params or {}}
        self.proc.stdin.write((json.dumps(msg) + "\n").encode("utf-8"))
        self.proc.stdin.flush()

        import select
        deadline = time.perf_counter() + timeout
        while True:
            rem = deadline - time.perf_counter()
            if rem <= 0:
                raise TimeoutError(f"MCP {method} timed out after {timeout}s")
            rlist, _, _ = select.select([self.proc.stdout], [], [], rem)
            if not rlist:
                raise TimeoutError(f"MCP {method} timed out after {timeout}s")
            line = self.proc.stdout.readline()
            if not line:
                stderr = self.proc.stderr.read().decode("utf-8", errors="replace") if self.proc.stderr else ""
                raise RuntimeError(f"MCP EOF during {method}: {stderr[:300]}")
            text = line.decode("utf-8", errors="replace").strip()
            if not text:
                continue
            try:
                data = json.loads(text)
            except json.JSONDecodeError:
                continue
            if data.get("id") == req_id:
                return data

    def tools_list(self) -> tuple[int, int, list[dict[str, Any]]]:
        resp = self._rpc("tools/list", {})
        tools = resp.get("result", {}).get("tools", [])
        schema_json = json.dumps(tools, separators=(",", ":"))
        return len(tools), tok_count(schema_json), tools

    def call_tool(self, name: str, arguments: dict[str, Any], timeout: float = 30.0) -> tuple[float, str, bool]:
        t0 = time.perf_counter()
        resp = self._rpc("tools/call", {"name": name, "arguments": arguments}, timeout=timeout)
        ms = (time.perf_counter() - t0) * 1000.0
        if "error" in resp:
            return round(ms, 2), json.dumps(resp["error"]), True
        res = resp.get("result", {})
        is_err = bool(res.get("isError", False))
        parts = []
        for item in res.get("content", []):
            if isinstance(item, dict) and "text" in item:
                parts.append(item["text"])
            else:
                parts.append(json.dumps(item))
        return round(ms, 2), "\n".join(parts), is_err

    def close(self) -> None:
        if self.proc:
            try:
                self.proc.terminate()
                self.proc.wait(timeout=2)
            except Exception:
                try:
                    self.proc.kill()
                except Exception:
                    pass
            self.proc = None


def measure_mcp_init_median(cmd: list[str], cwd: Optional[Path] = None, env: Optional[dict[str, str]] = None, runs: int = 3, startup_timeout: float = 30.0) -> Optional[float]:
    times = []
    for _ in range(runs):
        c = McpClient(cmd, cwd=cwd, env=env, startup_timeout=startup_timeout)
        try:
            ms, _ = c.start()
            times.append(ms)
        except Exception as e:
            print(f"  [warn] init failed: {e}", file=sys.stderr)
            return None
        finally:
            c.close()
    return round(statistics.median(times), 2) if times else None


def measure_warm_tool(client: McpClient, name: str, args: dict[str, Any], runs: int = 5, timeout: float = 30.0) -> dict[str, Any]:
    # 1 warmup call
    try:
        _, out0, is_err0 = client.call_tool(name, args, timeout=timeout)
    except Exception as e:
        return {"ok": False, "error": str(e)}

    latencies = []
    last_out = out0
    last_err = is_err0
    for _ in range(runs):
        try:
            ms, out, is_err = client.call_tool(name, args, timeout=timeout)
            latencies.append(ms)
            last_out = out
            last_err = is_err
        except Exception as e:
            return {"ok": False, "error": str(e)}

    return {
        "ok": not last_err,
        "median_ms": round(statistics.median(latencies), 2),
        "tokens": tok_count(last_out),
        "sample_preview": last_out[:180].replace("\n", " "),
    }


def check_non_code(client: McpClient, query_fn: Callable[[str], tuple[str, dict[str, Any]]]) -> dict[str, Any]:
    results: dict[str, Any] = {}
    passed = 0
    for ext, (needle, expected_file) in NON_CODE_QUERIES.items():
        tool_name, args = query_fn(needle)
        try:
            ms, out, is_err = client.call_tool(tool_name, args, timeout=20.0)
            found = (not is_err) and (expected_file in out or needle.lower() in out.lower()) and ("no results" not in out.lower()) and ("not found" not in out.lower()) and (len(out.strip()) > 20)
            # More strict: check expected filename or path stem appears in output
            stem = Path(expected_file).name
            found_file = (not is_err) and (stem in out)
            results[ext] = {
                "query": needle,
                "expected_file": expected_file,
                "found_file": found_file,
                "ms": ms,
                "tokens": tok_count(out),
            }
            if found_file:
                passed += 1
        except Exception as e:
            results[ext] = {"query": needle, "expected_file": expected_file, "found_file": False, "error": str(e)}
    results["passed_count"] = passed
    results["total_count"] = len(NON_CODE_QUERIES)
    return results


def bench_fcg() -> dict[str, Any]:
    print("[1/7] Benchmarking fcg...")
    idx_dir = NIFRA_DIR / ".git" / "fcg"
    if idx_dir.exists():
        shutil.rmtree(idx_dir)
    rc1, cold_ms, _, err1 = run_cmd([FCG_BIN, "index", str(NIFRA_DIR)])
    rc2, warm_ms, _, err2 = run_cmd([FCG_BIN, "index", str(NIFRA_DIR)])
    disk_mb = dir_size_mb(idx_dir)

    cmd = [FCG_BIN, "mcp", str(NIFRA_DIR)]
    init_ms = measure_mcp_init_median(cmd)
    client = McpClient(cmd)
    client.start()
    try:
        tool_count, schema_tokens, _ = client.tools_list()
        find_res = measure_warm_tool(client, "fcg_find", {"query": SYMBOL})
        impact_res = measure_warm_tool(client, "fcg_impact", {"target": SYMBOL})
        slice_res = measure_warm_tool(client, "fcg_slice", {"spans": [SYMBOL]})
        non_code = check_non_code(client, lambda q: ("fcg_find", {"query": q}))
    finally:
        client.close()

    return {
        "tool": "fcg",
        "version": "v0.2.0 (Rust)",
        "installed": True,
        "index_cold_ms": cold_ms if rc1 == 0 else None,
        "index_warm_ms": warm_ms if rc2 == 0 else None,
        "disk_mb": disk_mb,
        "mcp_init_ms": init_ms,
        "mcp_tool_count": tool_count,
        "mcp_schema_tokens": schema_tokens,
        "find": find_res,
        "impact": impact_res,
        "slice": slice_res,
        "non_code": non_code,
        "notes": f"cold rc={rc1} {err1[:80]}".strip() if rc1 != 0 else "",
    }


def bench_leangraph() -> dict[str, Any]:
    print("[2/7] Benchmarking leangraph...")
    idx_dir = NIFRA_DIR / ".leangraph"
    if idx_dir.exists():
        shutil.rmtree(idx_dir)
    rc1, cold_ms, _, err1 = run_cmd([LEANGRAPH_BIN, "index", str(NIFRA_DIR)])
    rc2, warm_ms, _, err2 = run_cmd([LEANGRAPH_BIN, "index", str(NIFRA_DIR)])
    disk_mb = dir_size_mb(idx_dir)

    cmd = [LEANGRAPH_BIN, "serve", "--mcp", "--path", str(NIFRA_DIR)]
    init_ms = measure_mcp_init_median(cmd)
    client = McpClient(cmd)
    client.start()
    try:
        tool_count, schema_tokens, _ = client.tools_list()
        find_res = measure_warm_tool(client, "leangraph_explore", {"symbols": [SYMBOL]})
        impact_res = measure_warm_tool(client, "leangraph_node", {"symbol": SYMBOL})
        slice_res = impact_res  # leangraph_node returns full source + edges
        non_code = check_non_code(client, lambda q: ("leangraph_explore", {"symbols": [q]}))
    finally:
        client.close()

    return {
        "tool": "leangraph",
        "version": "Rust",
        "installed": True,
        "index_cold_ms": cold_ms if rc1 == 0 else None,
        "index_warm_ms": warm_ms if rc2 == 0 else None,
        "disk_mb": disk_mb,
        "mcp_init_ms": init_ms,
        "mcp_tool_count": tool_count,
        "mcp_schema_tokens": schema_tokens,
        "find": find_res,
        "impact": impact_res,
        "slice": slice_res,
        "non_code": non_code,
        "notes": "leangraph_node combines source + callers/callees",
    }


def bench_canopy() -> dict[str, Any]:
    print("[3/7] Benchmarking canopy...")
    idx_dir = NIFRA_DIR / ".canopy"
    if idx_dir.exists():
        shutil.rmtree(idx_dir)
    rc1, cold_ms, _, err1 = run_cmd([CANOPY_BIN, "index", "build", str(NIFRA_DIR)], cwd=NIFRA_DIR)
    rc2, warm_ms, _, err2 = run_cmd([CANOPY_BIN, "index", "build", str(NIFRA_DIR)], cwd=NIFRA_DIR)
    disk_mb = dir_size_mb(idx_dir)

    cmd = [CANOPY_BIN, "mcp", "--root", str(NIFRA_DIR)]
    init_ms = measure_mcp_init_median(cmd, cwd=NIFRA_DIR)
    client = McpClient(cmd, cwd=NIFRA_DIR)
    client.start()
    try:
        tool_count, schema_tokens, _ = client.tools_list()
        find_res = measure_warm_tool(client, "gts_grep", {"pattern": SYMBOL})
        impact_res = measure_warm_tool(client, "gts_callgraph", {"name": SYMBOL, "reverse": True})
        slice_res = measure_warm_tool(client, "gts_context", {"file": TARGET_FILE, "task": SYMBOL, "tokens": 1000})
        non_code = check_non_code(client, lambda q: ("gts_grep", {"pattern": q}))
    finally:
        client.close()

    return {
        "tool": "canopy",
        "version": "Go",
        "installed": True,
        "index_cold_ms": cold_ms if rc1 == 0 else None,
        "index_warm_ms": warm_ms if rc2 == 0 else None,
        "disk_mb": disk_mb,
        "mcp_init_ms": init_ms,
        "mcp_tool_count": tool_count,
        "mcp_schema_tokens": schema_tokens,
        "find": find_res,
        "impact": impact_res,
        "slice": slice_res,
        "non_code": non_code,
        "notes": f"cold rc={rc1} {err1[:80]}".strip() if rc1 != 0 else "",
    }


def bench_crg() -> dict[str, Any]:
    print("[4/7] Benchmarking code-review-graph...")
    idx_dir = NIFRA_DIR / ".code-review-graph"
    disk_mb = dir_size_mb(idx_dir)
    # Leave pre-existing graph.db intact; measure warm update
    rc2, warm_ms, _, err2 = run_cmd([CRG_BIN, "update", "--repo", str(NIFRA_DIR)], cwd=NIFRA_DIR, timeout=120)

    cmd = [CRG_BIN, "serve"]
    init_ms = measure_mcp_init_median(cmd, cwd=NIFRA_DIR)
    client = McpClient(cmd, cwd=NIFRA_DIR)
    client.start()
    try:
        tool_count, schema_tokens, _ = client.tools_list()
        find_res = measure_warm_tool(client, "semantic_search_nodes_tool", {"query": SYMBOL, "repo_root": str(NIFRA_DIR)})
        impact_res = measure_warm_tool(client, "query_graph_tool", {"pattern": "callers_of", "target": SYMBOL, "repo_root": str(NIFRA_DIR)})
        slice_res = measure_warm_tool(client, "get_minimal_context_tool", {"task": SYMBOL, "changed_files": [TARGET_FILE], "repo_root": str(NIFRA_DIR)})
        non_code = check_non_code(client, lambda q: ("semantic_search_nodes_tool", {"query": q, "repo_root": str(NIFRA_DIR)}))
    finally:
        client.close()

    return {
        "tool": "code-review-graph",
        "version": "Python (SQLite)",
        "installed": True,
        "index_cold_ms": None,  # pre-existing 721.9 MB DB preserved
        "index_warm_ms": warm_ms if rc2 == 0 else None,
        "disk_mb": disk_mb,
        "mcp_init_ms": init_ms,
        "mcp_tool_count": tool_count,
        "mcp_schema_tokens": schema_tokens,
        "find": find_res,
        "impact": impact_res,
        "slice": slice_res,
        "non_code": non_code,
        "notes": "Pre-existing .code-review-graph/graph.db preserved (cold build skipped to avoid overwriting user DB)",
    }


def bench_narsil() -> dict[str, Any]:
    print("[5/7] Benchmarking narsil-mcp...")
    idx_dir = Path("/tmp/fcg-bench-tools/narsil-idx")
    if idx_dir.exists():
        shutil.rmtree(idx_dir)
    idx_dir.mkdir(parents=True, exist_ok=True)

    cmd = [NARSIL_BIN, "--persist", "--index-path", str(idx_dir), "--call-graph", "--repos", str(NIFRA_DIR)]
    # First run indexes asynchronously in the background; poll until EAGAIN clears
    t0 = time.perf_counter()
    c1 = McpClient(cmd, startup_timeout=180.0)
    try:
        c1.start()
        deadline = time.perf_counter() + 180.0
        indexed = False
        while time.perf_counter() < deadline:
            _, out, is_err = c1.call_tool("find_symbols", {"pattern": SYMBOL}, timeout=30.0)
            if "EAGAIN" not in out and "-32001" not in out:
                indexed = True
                break
            time.sleep(0.5)
        cold_ms = round((time.perf_counter() - t0) * 1000.0, 2) if indexed else None
    except Exception as e:
        c1.close()
        return {"tool": "narsil-mcp", "version": "Rust", "installed": True, "error": str(e)}
    c1.close()

    disk_mb = dir_size_mb(idx_dir)
    init_ms = measure_mcp_init_median(cmd, startup_timeout=60.0)
    client = McpClient(cmd, startup_timeout=60.0)
    client.start()
    try:
        tool_count, schema_tokens, _ = client.tools_list()
        # Wait briefly if warm startup also checks index asynchronously
        for _ in range(60):
            _, probe_out, _ = client.call_tool("find_symbols", {"pattern": SYMBOL}, timeout=30.0)
            if "EAGAIN" not in probe_out and "-32001" not in probe_out:
                break
            time.sleep(0.25)
        find_res = measure_warm_tool(client, "find_symbols", {"pattern": SYMBOL})
        impact_res = measure_warm_tool(client, "impact_of", {"symbol": SYMBOL})
        slice_res = measure_warm_tool(client, "get_symbol_definition", {"symbol": SYMBOL})
        non_code = check_non_code(client, lambda q: ("search_code", {"query": q}))
    finally:
        client.close()

    return {
        "tool": "narsil-mcp",
        "version": "Rust",
        "installed": True,
        "index_cold_ms": cold_ms,
        "index_warm_ms": init_ms,  # narsil-mcp loads persisted index on startup
        "disk_mb": disk_mb,
        "mcp_init_ms": init_ms,
        "mcp_tool_count": tool_count,
        "mcp_schema_tokens": schema_tokens,
        "find": find_res,
        "impact": impact_res,
        "slice": slice_res,
        "non_code": non_code,
        "notes": "Indexes on MCP startup with --persist --call-graph",
    }


def bench_cgc() -> dict[str, Any]:
    print("[6/7] Benchmarking CodeGraphContext (cgc)...")
    # Clear existing cgc index for nifra if any, then index
    run_cmd([CGC_BIN, "delete", str(NIFRA_DIR)], timeout=30)
    rc1, cold_ms, _, err1 = run_cmd([CGC_BIN, "index", str(NIFRA_DIR)], timeout=180)
    rc2, warm_ms, _, err2 = run_cmd([CGC_BIN, "update", str(NIFRA_DIR)], timeout=180)
    disk_mb = dir_size_mb(Path.home() / ".codegraphcontext")

    cmd = [CGC_BIN, "mcp", "start"]
    init_ms = measure_mcp_init_median(cmd, cwd=NIFRA_DIR, startup_timeout=30.0)
    client = McpClient(cmd, cwd=NIFRA_DIR, startup_timeout=30.0)
    client.start()
    try:
        tool_count, schema_tokens, _ = client.tools_list()
        find_res = measure_warm_tool(client, "find_code", {"query": SYMBOL, "repo_path": str(NIFRA_DIR)})
        impact_res = measure_warm_tool(client, "analyze_code_relationships", {"query_type": "find_callers", "target": SYMBOL, "repo_path": str(NIFRA_DIR)})
        slice_res = {"ok": False, "error": "no dedicated slice tool"}
        non_code = check_non_code(client, lambda q: ("find_code", {"query": q, "repo_path": str(NIFRA_DIR)}))
    finally:
        client.close()

    return {
        "tool": "CodeGraphContext (cgc)",
        "version": "Python (FalkorDBLite)",
        "installed": True,
        "index_cold_ms": cold_ms if rc1 == 0 else None,
        "index_warm_ms": warm_ms if rc2 == 0 else None,
        "disk_mb": disk_mb,
        "mcp_init_ms": init_ms,
        "mcp_tool_count": tool_count,
        "mcp_schema_tokens": schema_tokens,
        "find": find_res,
        "impact": impact_res,
        "slice": slice_res,
        "non_code": non_code,
        "notes": f"cold rc={rc1} {err1[:80]}".strip() if rc1 != 0 else "",
    }


def bench_codegraph() -> dict[str, Any]:
    print("[7/7] Benchmarking codegraph (Node)...")
    idx_dir = NIFRA_DIR / ".codegraph"
    if idx_dir.exists():
        shutil.rmtree(idx_dir)
    env = os.environ.copy()
    env["CODEGRAPH_ALLOW_UNSAFE_NODE"] = "1"
    rc1, cold_ms, out1, err1 = run_cmd(["node", CODEGRAPH_JS, "index", "-q", str(NIFRA_DIR)], cwd=NIFRA_DIR, env=env, timeout=180)
    if rc1 != 0:
        mcp_cmd = ["node", CODEGRAPH_JS, "serve", "--mcp"]
        init_ms = measure_mcp_init_median(mcp_cmd, cwd=NIFRA_DIR, env=env)
        tool_count, schema_tokens = 1, None
        try:
            c = McpClient(mcp_cmd, cwd=NIFRA_DIR, env=env)
            c.start()
            tool_count, schema_tokens, _ = c.tools_list()
            c.close()
        except Exception:
            pass
        return {
            "tool": "codegraph",
            "version": "TypeScript/Node",
            "installed": True,
            "index_cold_ms": None,
            "index_warm_ms": None,
            "disk_mb": dir_size_mb(idx_dir),
            "mcp_init_ms": init_ms,
            "mcp_tool_count": tool_count,
            "mcp_schema_tokens": schema_tokens,
            "find": {"ok": False, "error": f"index failed rc={rc1}"},
            "impact": {"ok": False, "error": f"index failed rc={rc1}"},
            "slice": {"ok": False, "error": f"index failed rc={rc1}"},
            "non_code": {"passed_count": 0, "total_count": 4},
            "notes": f"Failed on Node 26.15.0 (rc={rc1}): {(err1 or out1)[:160].strip()}",
        }

    rc2, warm_ms, _, _ = run_cmd(["node", CODEGRAPH_JS, "index", "-q", str(NIFRA_DIR)], cwd=NIFRA_DIR, env=env, timeout=180)
    disk_mb = dir_size_mb(idx_dir)
    cmd = ["node", CODEGRAPH_JS, "serve", "--mcp"]
    init_ms = measure_mcp_init_median(cmd, cwd=NIFRA_DIR, env=env)
    client = McpClient(cmd, cwd=NIFRA_DIR, env=env)
    client.start()
    try:
        tool_count, schema_tokens, _ = client.tools_list()
        find_res = measure_warm_tool(client, "codegraph_explore", {"query": SYMBOL, "projectPath": str(NIFRA_DIR)})
        impact_res = find_res
        slice_res = find_res
        non_code = check_non_code(client, lambda q: ("codegraph_explore", {"query": q, "projectPath": str(NIFRA_DIR)}))
    finally:
        client.close()

    return {
        "tool": "codegraph",
        "version": "TypeScript/Node",
        "installed": True,
        "index_cold_ms": cold_ms,
        "index_warm_ms": warm_ms if rc2 == 0 else None,
        "disk_mb": disk_mb,
        "mcp_init_ms": init_ms,
        "mcp_tool_count": tool_count,
        "mcp_schema_tokens": schema_tokens,
        "find": find_res,
        "impact": impact_res,
        "slice": slice_res,
        "non_code": non_code,
        "notes": "Single unified codegraph_explore tool; run with CODEGRAPH_ALLOW_UNSAFE_NODE=1 on Node 26",
    }


def fmt_ms(v: Optional[float]) -> str:
    return f"{v:.2f} ms" if isinstance(v, (int, float)) else "—"


def fmt_query(q: dict[str, Any]) -> str:
    if not q or not q.get("ok"):
        return f"ERR ({q.get('error', 'fail')[:24]})" if q and q.get("error") else "—"
    return f"{q['median_ms']:.2f} ms / {q['tokens']} tok"


def render_markdown(data: dict[str, Any]) -> str:
    lines = [
        "# Head-to-Head Benchmark on Nifra (4,690-file polyglot monorepo)",
        "",
        f"- **Target repository:** `{data['repo']}` ({data['full_file_tokens']} tokens in full `{TARGET_FILE}`)",
        f"- **Target symbol:** `{SYMBOL}`",
        "- **Query latency:** Median of 5 warm MCP `tools/call` round-trips; token counts use `ceil(utf8_bytes / 4)`.",
        "",
        "| Tool | Cold Index | Warm Re-index | Disk Size | MCP Init | Tools / Schema Tok | Find (`withToolMeta`) | Callers / Impact | Slice (`withToolMeta`) | Non-Code (`.toml/.json/.md/.yml`) |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |",
    ]
    for r in data["results"]:
        nc = r.get("non_code", {})
        nc_str = f"{nc.get('passed_count', 0)}/{nc.get('total_count', 4)}"
        tools_str = f"{r.get('mcp_tool_count', '—')} / {r.get('mcp_schema_tokens', '—')} tok" if r.get("mcp_tool_count") is not None else "—"
        disk_str = f"{r['disk_mb']:.2f} MB" if isinstance(r.get("disk_mb"), (int, float)) else "—"
        lines.append(
            f"| **{r['tool']}** | {fmt_ms(r.get('index_cold_ms'))} | {fmt_ms(r.get('index_warm_ms'))} | {disk_str} | {fmt_ms(r.get('mcp_init_ms'))} | {tools_str} | {fmt_query(r.get('find', {}))} | {fmt_query(r.get('impact', {}))} | {fmt_query(r.get('slice', {}))} | {nc_str} |"
        )
    lines.append("")
    notes = [f"- **{r['tool']}:** {r['notes']}" for r in data["results"] if r.get("notes")]
    if notes:
        lines.append("## Notes")
        lines.extend(notes)
        lines.append("")
    return "\n".join(lines)


def cleanup_nifra() -> None:
    for d in [".leangraph", ".canopy", ".codegraph"]:
        p = NIFRA_DIR / d
        if p.exists():
            shutil.rmtree(p, ignore_errors=True)


def main() -> int:
    full_file_bytes = (NIFRA_DIR / TARGET_FILE).stat().st_size
    full_file_tokens = math.ceil(full_file_bytes / 4)

    results = []
    try:
        for fn in [bench_fcg, bench_leangraph, bench_canopy, bench_crg, bench_narsil, bench_cgc, bench_codegraph]:
            try:
                results.append(fn())
            except Exception as e:
                results.append({"tool": fn.__name__.replace("bench_", ""), "installed": True, "error": str(e)})
    finally:
        cleanup_nifra()

    payload = {
        "repo": str(NIFRA_DIR),
        "symbol": SYMBOL,
        "target_file": TARGET_FILE,
        "full_file_bytes": full_file_bytes,
        "full_file_tokens": full_file_tokens,
        "results": results,
    }
    OUT_JSON.write_text(json.dumps(payload, indent=2) + "\n")
    OUT_MD.write_text(render_markdown(payload))
    print(f"\nSaved {OUT_JSON} and {OUT_MD}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
