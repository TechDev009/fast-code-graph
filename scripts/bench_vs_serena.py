#!/usr/bin/env python3
"""Head-to-head MCP stdio benchmark: fast-code-graph (`fcg`) vs Serena.

Measures:
  1. MCP initialize latency (ms)
  2. `tools/list` schema count and estimated token overhead (paid every turn)
  3. File symbol overview latency & tokens (`crates/fcg-core/src/edit.rs`)
  4. Symbol lookup + body latency & tokens (`edit_batch`)
  5. Callers / references latency & tokens (`edit_batch`)
"""

import contextlib
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
TARGET_FILE = "crates/fcg-core/src/edit/mod.rs"
TARGET_SYMBOL = "edit_batch"


def est_tokens(text: str) -> int:
    return (len(text) + 3) // 4


class McpClient:
    def __init__(self, cmd: list[str], cwd: Path, env: dict[str, str]):
        self.cmd = cmd
        self.t_spawn = time.perf_counter()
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

    def _recv_id(self, wanted_id: int, timeout_s: float = 60.0) -> dict:
        assert self.proc.stdout is not None
        deadline = time.perf_counter() + timeout_s
        while time.perf_counter() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                stderr = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"Server exited early ({' '.join(self.cmd)}): {stderr[:600]}")
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("id") == wanted_id:
                return msg
        raise TimeoutError(f"Timed out waiting for response id={wanted_id}")

    def request(self, method: str, params: dict | None = None, timeout_s: float = 60.0) -> tuple[dict, float]:
        self._id += 1
        rid = self._id
        t0 = time.perf_counter()
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
        resp = self._recv_id(rid, timeout_s=timeout_s)
        return resp, (time.perf_counter() - t0) * 1000.0

    def notify(self, method: str, params: dict | None = None) -> None:
        self._send({"jsonrpc": "2.0", "method": method, "params": params or {}})

    def close(self) -> None:
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            with contextlib.suppress(Exception):
                self.proc.kill()


def extract_text(resp: dict) -> str:
    result = resp.get("result", {})
    if isinstance(result, dict) and "content" in result:
        parts = []
        for item in result.get("content", []):
            if isinstance(item, dict) and "text" in item:
                parts.append(str(item["text"]))
        return "\n".join(parts)
    return json.dumps(result)


def bench_fcg(env: dict[str, str]) -> dict:
    bin_path = REPO / "target" / "release" / "fcg"
    if not bin_path.exists():
        return {"error": f"{bin_path} not built"}
    c = McpClient([str(bin_path), "mcp", str(REPO)], REPO, env)
    try:
        _, init_ms = c.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "bench", "version": "1.0"},
            },
        )
        c.notify("notifications/initialized")
        tools_resp, _ = c.request("tools/list")
        tools = tools_resp.get("result", {}).get("tools", [])
        schema_tok = est_tokens(json.dumps(tools))

        ov_resp, ov_ms = c.request(
            "tools/call",
            {"name": "fcg_slice", "arguments": {"spans": [f"outline:{TARGET_FILE}"]}},
        )
        ov_tok = est_tokens(extract_text(ov_resp))

        sym_resp, sym_ms = c.request(
            "tools/call",
            {"name": "fcg_slice", "arguments": {"spans": [f"{TARGET_FILE}#{TARGET_SYMBOL}"]}},
        )
        sym_tok = est_tokens(extract_text(sym_resp))

        ref_resp, ref_ms = c.request(
            "tools/call",
            {"name": "fcg_impact", "arguments": {"target": TARGET_SYMBOL}},
        )
        ref_tok = est_tokens(extract_text(ref_resp))

        return {
            "init_ms": round(init_ms, 2),
            "tool_count": len(tools),
            "schema_tok": schema_tok,
            "overview_ms": round(ov_ms, 2),
            "overview_tok": ov_tok,
            "symbol_ms": round(sym_ms, 2),
            "symbol_tok": sym_tok,
            "refs_ms": round(ref_ms, 2),
            "refs_tok": ref_tok,
        }
    finally:
        c.close()


def bench_serena(env: dict[str, str]) -> dict:
    serena_bin = shutil.which("serena")
    if not serena_bin:
        return {"error": "serena not found on PATH"}
    cmd = [serena_bin, "start-mcp-server", "--project", str(REPO)]
    c = McpClient(cmd, REPO, env)
    try:
        _, init_ms = c.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "bench", "version": "1.0"},
            },
            timeout_s=120.0,
        )
        c.notify("notifications/initialized")
        tools_resp, _ = c.request("tools/list", timeout_s=30.0)
        tools = tools_resp.get("result", {}).get("tools", [])
        tool_names = {t.get("name") for t in tools}
        schema_tok = est_tokens(json.dumps(tools))

        out: dict = {
            "init_ms": round(init_ms, 2),
            "tool_count": len(tools),
            "schema_tok": schema_tok,
        }

        if "get_symbols_overview" in tool_names:
            ov_resp, ov_ms = c.request(
                "tools/call",
                {"name": "get_symbols_overview", "arguments": {"relative_path": TARGET_FILE}},
                timeout_s=120.0,
            )
            out["overview_ms"] = round(ov_ms, 2)
            out["overview_tok"] = est_tokens(extract_text(ov_resp))

        if "find_symbol" in tool_names:
            sym_resp, sym_ms = c.request(
                "tools/call",
                {
                    "name": "find_symbol",
                    "arguments": {
                        "name_path_pattern": TARGET_SYMBOL,
                        "relative_path": TARGET_FILE,
                        "include_body": True,
                    },
                },
                timeout_s=120.0,
            )
            out["symbol_ms"] = round(sym_ms, 2)
            out["symbol_tok"] = est_tokens(extract_text(sym_resp))

        if "find_referencing_symbols" in tool_names:
            ref_resp, ref_ms = c.request(
                "tools/call",
                {
                    "name": "find_referencing_symbols",
                    "arguments": {
                        "name_path": TARGET_SYMBOL,
                        "relative_path": TARGET_FILE,
                    },
                },
                timeout_s=120.0,
            )
            out["refs_ms"] = round(ref_ms, 2)
            out["refs_tok"] = est_tokens(extract_text(ref_resp))

        return out
    finally:
        c.close()


def main() -> int:
    env = os.environ.copy()
    env["SERENA_USAGE_REPORTING"] = "false"
    print(f"Repo: {REPO}")
    print(f"Target: {TARGET_FILE}#{TARGET_SYMBOL}\n")

    print("Running fcg MCP benchmark...")
    fcg = bench_fcg(env)
    print("fcg:", json.dumps(fcg, indent=2))

    print("\nRunning Serena MCP benchmark (first Rust LSP startup can take ~20-60s)...")
    serena = bench_serena(env)
    print("serena:", json.dumps(serena, indent=2))

    if "error" not in fcg and "error" not in serena:
        print("\n=== HEAD-TO-HEAD SUMMARY ===")
        rows = [
            ("MCP init latency (ms)", "init_ms"),
            ("Exposed tool count", "tool_count"),
            ("Tool schema tokens/turn", "schema_tok"),
            ("File overview latency (ms)", "overview_ms"),
            ("File overview tokens", "overview_tok"),
            ("Symbol+body latency (ms)", "symbol_ms"),
            ("Symbol+body tokens", "symbol_tok"),
            ("Callers/refs latency (ms)", "refs_ms"),
            ("Callers/refs tokens", "refs_tok"),
        ]
        print(f"{'Metric':<28} {'fcg':>12} {'serena':>12}")
        print("-" * 54)
        for label, key in rows:
            fv = fcg.get(key, "n/a")
            sv = serena.get(key, "n/a")
            print(f"{label:<28} {str(fv):>12} {str(sv):>12}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
