#!/usr/bin/env bash
set -euo pipefail

# All-out reproducible benchmark runner for fast-code-graph (`fcg`) vs latest competitors.
#
# Usage:
#   ./scripts/run_all_out_benchmark.sh
#   ./scripts/run_all_out_benchmark.sh --with-ai
#   ./scripts/run_all_out_benchmark.sh --skip-install --with-ai
#   ./scripts/run_all_out_benchmark.sh --repo /path/to/repo --symbol mySym --target-file src/file.ts

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
BENCH_TOOLS_DIR="/tmp/fcg-bench-tools"
BENCH_BIN_DIR="$BENCH_TOOLS_DIR/bin"

TARGET_REPO="$REPO_ROOT"
TARGET_SYMBOL="edit_batch"
TARGET_FILE="crates/fcg-core/src/edit/mod.rs"
RUNS=5
SKIP_INSTALL=0
WITH_AI=0
AI_MODEL="gpt-6-luna"
AI_EFFORT="medium"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --repo) TARGET_REPO="$2"; shift 2 ;;
    --symbol) TARGET_SYMBOL="$2"; shift 2 ;;
    --target-file) TARGET_FILE="$2"; shift 2 ;;
    --runs) RUNS="$2"; shift 2 ;;
    --skip-install) SKIP_INSTALL=1; shift ;;
    --with-ai) WITH_AI=1; shift ;;
    --model) AI_MODEL="$2"; shift 2 ;;
    --effort) AI_EFFORT="$2"; shift 2 ;;
    -h|--help)
      sed -n '3,11p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown flag: $1" >&2
      exit 1
      ;;
  esac
done

export PATH="$BENCH_BIN_DIR:$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/opt/homebrew/sbin:$PATH"
mkdir -p "$BENCH_BIN_DIR" "$REPO_ROOT/bench"

log() { printf "\n\033[1;36m==> %s\033[0m\n" "$*"; }
warn() { printf "\033[1;33m[warn] %s\033[0m\n" "$*" >&2; }

log "1/4 Building fcg release binary"
(cd "$REPO_ROOT" && cargo build --release)

if [[ "$SKIP_INSTALL" -eq 0 ]]; then
  log "2/4 Installing / upgrading competitors to latest releases"

  # 1. Serena (oraios/serena) via uv tool
  if command -v uv >/dev/null 2>&1; then
    echo "--- Updating serena (oraios/serena latest)..."
    if ! uv tool install --force --from "git+https://github.com/oraios/serena" serena-agent; then
      warn "git install of serena-agent failed; trying PyPI latest..."
      uv tool install --force serena-agent || warn "serena install failed"
    fi
  else
    warn "uv not found; skipping serena install/upgrade"
  fi

  # 2. code-review-graph (latest PyPI release)
  if command -v uv >/dev/null 2>&1; then
    echo "--- Updating code-review-graph (latest)..."
    uv tool install --force code-review-graph || warn "code-review-graph install failed"
  else
    warn "uv not found; skipping code-review-graph install/upgrade"
  fi

  # 3. narsil-mcp (latest release via cargo or brew)
  echo "--- Updating narsil-mcp (latest)..."
  if command -v brew >/dev/null 2>&1 && brew list --formula postrv/narsil/narsil-mcp >/dev/null 2>&1; then
    brew upgrade postrv/narsil/narsil-mcp || true
    ln -sf "$(brew --prefix)/bin/narsil-mcp" "$BENCH_BIN_DIR/narsil-mcp"
  elif command -v cargo >/dev/null 2>&1; then
    cargo install --locked --root "$BENCH_TOOLS_DIR" narsil-mcp || warn "narsil-mcp cargo install failed"
  else
    warn "neither brew nor cargo found; skipping narsil-mcp install/upgrade"
  fi

  # 4. leangraph (update if git checkout exists in /tmp/fcg-bench-tools/leangraph)
  if [[ -d "$BENCH_TOOLS_DIR/leangraph/.git" ]] && command -v cargo >/dev/null 2>&1; then
    echo "--- Updating leangraph from git..."
    (cd "$BENCH_TOOLS_DIR/leangraph" && git pull --ff-only || true)
    (cd "$BENCH_TOOLS_DIR/leangraph" && cargo build --release && cp target/release/leangraph "$BENCH_BIN_DIR/leangraph") || warn "leangraph rebuild failed"
  fi
else
  log "2/4 Skipping competitor install/upgrade (--skip-install)"
fi

log "Installed tool versions"
printf "  %-20s %s\n" "fcg:" "$("$REPO_ROOT/target/release/fcg" --version 2>&1 | head -n1 || echo missing)"
for tool in serena narsil-mcp code-review-graph leangraph codex; do
  if command -v "$tool" >/dev/null 2>&1; then
    ver="$("$tool" --version 2>&1 | head -n1 || echo installed)"
    printf "  %-20s %s (%s)\n" "$tool:" "$ver" "$(command -v "$tool")"
  else
    printf "  %-20s %s\n" "$tool:" "MISSING"
  fi
done

log "3/4 Running offline head-to-head benchmarks on $(basename "$TARGET_REPO") ($TARGET_FILE#$TARGET_SYMBOL)"

# A. Head-to-head MCP benchmark (fcg, leangraph, narsil, crg)
TOOLS="fcg"
command -v leangraph >/dev/null 2>&1 && TOOLS="$TOOLS,leangraph"
command -v narsil-mcp >/dev/null 2>&1 && TOOLS="$TOOLS,narsil"
command -v code-review-graph >/dev/null 2>&1 && TOOLS="$TOOLS,crg"

python3 "$REPO_ROOT/bench/head_to_head.py" \
  --repo "$TARGET_REPO" \
  --symbol "$TARGET_SYMBOL" \
  --target-file "$TARGET_FILE" \
  --tools "$TOOLS" \
  --out-json "$REPO_ROOT/bench/head_to_head_fresh.json" \
  --out-md "$REPO_ROOT/bench/HEAD_TO_HEAD_FRESH.md"

# B. Comprehensive fcg + auto-detected competitor benchmark (and optional Codex AI eval)
COMP_ARGS=(
  --repo "$TARGET_REPO"
  --target-file "$TARGET_FILE"
  --target-symbol "$TARGET_SYMBOL"
  --runs "$RUNS"
  --out-json "$REPO_ROOT/bench/comprehensive.json"
  --out-md "$REPO_ROOT/bench/COMPREHENSIVE.md"
)
if [[ "$WITH_AI" -eq 1 ]]; then
  COMP_ARGS+=(--ai-eval --model "$AI_MODEL" --effort "$AI_EFFORT")
fi
python3 "$REPO_ROOT/scripts/bench_comprehensive.py" "${COMP_ARGS[@]}"

# C. Dedicated Serena MCP head-to-head if installed
if command -v serena >/dev/null 2>&1; then
  log "Running dedicated Serena MCP head-to-head"
  python3 "$REPO_ROOT/scripts/bench_vs_serena.py" | tee "$REPO_ROOT/bench/SERENA_FRESH.txt"
else
  warn "serena not found on PATH; skipped scripts/bench_vs_serena.py"
fi

log "4/4 Complete! Results written to:"
echo "  - bench/HEAD_TO_HEAD_FRESH.md  (and .json)"
echo "  - bench/COMPREHENSIVE.md       (and .json)"
[[ -f "$REPO_ROOT/bench/SERENA_FRESH.txt" ]] && echo "  - bench/SERENA_FRESH.txt"
