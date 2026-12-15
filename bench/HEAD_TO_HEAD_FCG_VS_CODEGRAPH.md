# Head-to-Head Benchmark on `fast code graph`

- **Target repository:** `/Users/a2/Desktop/apps/fast code graph` (15633 tokens in full `crates/fcg-core/src/lib.rs`)
- **Target symbol:** `read_confined_text`
- **Query latency:** Median of 5 warm MCP `tools/call` round-trips; token counts use `ceil(utf8_bytes / 4)`.

| Tool | Cold Index | Warm Re-index | Disk Size | MCP Init | Tools / Schema Tok | Find (`read_confined_text`) | Callers / Impact | Slice (`read_confined_text`) | Explore | Non-Code (`.toml/.json/.md/.yml`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **fcg** | 742.06 ms | 21.17 ms | 2.01 MB | 22.60 ms | 6 / 959 tok | 0.12 ms / 55 tok | 0.16 ms / 402 tok | 0.47 ms / 23 tok | 0.74 ms / 581 tok | 4/4 |
| **codegraph** | 3733.11 ms | 3383.39 ms | 5.52 MB | 329.14 ms | 1 / 492 tok | 28.50 ms / 503 tok | 28.50 ms / 503 tok | 28.50 ms / 503 tok | 28.50 ms / 503 tok | 1/4 |

## Notes
- **fcg:** Includes unified fcg_explore + session slice dedup
- **codegraph:** Single unified codegraph_explore tool; run on supported Node v22.14.0
