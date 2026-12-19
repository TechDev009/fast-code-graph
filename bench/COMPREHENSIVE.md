# Comprehensive fcg Benchmark Report

- **Timestamp (UTC)**: `2026-12-19T19:26:40Z`
- **Repository**: `/Users/a2/Desktop/apps/fast code graph`
- **Git commit**: `3ed5700`
- **Target**: `crates/fcg-core/src/edit/mod.rs#edit_batch`

## 1. Engine Sync & CLI Analysis

| Metric | Value |
| :--- | ---: |
| Cold index | 127.19 ms |
| Warm sync (median of 3) | 14.01 ms |
| Disk size (`.git/fcg`) | 6.42 MB |
| `fcg hotspots` | 120.63 ms / 165 tok |
| `fcg communities` | 44.11 ms / 221 tok |
| `fcg dead` | 26.43 ms / 157 tok |
| `fcg cycles` | 10.87 ms / 281 tok |

## 2. fcg MCP Stdio Performance (Warm Medians)

- **MCP init**: `3.76 ms`
- **Exposed tools**: `6` (`1198` est. schema tok/turn)

| Tool | Median Latency | Min Latency | Output Tokens |
| :--- | ---: | ---: | ---: |
| `fcg_find` | 0.11 ms | 0.07 ms | 43 tok |
| `fcg_impact` | 0.05 ms | 0.04 ms | 124 tok |
| `fcg_slice` | 1.06 ms | 0.87 ms | 24 tok |
| `fcg_outline` | 0.06 ms | 0.05 ms | 107 tok |
| `fcg_explore` | 1.22 ms | 1.0 ms | 509 tok |

## 3. Competitor MCP Comparison

| Server | Init (ms) | Tools | Schema Tok | Status |
| :--- | ---: | ---: | ---: | :--- |
| **`fcg`** | 3.76 | 6 | 1198 | measured |
| `serena` | 1963.5 | 29 | 9973 | measured |
| `narsil-mcp` | 78.06 | 59 | 6951 | measured |
| `code-review-graph` | 535.91 | 30 | 11314 | measured |

### Fresh Operation-Level Comparison: `fcg` vs `serena`

| Operation | `fcg` | `serena` | Speedup |
| :--- | ---: | ---: | ---: |
| `outline` | 0.06 ms / 107 tok | 9049.82 ms / 118 tok | 150,830.3x |
| `slice` | 1.06 ms / 24 tok | 4.01 ms / 1061 tok | 3.8x |
| `impact` | 0.05 ms / 124 tok | 5701.39 ms / 250 tok | 114,027.8x |

## 4. Fair Isolated MCP-to-MCP AI Evaluation (`gpt-6-luna`, `effort=medium`)

- **Timestamp (UTC)**: `2026-12-19T20:26:51Z`
- **Isolation**: Throwaway `CODEX_HOME` per contender (only `auth.json` + 1 MCP server with `default_tools_approval_mode = "approve"`)
- **Runner**: `./scripts/bench_ai_mcp_fair.sh` (raw: [`bench/AI_MCP_FAIR.md`](AI_MCP_FAIR.md))

| Contender | Exit | Elapsed (s) | Input Tok | Cached Tok | Uncached Tok | Output Tok | Reasoning Tok | MCP Calls | Shell Calls |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `baseline` | 0 | 40.7 | 117,048 | 82,817 | 34,231 | 1,817 | 29 | 0 | 3 |
| `fcg` | 0 | 45.0 | 202,996 | 158,575 | 44,421 | 1,961 | 150 | 14 | 1 |
| `serena` | 0 | 44.9 | 218,985 | 168,907 | 50,078 | 1,906 | 350 | 22 | 0 |
| `code-review-graph` | 0 | 46.0 | 353,781 | 299,654 | 54,127 | 1,727 | 354 | 13 | 1 |

