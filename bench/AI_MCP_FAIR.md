# Fair Isolated MCP-to-MCP AI Benchmark

- **Timestamp (UTC)**: `2026-12-19T20:26:51Z`
- **Repository**: `/Users/a2/Desktop/apps/fast code graph`
- **Model**: `gpt-6-luna` (`effort=medium`)
- **Isolation**: Throwaway `CODEX_HOME` per contender (only `auth.json` + 1 MCP server with `default_tools_approval_mode = "approve"`)

| Contender | Exit | Elapsed (s) | Input Tok | Cached Tok | Uncached Tok | Output Tok | Reasoning Tok | MCP Calls | Shell Calls |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `baseline` | 0 | 40.7 | 117,048 | 82,817 | 34,231 | 1,817 | 29 | 0 | 3 |
| `fcg` | 0 | 45.0 | 202,996 | 158,575 | 44,421 | 1,961 | 150 | 14 | 1 |
| `serena` | 0 | 44.9 | 218,985 | 168,907 | 50,078 | 1,906 | 350 | 22 | 0 |
| `code-review-graph` | 0 | 46.0 | 353,781 | 299,654 | 54,127 | 1,727 | 354 | 13 | 1 |

