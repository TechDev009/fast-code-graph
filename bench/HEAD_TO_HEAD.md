# Head-to-Head Benchmark on `nifra`

- **Target repository:** `/Users/a2/Desktop/apps/nifra` (2569 tokens in full `packages/cli/src/mcp-tool-meta.ts`)
- **Target symbol:** `withToolMeta`
- **Query latency:** Median of 5 warm MCP `tools/call` round-trips; token counts use `ceil(utf8_bytes / 4)`.

| Tool | Cold Index | Warm Re-index | Disk Size | MCP Init | Tools / Schema Tok | Find (`withToolMeta`) | Callers / Impact | Slice (`withToolMeta`) | Explore | Non-Code (`.toml/.json/.md/.yml`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **fcg** | — | — | — | — | — | — | — | — | — | 0/4 |
| **leangraph** | 1306.15 ms | 316.75 ms | 52.70 MB | 3.87 ms | 2 / 285 tok | 0.18 ms / 920 tok | 0.04 ms / 275 tok | 0.04 ms / 275 tok | — | 0/4 |
| **canopy** | — | — | — | — | — | — | — | — | — | 0/4 |
| **code-review-graph** | — | 34012.10 ms | 0.00 MB | 533.40 ms | 30 / 10833 tok | 29.41 ms / 288 tok | 186.06 ms / 206 tok | 254.87 ms / 197 tok | — | 0/4 |
| **narsil-mcp** | 2132.25 ms | 13.88 ms | 23.12 MB | 13.88 ms | 65 / 7282 tok | — | 0.10 ms / 105 tok | — | — | 1/4 |
| **cgc** | — | — | — | — | — | — | — | — | — | 0/4 |
| **codegraph** | — | — | 0.00 MB | — | 1 / None tok | ERR (index failed rc=1) | ERR (index failed rc=1) | ERR (index failed rc=1) | — | 0/4 |

## Notes
- **leangraph:** leangraph_node combines source + callers/callees
- **code-review-graph:** Pre-existing .code-review-graph/graph.db preserved
- **narsil-mcp:** Indexes on MCP startup with --persist --call-graph
- **codegraph:** Index failed on Node v22.14.0 (rc=1): node:internal/modules/cjs/loader:1228
  throw err;
  ^

Error: Cannot find module '/tmp/fcg-bench-tools/codegraph/dist/bin/codegraph.js'
    at Function._resolv
