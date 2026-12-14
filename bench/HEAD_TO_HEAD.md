# Head-to-Head Benchmark on Nifra (4,690-file polyglot monorepo)

- **Target repository:** `/Users/a2/Desktop/apps/nifra` (2569 tokens in full `packages/cli/src/mcp-tool-meta.ts`)
- **Target symbol:** `withToolMeta`
- **Query latency:** Median of 5 warm MCP `tools/call` round-trips; token counts use `ceil(utf8_bytes / 4)`.

| Tool | Cold Index | Warm Re-index | Disk Size | MCP Init | Tools / Schema Tok | Find (`withToolMeta`) | Callers / Impact | Slice (`withToolMeta`) | Non-Code (`.toml/.json/.md/.yml`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **fcg** | 2165.82 ms | 127.88 ms | 59.93 MB | 3.52 ms | 5 / 685 tok | 4.52 ms / 96 tok | 0.13 ms / 401 tok | 0.61 ms / 315 tok | 4/4 |
| **leangraph** | 1239.25 ms | 346.25 ms | 49.60 MB | 6.54 ms | 2 / 285 tok | 0.24 ms / 920 tok | 0.06 ms / 275 tok | 0.06 ms / 275 tok | 0/4 |
| **canopy** | — | — | 353.45 MB | 31.92 ms | 36 / 6267 tok | ERR (MCP tools/call timed out) | ERR (MCP tools/call timed out) | ERR (MCP tools/call timed out) | 0/4 |
| **code-review-graph** | — | 3921.96 ms | 721.90 MB | 1982.15 ms | 30 / 7179 tok | 9.21 ms / 207 tok | 7.73 ms / 85 tok | ERR (MCP tools/call timed out) | 0/4 |
| **narsil-mcp** | 3250.86 ms | 10.66 ms | 21.27 MB | 10.66 ms | 65 / 7282 tok | — | 0.21 ms / 105 tok | — | 1/4 |
| **CodeGraphContext (cgc)** | — | — | 0.04 MB | 522.55 ms | 29 / 3728 tok | 3.71 ms / 65 tok | 1.87 ms / 102 tok | ERR (no dedicated slice tool) | 0/4 |
| **codegraph** | — | — | 0.00 MB | 284.83 ms | 1 / 495 tok | ERR (index failed rc=1) | ERR (index failed rc=1) | ERR (index failed rc=1) | 0/4 |

## Notes
- **leangraph:** leangraph_node combines source + callers/callees
- **canopy:** cold rc=-1 TIMEOUT after 180s
- **code-review-graph:** Pre-existing .code-review-graph/graph.db preserved (cold build skipped to avoid overwriting user DB)
- **narsil-mcp:** Indexes on MCP startup with --persist --call-graph
- **CodeGraphContext (cgc):** cold rc=-1 TIMEOUT after 180s
- **codegraph:** Failed on Node 26.15.0 (rc=1): ------------------------------------------------------------------------
[CodeGraph] Unsupported Node.js version: 26.15.0
--------------------------------------
