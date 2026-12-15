#!/usr/bin/env python3
"""Reproducible large-repo scaling benchmark for fast-code-graph (fcg).

Generates realistic polyglot monorepos (default: 10,000 and 50,000 files) in /tmp,
measures cold indexing, throughput, peak RSS, on-disk index size, warm no-op sync,
1-file and 100-file incremental updates, and query latencies (find, impact, explore,
trace, affected), then cleans up all temporary repositories and writes:
  - bench/scale_bench.json
  - bench/SCALE_BENCHMARK.md
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


def parse_peak_rss_mb(stderr_text: str) -> float | None:
    """Parse peak resident set size from `/usr/bin/time -l` (macOS) or `-v` (Linux)."""
    # macOS `/usr/bin/time -l`: "   123456789  maximum resident set size" (bytes)
    m = re.search(r"(\d+)\s+maximum resident set size", stderr_text)
    if m:
        return round(int(m.group(1)) / (1024 * 1024), 2)
    # Linux `/usr/bin/time -v`: "Maximum resident set size (kbytes): 123456"
    m = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", stderr_text)
    if m:
        return round(int(m.group(1)) / 1024.0, 2)
    return None


def run_timed(cmd: list[str], cwd: Path) -> tuple[float, float | None, str, str]:
    """Run a command wrapped in `/usr/bin/time` and return (elapsed_s, peak_rss_mb, stdout, stderr)."""
    time_bin = "/usr/bin/time"
    if os.path.exists(time_bin):
        flag = "-l" if sys.platform == "darwin" else "-v"
        full_cmd = [time_bin, flag, *cmd]
    else:
        full_cmd = cmd

    t0 = time.perf_counter()
    proc = subprocess.run(
        full_cmd,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        check=False,
    )
    elapsed_s = time.perf_counter() - t0
    if proc.returncode != 0:
        raise RuntimeError(
            f"Command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    peak_rss_mb = parse_peak_rss_mb(proc.stderr)
    return elapsed_s, peak_rss_mb, proc.stdout, proc.stderr


def dir_size_mb(path: Path) -> float:
    total = 0
    if not path.exists():
        return 0.0
    for root, _, files in os.walk(path):
        for f in files:
            try:
                total += (Path(root) / f).stat().st_size
            except OSError:
                pass
    return round(total / (1024 * 1024), 2)


def generate_synthetic_repo(root: Path, total_files: int) -> list[Path]:
    """Create a realistic polyglot monorepo with `total_files` source/config/test files.

    Returns a list of mutable TS files for incremental edit benchmarks.
    """
    # 1. Seed a known cross-boundary chain for deterministic query benchmarks
    core_dir = root / "packages" / "core"
    core_dir.mkdir(parents=True, exist_ok=True)
    (core_dir / "ledger.ts").write_text(
        """export interface LedgerEntry {
  id: string;
  amountCents: number;
}

export function commitScaleLedger(orderId: string, amountCents: number): LedgerEntry {
  return { id: orderId, amountCents };
}
""",
        encoding="utf-8",
    )
    (core_dir / "service.ts").write_text(
        """import { commitScaleLedger } from "./ledger";

export function processScaleOrder(orderId: string, amountCents: number) {
  return commitScaleLedger(orderId, amountCents);
}

export function registerScaleRoutes(app: any) {
  app.post("/api/scale/process", processScaleOrder);
}
""",
        encoding="utf-8",
    )
    (core_dir / "ui.tsx").write_text(
        """export function handleScaleSubmit(orderId: string) {
  return fetch("/api/scale/process", { method: "POST", body: orderId });
}

export function ScaleEntryButton() {
  return handleScaleSubmit("ord_scale_1");
}
""",
        encoding="utf-8",
    )
    (core_dir / "ledger.test.ts").write_text(
        """import { commitScaleLedger } from "./ledger";

export function testCommitScaleLedger() {
  return commitScaleLedger("ord_1", 500);
}
""",
        encoding="utf-8",
    )
    (core_dir / "service.test.ts").write_text(
        """import { processScaleOrder } from "./service";

export function testProcessScaleOrder() {
  return processScaleOrder("ord_2", 750);
}
""",
        encoding="utf-8",
    )

    created = 5
    remaining = max(0, total_files - created)
    # Organize into 20 files per package directory so filesystem lookups stay realistic
    files_per_pkg = 20
    num_pkgs = (remaining + files_per_pkg - 1) // files_per_pkg
    mutable_ts_files: list[Path] = []

    idx = 0
    for pkg_i in range(num_pkgs):
        pkg_dir = root / "packages" / f"pkg_{pkg_i:04d}"
        pkg_dir.mkdir(parents=True, exist_ok=True)

        for local_i in range(files_per_pkg):
            if idx >= remaining:
                break
            mod = idx % 20
            if mod < 9:
                # TypeScript module (45%)
                fpath = pkg_dir / f"mod_{idx:05d}.ts"
                prev_import = (
                    f'import {{ compute_{idx - 1:05d} }} from "./mod_{idx - 1:05d}";\n'
                    if local_i > 0 and ((idx - 1) % 20) < 9
                    else ""
                )
                prev_call = (
                    f"  const prev = compute_{idx - 1:05d}(input);\n"
                    if prev_import
                    else "  const prev = input;\n"
                )
                fpath.write_text(
                    f"""{prev_import}export interface Payload_{idx:05d} {{
  id: string;
  value: number;
}}

export class Service_{idx:05d} {{
  handle(p: Payload_{idx:05d}): number {{
    return compute_{idx:05d}(p.value);
  }}
}}

export function compute_{idx:05d}(input: number): number {{
{prev_call}  return prev + {idx % 97};
}}
""",
                    encoding="utf-8",
                )
                if len(mutable_ts_files) < 150:
                    mutable_ts_files.append(fpath)
            elif mod < 13:
                # Rust module (20%)
                fpath = pkg_dir / f"rs_{idx:05d}.rs"
                fpath.write_text(
                    f"""pub struct Worker{idx:05d} {{
    pub weight: u64,
}}

impl Worker{idx:05d} {{
    pub fn run(&self, seed: u64) -> u64 {{
        helper_{idx:05d}(seed + self.weight)
    }}
}}

pub fn helper_{idx:05d}(v: u64) -> u64 {{
    v.wrapping_mul(31).wrapping_add({idx % 101})
}}
""",
                    encoding="utf-8",
                )
            elif mod < 16:
                # Python module (15%)
                fpath = pkg_dir / f"py_{idx:05d}.py"
                fpath.write_text(
                    f"""class Processor{idx:05d}:
    def transform(self, value: int) -> int:
        return normalize_{idx:05d}(value)


def normalize_{idx:05d}(value: int) -> int:
    return (value * 3) + {idx % 53}
""",
                    encoding="utf-8",
                )
            elif mod < 18:
                # Go module (10%)
                fpath = pkg_dir / f"go_{idx:05d}.go"
                fpath.write_text(
                    f"""package pkg{pkg_i:04d}

type Runner{idx:05d} struct {{
	Limit int
}}

func (r *Runner{idx:05d}) Execute(n int) int {{
	return Eval{idx:05d}(n + r.Limit)
}}

func Eval{idx:05d}(n int) int {{
	return n + {idx % 41}
}}
""",
                    encoding="utf-8",
                )
            elif mod == 18:
                # Test file (5%)
                target = idx - 10
                fpath = pkg_dir / f"mod_{idx:05d}.test.ts"
                if local_i >= 10 and target >= 0 and (target % 20) < 9:
                    fpath.write_text(
                        f"""import {{ compute_{target:05d} }} from "./mod_{target:05d}";

export function testMod_{idx:05d}() {{
  return compute_{target:05d}(42);
}}
""",
                        encoding="utf-8",
                    )
                else:
                    fpath.write_text(
                        f"""export function testStandalone_{idx:05d}() {{
  return {idx};
}}
""",
                        encoding="utf-8",
                    )
            else:
                # Config file (5%)
                fpath = pkg_dir / f"config_{idx:05d}.json"
                fpath.write_text(
                    json.dumps(
                        {
                            "package": f"pkg_{pkg_i:04d}",
                            "retries": (idx % 5) + 1,
                            "timeout_ms": 1000 + (idx % 500),
                        },
                        indent=2,
                    )
                    + "\n",
                    encoding="utf-8",
                )
            idx += 1

    return mutable_ts_files


def parse_status_counts(status_out: str) -> dict[str, int]:
    counts: dict[str, int] = {}
    for key in ("files", "symbols", "edges", "trigrams", "cached_blobs"):
        m = re.search(rf"{key}\s*[:=]\s*(\d+)", status_out)
        if m:
            counts[key] = int(m.group(1))
    return counts


def benchmark_size(fcg_bin: Path, size: int, query_runs: int) -> dict[str, Any]:
    tmp_dir = Path(tempfile.mkdtemp(prefix=f"fcg-scale-bench-{size}-"))
    try:
        t_gen = time.perf_counter()
        mutable_ts = generate_synthetic_repo(tmp_dir, size)
        gen_s = round(time.perf_counter() - t_gen, 2)
        print(f"[{size:,} files] Generated synthetic repo in {gen_s}s at {tmp_dir}", flush=True)

        # 1. Cold index
        cold_s, cold_rss_mb, cold_out, _ = run_timed([str(fcg_bin), "index"], tmp_dir)
        disk_mb = dir_size_mb(tmp_dir / ".fcg")
        _, _, status_out, _ = run_timed([str(fcg_bin), "status"], tmp_dir)
        stats = parse_status_counts(cold_out + "\n" + status_out)
        files_indexed = stats.get("files", size)
        throughput = round(files_indexed / cold_s, 1) if cold_s > 0 else 0.0
        print(
            f"[{size:,} files] Cold index: {cold_s:.2f}s ({throughput:,.1f} files/s), "
            f"Peak RSS: {cold_rss_mb} MB, Disk: {disk_mb} MB, Stats: {stats}",
            flush=True,
        )

        # 2. Warm no-op sync
        noop_s, noop_rss_mb, _, _ = run_timed([str(fcg_bin), "index"], tmp_dir)

        # 3. Single-file incremental edit
        target_one = mutable_ts[0]
        target_one.write_text(
            target_one.read_text(encoding="utf-8") + "\nexport function incrementalOne() { return 1; }\n",
            encoding="utf-8",
        )
        inc1_s, inc1_rss_mb, _, _ = run_timed([str(fcg_bin), "index"], tmp_dir)

        # 4. 100-file bulk incremental edit
        bulk_targets = mutable_ts[1:101]
        for i, p in enumerate(bulk_targets):
            p.write_text(
                p.read_text(encoding="utf-8") + f"\nexport function bulkEdit_{i}() {{ return {i}; }}\n",
                encoding="utf-8",
            )
        inc100_s, inc100_rss_mb, _, _ = run_timed([str(fcg_bin), "index"], tmp_dir)

        print(
            f"[{size:,} files] Warm no-op: {noop_s*1000:.1f} ms | "
            f"1-file edit: {inc1_s*1000:.1f} ms | 100-file edit: {inc100_s*1000:.1f} ms",
            flush=True,
        )

        # 5. CLI query latency benchmarks (median of `query_runs` warm runs)
        queries = {
            "find": [str(fcg_bin), "find", "processScaleOrder"],
            "impact": [str(fcg_bin), "impact", "commitScaleLedger", "--direction", "callers", "--hops", "4"],
            "explore": [str(fcg_bin), "explore", "How does scale order processing commit to the ledger?"],
            "trace": [str(fcg_bin), "trace", "ScaleEntryButton", "commitScaleLedger"],
            "affected": [str(fcg_bin), "affected", "packages/core/ledger.ts"],
        }
        query_results: dict[str, Any] = {}
        for name, cmd in queries.items():
            times_ms: list[float] = []
            rss_vals: list[float] = []
            sample_out = ""
            for _ in range(query_runs):
                q_s, q_rss, q_out, _ = run_timed(cmd, tmp_dir)
                times_ms.append(round(q_s * 1000.0, 2))
                if q_rss is not None:
                    rss_vals.append(q_rss)
                sample_out = q_out
            query_results[name] = {
                "median_ms": round(statistics.median(times_ms), 2),
                "min_ms": min(times_ms),
                "max_ms": max(times_ms),
                "peak_rss_mb": round(statistics.median(rss_vals), 2) if rss_vals else None,
                "output_chars": len(sample_out),
            }
            print(
                f"[{size:,} files] Query `{name}`: median {query_results[name]['median_ms']:.2f} ms "
                f"(RSS {query_results[name]['peak_rss_mb']} MB, {len(sample_out)} chars)",
                flush=True,
            )

        return {
            "target_files": size,
            "files_indexed": files_indexed,
            "symbols": stats.get("symbols"),
            "edges": stats.get("edges"),
            "trigrams": stats.get("trigrams"),
            "cold_index_s": round(cold_s, 3),
            "throughput_files_per_s": throughput,
            "cold_peak_rss_mb": cold_rss_mb,
            "disk_size_mb": disk_mb,
            "warm_noop_ms": round(noop_s * 1000.0, 2),
            "warm_noop_rss_mb": noop_rss_mb,
            "incremental_1_file_ms": round(inc1_s * 1000.0, 2),
            "incremental_1_file_rss_mb": inc1_rss_mb,
            "incremental_100_files_ms": round(inc100_s * 1000.0, 2),
            "incremental_100_files_rss_mb": inc100_rss_mb,
            "queries": query_results,
            "status_raw": status_out.strip(),
            "cold_index_raw": cold_out.strip(),
        }
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


def get_system_info(fcg_bin: Path) -> dict[str, Any]:
    fcg_ver = subprocess.check_output([str(fcg_bin), "--version"], text=True).strip()
    cpu_brand = platform.processor() or platform.machine()
    if sys.platform == "darwin":
        try:
            cpu_brand = subprocess.check_output(
                ["sysctl", "-n", "machdep.cpu.brand_string"], text=True
            ).strip()
        except Exception:
            pass
    return {
        "fcg_version": fcg_ver,
        "os": f"{platform.system()} {platform.release()}",
        "arch": platform.machine(),
        "cpu": cpu_brand,
        "cpu_count": os.cpu_count(),
        "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }


def write_markdown(report: dict[str, Any], out_path: Path) -> None:
    sysinfo = report["system"]
    runs = report["runs"]
    lines = [
        "# Large-Repo Scaling Benchmark (`fcg`)",
        "",
        f"- **Version**: `{sysinfo['fcg_version']}`",
        f"- **Hardware / OS**: {sysinfo['cpu']} ({sysinfo['cpu_count']} cores), {sysinfo['os']} ({sysinfo['arch']})",
        f"- **Measured**: {sysinfo['timestamp_utc']}",
        "- **Workload**: Synthetic polyglot monorepo (45% TypeScript/TSX, 20% Rust, 15% Python, 10% Go, 5% tests, 5% JSON config) with cross-file imports, classes, HTTP routes, and test chains.",
        "- **Measurement**: Wall-clock time (`time.perf_counter`) and peak RSS (`/usr/bin/time -l` on macOS). Query timings are cold-process CLI medians over 5 runs (includes process startup + zero-copy `mmap` open).",
        "",
        "## Indexing & Memory Scaling",
        "",
        "| Repo Size | Indexed Files | Symbols | Edges | Cold Index | Throughput | Peak RSS | On-Disk `.fcg` | Warm No-Op | 1-File Edit | 100-File Edit |",
        "|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for r in runs:
        lines.append(
            f"| {r['target_files']:,} | {r['files_indexed']:,} | {r.get('symbols') or '—'} | "
            f"{r.get('edges') or '—'} | {r['cold_index_s']:.2f} s | {r['throughput_files_per_s']:,.0f} files/s | "
            f"{r['cold_peak_rss_mb']:.1f} MB | {r['disk_size_mb']:.2f} MB | "
            f"{r['warm_noop_ms']:.1f} ms | {r['incremental_1_file_ms']:.1f} ms | {r['incremental_100_files_ms']:.1f} ms |"
        )

    lines.extend(
        [
            "",
            "## CLI Query Latency Scaling (Median of 5 Runs, Process Spawn + `mmap`)",
            "",
            "| Repo Size | `fcg find` | `fcg impact` | `fcg explore` | `fcg trace` | `fcg affected` |",
            "|---:|---:|---:|---:|---:|---:|",
        ]
    )
    for r in runs:
        q = r["queries"]
        lines.append(
            f"| {r['target_files']:,} | {q['find']['median_ms']:.2f} ms ({q['find']['peak_rss_mb']:.1f} MB) | "
            f"{q['impact']['median_ms']:.2f} ms ({q['impact']['peak_rss_mb']:.1f} MB) | "
            f"{q['explore']['median_ms']:.2f} ms ({q['explore']['peak_rss_mb']:.1f} MB) | "
            f"{q['trace']['median_ms']:.2f} ms ({q['trace']['peak_rss_mb']:.1f} MB) | "
            f"{q['affected']['median_ms']:.2f} ms ({q['affected']['peak_rss_mb']:.1f} MB) |"
        )

    lines.extend(
        [
            "",
            "## Reproducing",
            "",
            "```bash",
            "cargo build --release",
            "python3 bench/scale_bench.py --sizes 10000,50000",
            "```",
            "",
        ]
    )
    out_path.write_text("\n".join(lines), encoding="utf-8")


def main() -> None:
    parser = argparse.ArgumentParser(description="Run large-repo scaling benchmarks for fcg.")
    parser.add_argument("--fcg", default="./target/release/fcg", help="Path to fcg binary")
    parser.add_argument("--sizes", default="10000,50000", help="Comma-separated repo file counts")
    parser.add_argument("--query-runs", type=int, default=5, help="Warm CLI runs per query")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    fcg_bin = (repo_root / args.fcg).resolve() if not Path(args.fcg).is_absolute() else Path(args.fcg)
    if not fcg_bin.exists():
        raise FileNotFoundError(f"fcg binary not found at {fcg_bin}. Run `cargo build --release` first.")

    sizes = [int(s.strip()) for s in args.sizes.split(",") if s.strip()]
    sysinfo = get_system_info(fcg_bin)
    runs = [benchmark_size(fcg_bin, size, args.query_runs) for size in sizes]

    report = {"system": sysinfo, "runs": runs}
    json_out = repo_root / "bench" / "scale_bench.json"
    md_out = repo_root / "bench" / "SCALE_BENCHMARK.md"
    json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    write_markdown(report, md_out)
    print(f"Wrote {json_out} and {md_out}", flush=True)


if __name__ == "__main__":
    main()
