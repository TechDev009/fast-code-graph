# Comprehensive fcg Benchmark Report

- **Timestamp (UTC)**: `2026-12-19T21:10:44Z`
- **Repository**: `/Users/a2/Desktop/apps/nifra`
- **Git commit**: `e77025995`
- **Target**: `packages/cli/src/mcp-tool-meta.ts#withToolMeta`

## 1. Engine Sync & CLI Analysis

| Metric | Value |
| :--- | ---: |
| Cold index | 4716.09 ms |
| Warm sync (median of 3) | 965.71 ms |
| Disk size (`.git/fcg`) | 100.27 MB |
| `fcg hotspots` | 87.36 ms / 199 tok |
| `fcg communities` | 49.22 ms / 1092 tok |
| `fcg dead` | 421.43 ms / 2015 tok |
| `fcg cycles` | 42.51 ms / 921 tok |

## 2. fcg MCP Stdio Performance (Warm Medians)

- **MCP init**: `4.88 ms`
- **Exposed tools**: `6` (`1198` est. schema tok/turn)

| Tool | Median Latency | Min Latency | Output Tokens |
| :--- | ---: | ---: | ---: |
| `fcg_find` | 0.05 ms | 0.04 ms | 33 tok |
| `fcg_impact` | 0.11 ms | 0.11 ms | 401 tok |
| `fcg_slice` | 3.73 ms | 3.22 ms | 24 tok |
| `fcg_outline` | 0.24 ms | 0.2 ms | 36 tok |
| `fcg_explore` | 4.93 ms | 4.22 ms | 2827 tok |

## 3. Competitor MCP Comparison

| Server | Init (ms) | Tools | Schema Tok | Status |
| :--- | ---: | ---: | ---: | :--- |
| **`fcg`** | 4.88 | 6 | 1198 | measured |

## 4. Codex AI Evaluation

Skipped: pass --ai-eval to run Codex AI benchmark

```bash
python3 scripts/bench_comprehensive.py --ai-eval --model gpt-6-luna --effort medium
```

