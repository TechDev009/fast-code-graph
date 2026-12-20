# Comprehensive fcg Benchmark Report

- **Timestamp (UTC)**: `2026-12-20T09:42:05Z`
- **Repository**: `/Users/a2/Desktop/apps/fast code graph`
- **Git commit**: `e92dad0`
- **Target**: `crates/fcg-core/src/edit/mod.rs#edit_batch`

## 1. Engine Sync & CLI Analysis

| Metric | Value |
| :--- | ---: |
| Cold index | 153.81 ms |
| Warm sync (median of 3) | 24.88 ms |
| Disk size (`.git/fcg`) | 7.04 MB |
| `fcg hotspots` | 41.71 ms / 165 tok |
| `fcg communities` | 11.17 ms / 221 tok |
| `fcg dead` | 28.85 ms / 138 tok |
| `fcg cycles` | 12.39 ms / 289 tok |

## 2. fcg MCP Stdio Performance (Warm Medians)

- **MCP init**: `3.79 ms`
- **Exposed tools**: `6` (`1198` est. schema tok/turn)

| Tool | Median Latency | Min Latency | Output Tokens |
| :--- | ---: | ---: | ---: |
| `fcg_find` | 0.16 ms | 0.1 ms | 43 tok |
| `fcg_impact` | 0.13 ms | 0.1 ms | 247 tok |
| `fcg_slice` | 1.62 ms | 1.57 ms | 24 tok |
| `fcg_outline` | 0.14 ms | 0.09 ms | 95 tok |
| `fcg_explore` | 1.9 ms | 1.55 ms | 602 tok |

## 3. Competitor MCP Comparison

| Server | Init (ms) | Tools | Schema Tok | Status |
| :--- | ---: | ---: | ---: | :--- |
| **`fcg`** | 3.79 | 6 | 1198 | measured |
| `serena` | 1321.87 | 29 | 9973 | measured |
| `narsil-mcp` | — | — | — | skipped (narsil-mcp not found on PATH) |
| `code-review-graph` | 1286.1 | 30 | 11314 | measured |

### Fresh Operation-Level Comparison: `fcg` vs `serena`

| Operation | `fcg` | `serena` | Speedup |
| :--- | ---: | ---: | ---: |
| `outline` | 0.14 ms / 95 tok | 4143.49 ms / 108 tok | 29,596.4x |
| `slice` | 1.62 ms / 24 tok | 2.69 ms / 316 tok | 1.7x |
| `impact` | 0.13 ms / 247 tok | 5851.8 ms / 310 tok | 45,013.8x |

## 4. Codex AI Evaluation

Skipped: pass --ai-eval to run Codex AI benchmark

```bash
python3 scripts/bench_comprehensive.py --ai-eval --model gpt-6-luna --effort medium
```

