# Fair Isolated MCP-to-MCP AI Benchmark

- **Timestamp (UTC)**: `2026-12-20T17:43:42Z`
- **Repository**: `/Users/a2/Desktop/apps/fast code graph`
- **Model**: `gpt-6-luna` (`effort=medium`)
- **Isolation**: Throwaway `CODEX_HOME` per contender (only `auth.json` + 1 MCP server with `default_tools_approval_mode = "approve"`)

| Contender | Exit | Elapsed (s) | Input Tok | Cached Tok | Uncached Tok | Output Tok | Reasoning Tok | MCP Calls | Shell Calls |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `baseline` | 0 | 59.4 | 168,963 | 129,021 | 39,942 | 2,817 | 80 | 0 | 4 |
| `fcg` | 0 | 61.1 | 207,720 | 168,310 | 39,410 | 2,742 | 101 | 4 | 1 |
| `serena` | 0 | 73.2 | 338,167 | 284,091 | 54,076 | 2,906 | 393 | 39 | 0 |
| `code-review-graph` | 0 | 62.4 | 282,513 | 236,923 | 45,590 | 2,711 | 190 | 0 | 4 |

