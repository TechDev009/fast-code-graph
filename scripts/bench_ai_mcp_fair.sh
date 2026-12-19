#!/usr/bin/env bash
set -euo pipefail

# Fair, isolated MCP-to-MCP AI benchmark runner using Codex CLI.
# Each contender runs in a throwaway CODEX_HOME containing only ~/.codex/auth.json
# and that single MCP server (with default_tools_approval_mode = "approve"), so
# no unrelated user MCP servers leak into context or token counts.
#
# Usage:
#   ./scripts/bench_ai_mcp_fair.sh
#   ./scripts/bench_ai_mcp_fair.sh --only baseline,fcg,serena
#   ./scripts/bench_ai_mcp_fair.sh --model gpt-6-luna --effort medium

export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/opt/homebrew/sbin:$PATH"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FCG_BIN="$REPO_ROOT/target/release/fcg"
TASKS_FILE="$REPO_ROOT/bench/tasks_fcg.json"
OUT_DIR="$REPO_ROOT/bench/ai_mcp_fair"
OUT_JSON="$REPO_ROOT/bench/ai_mcp_fair.json"
OUT_MD="$REPO_ROOT/bench/AI_MCP_FAIR.md"

MODEL="gpt-6-luna"
EFFORT="medium"
ONLY=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --model) MODEL="$2"; shift 2 ;;
    --effort) EFFORT="$2"; shift 2 ;;
    --only) ONLY="$2"; shift 2 ;;
    -h|--help)
      sed -n '3,12p' "${BASH_SOURCE[0]}"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if ! command -v codex >/dev/null 2>&1; then
  echo "Error: codex CLI not found on PATH." >&2
  exit 1
fi

if [[ ! -f "$HOME/.codex/auth.json" ]]; then
  echo "Error: $HOME/.codex/auth.json not found. Run 'codex login' first." >&2
  exit 1
fi

if [[ ! -x "$FCG_BIN" ]]; then
  echo "Release binary missing; building fcg..."
  (cd "$REPO_ROOT" && cargo build --release --offline)
fi

if [[ ! -f "$TASKS_FILE" ]]; then
  echo "Error: $TASKS_FILE not found." >&2
  exit 1
fi

mkdir -p "$OUT_DIR"

should_run() {
  local name="$1"
  if [[ -z "$ONLY" ]]; then
    return 0
  fi
  [[ ",$ONLY," == *",$name,"* ]]
}

write_config() {
  local name="$1"
  local cfg="$2"
  : > "$cfg"

  case "$name" in
    baseline)
      # No MCP servers configured
      ;;
    fcg)
      cat > "$cfg" <<EOF
[mcp_servers.fcg]
command = "$FCG_BIN"
args = ["mcp", "$REPO_ROOT"]
default_tools_approval_mode = "approve"
EOF
      ;;
    serena)
      local serena_bin
      serena_bin="$(command -v serena || true)"
      if [[ -z "$serena_bin" ]]; then
        return 1
      fi
      cat > "$cfg" <<EOF
[mcp_servers.serena]
command = "$serena_bin"
args = ["start-mcp-server", "--project", "$REPO_ROOT"]
default_tools_approval_mode = "approve"

[mcp_servers.serena.env]
SERENA_USAGE_REPORTING = "false"
EOF
      ;;
    narsil-mcp)
      local narsil_bin
      narsil_bin="$(command -v narsil-mcp || true)"
      if [[ -z "$narsil_bin" ]]; then
        return 1
      fi
      cat > "$cfg" <<EOF
[mcp_servers.narsil]
command = "$narsil_bin"
default_tools_approval_mode = "approve"
EOF
      ;;
    code-review-graph)
      local crg_bin
      crg_bin="$(command -v code-review-graph || true)"
      if [[ -z "$crg_bin" ]]; then
        return 1
      fi
      cat > "$cfg" <<EOF
[mcp_servers.code_review_graph]
command = "$crg_bin"
args = ["serve"]
default_tools_approval_mode = "approve"
EOF
      ;;
    *)
      echo "Unknown contender: $name" >&2
      return 1
      ;;
  esac
  return 0
}

prompt_for() {
  local name="$1"
  if [[ "$name" == "baseline" ]]; then
    echo "Read-only benchmark evaluation on $REPO_ROOT. Do not modify any files. Read $TASKS_FILE and complete all 12 tasks concisely with exact file:line citations. End with a short summary count of completed and cited tasks."
  else
    echo "Read-only benchmark evaluation on $REPO_ROOT. Do not modify any files. Read $TASKS_FILE and complete all 12 tasks concisely with exact file:line citations. Prefer the connected '$name' MCP server tools for repository lookups rather than shell grep/python reads. End with a short summary count of completed and cited tasks."
  fi
}

run_one() {
  local name="$1"
  if ! should_run "$name"; then
    return 0
  fi

  local tmp_home
  tmp_home="$(mktemp -d)"
  trap 'rm -rf "$tmp_home"' RETURN
  cp "$HOME/.codex/auth.json" "$tmp_home/auth.json"

  if ! write_config "$name" "$tmp_home/config.toml"; then
    echo "==> Skipping $name (binary not found on PATH)"
    return 0
  fi

  local log_file="$OUT_DIR/${name}.jsonl"
  local err_file="$OUT_DIR/${name}.stderr.log"
  local prompt
  prompt="$(prompt_for "$name")"

  echo "==> Running $name ($MODEL, effort=$EFFORT)..."
  local t0 t1 rc=0
  t0="$(python3 -c 'import time; print(time.perf_counter())')"
  CODEX_HOME="$tmp_home" codex exec \
    --dangerously-bypass-approvals-and-sandbox \
    --model "$MODEL" \
    -c "model_reasoning_effort=\"$EFFORT\"" \
    --json \
    "$prompt" \
    > "$log_file" 2> "$err_file" || rc=$?
  t1="$(python3 -c 'import time; print(time.perf_counter())')"

  local elapsed_ms
  elapsed_ms="$(python3 -c "print(round(($t1 - $t0) * 1000.0, 2))")"
  echo "    done: exit=$rc elapsed=${elapsed_ms}ms log=$log_file"
  printf '%s\t%s\t%s\n' "$name" "$rc" "$elapsed_ms" >> "$OUT_DIR/meta.tsv"
}

: > "$OUT_DIR/meta.tsv"

for contender in baseline fcg serena narsil-mcp code-review-graph; do
  run_one "$contender"
done

python3 - "$REPO_ROOT" "$MODEL" "$EFFORT" "$OUT_DIR" "$OUT_JSON" "$OUT_MD" <<'PY'
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

repo_root, model, effort, out_dir, out_json, out_md = sys.argv[1:]
out_dir = Path(out_dir)

meta = {}
meta_path = out_dir / "meta.tsv"
if meta_path.exists():
    for line in meta_path.read_text().splitlines():
        parts = line.split("\t")
        if len(parts) == 3:
            meta[parts[0]] = {"exit_code": int(parts[1]), "elapsed_ms": float(parts[2])}

rows = []
for name, info in meta.items():
    log_path = out_dir / f"{name}.jsonl"
    usage = {}
    mcp_calls = 0
    cmd_calls = 0
    thread_id = ""
    if log_path.exists():
        for raw in log_path.read_text(errors="replace").splitlines():
            raw = raw.strip()
            if not raw.startswith("{"):
                continue
            try:
                ev = json.loads(raw)
            except json.JSONDecodeError:
                continue
            t = ev.get("type")
            if t == "thread.started":
                thread_id = ev.get("thread_id", "")
            elif t == "item.completed":
                item = ev.get("item", {})
                it = item.get("type")
                if it == "mcp_tool_call":
                    mcp_calls += 1
                elif it == "command_execution":
                    cmd_calls += 1
            elif t == "turn.completed":
                usage = ev.get("usage", {}) or {}
    inp = int(usage.get("input_tokens", 0))
    cached = int(usage.get("cached_input_tokens", 0))
    outp = int(usage.get("output_tokens", 0))
    reas = int(usage.get("reasoning_output_tokens", 0))
    rows.append({
        "name": name,
        "exit_code": info["exit_code"],
        "elapsed_ms": info["elapsed_ms"],
        "thread_id": thread_id,
        "input_tokens": inp,
        "cached_input_tokens": cached,
        "uncached_input_tokens": max(0, inp - cached),
        "output_tokens": outp,
        "reasoning_output_tokens": reas,
        "mcp_calls": mcp_calls,
        "cmd_calls": cmd_calls,
    })

payload = {
    "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "repo": repo_root,
    "model": model,
    "effort": effort,
    "results": rows,
}
Path(out_json).write_text(json.dumps(payload, indent=2) + "\n")

lines = [
    "# Fair Isolated MCP-to-MCP AI Benchmark",
    "",
    f"- **Timestamp (UTC)**: `{payload['timestamp_utc']}`",
    f"- **Repository**: `{repo_root}`",
    f"- **Model**: `{model}` (`effort={effort}`)",
    "- **Isolation**: Throwaway `CODEX_HOME` per contender (only `auth.json` + 1 MCP server with `default_tools_approval_mode = \"approve\"`)",
    "",
    "| Contender | Exit | Elapsed (s) | Input Tok | Cached Tok | Uncached Tok | Output Tok | Reasoning Tok | MCP Calls | Shell Calls |",
    "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
]
for r in rows:
    lines.append(
        f"| `{r['name']}` | {r['exit_code']} | {r['elapsed_ms']/1000:.1f} | "
        f"{r['input_tokens']:,} | {r['cached_input_tokens']:,} | {r['uncached_input_tokens']:,} | "
        f"{r['output_tokens']:,} | {r['reasoning_output_tokens']:,} | "
        f"{r['mcp_calls']} | {r['cmd_calls']} |"
    )
lines.append("")
md = "\n".join(lines) + "\n"
Path(out_md).write_text(md)
print("\n" + md)
print(f"Wrote {out_json} and {out_md}")
PY
