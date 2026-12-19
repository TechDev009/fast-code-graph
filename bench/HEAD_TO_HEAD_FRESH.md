# Head-to-Head Benchmark on `fast code graph`

- **Target repository:** `/Users/a2/Desktop/apps/fast code graph` (4375 tokens in full `crates/fcg-core/src/edit/mod.rs`)
- **Target symbol:** `edit_batch`
- **Query latency:** Median of 5 warm MCP `tools/call` round-trips; token counts use `ceil(utf8_bytes / 4)`.

| Tool | Cold Index | Warm Re-index | Disk Size | MCP Init | Tools / Schema Tok | Find (`edit_batch`) | Callers / Impact | Slice (`edit_batch`) | Explore | Non-Code (`.toml/.json/.md/.yml`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **fcg** | 159.36 ms | 14.22 ms | 4.43 MB | 6.20 ms | 6 / 1118 tok | 0.11 ms / 43 tok | 0.09 ms / 124 tok | 1.25 ms / 24 tok | 1.53 ms / 614 tok | 4/4 |
| **leangraph** | 205.89 ms | 30.69 ms | 3.66 MB | 4.66 ms | 2 / 285 tok | 0.51 ms / 5986 tok | 0.10 ms / 1426 tok | 0.10 ms / 1426 tok | — | 0/4 |
| **narsil-mcp** | 601.12 ms | 13.84 ms | 1.58 MB | 13.84 ms | 65 / 7282 tok | — | 0.18 ms / 112 tok | — | — | 3/4 |
| **code-review-graph** | — | 4586.21 ms | 0.00 MB | 510.50 ms | 30 / 10833 tok | 21.50 ms / 392 tok | 20.79 ms / 800 tok | 99.69 ms / 139 tok | — | 1/4 |

## Notes
- **fcg:** Includes unified fcg_explore + session slice dedup
- **leangraph:** leangraph_node combines source + callers/callees
- **narsil-mcp:** Indexes on MCP startup with --persist --call-graph
- **code-review-graph:** Pre-existing .code-review-graph/graph.db preserved
