# fcg against five code-intelligence MCP servers

Script: [compare.py](compare.py). Raw results: [compare.json](compare.json). Run it again from the Actions tab (Benchmark).

| Repository | Source | Source files | Symbols asked |
| :--- | ---: | ---: | ---: |
| hyper | hyper 1.13.1 crate | 64 | 40 |
| syn | syn 3.0.10 crate | 96 | 40 |
| marshmallow | marshmallow 4.4.0 package | 14 | 11 |
| httpx | httpx 0.29.0 package | 23 | 18 |
| zod | colinhacks/zod v4.6.7 | 511 | 40 |

- Five repositories were drawn at random from a published list of 30 (bench/ci/pick.py), after the code under test was committed.
- actix-web was in the first draw. fcg found 69.9% of its callers, which exposed two resolver bugs; after the fix it was swapped for syn, drawn with that fix's commit as the seed. On the fixed code fcg found 85.1% of actix-web's callers (measured locally).
- Every tool got the same questions over MCP on a GitHub runner (x86_64 Ubuntu 24.04.5 LTS, 4 cores) with the network removed. Timings are medians of 3 runs.
- Compared with CodeGraph 1.6.7, codebase-memory-mcp 0.13.0, Narsil 1.9.0, Serena 2.1.0 and code-review-graph 2.4.0.1.
- The answer key is a text search, not a compiler: up to 40 functions per repository that are defined once, and the files that call them. Its misses count against every tool alike.
- CodeGraph returns surrounding source with every answer, so its precision is understated here.
- Narsil indexes while it serves, so it has no index time.
- Measured at commit 9f73a0a.
- fcg was built from source after 0.10.0. The released 0.10.0 does not include the resolver fixes measured here.

## Caller recall / precision

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 91.2% / 100% | 92.0% / 100% | 100% / 100% | 100% / 100% | 78.3% / 92.7% |
| CodeGraph | 82.5% / 80.9% | 97.7% / 77.2% | 100% / 100% | 100% / 89.8% | 93.2% / 61.2% |
| codebase-memory-mcp | 80.0% / 100% | 95.8% / 100% | 18.2% / 100% | 100% / 100% | 42.5% / 74.8% |
| Narsil | 92.5% / 100% | 99.0% / 98.8% | 18.2% / 100% | 61.1% / 100% | 23.1% / 85.3% |
| Serena | n/a / n/a | 54.0% / 98.9% | n/a / n/a | 100% / 97.2% | 93.5% / 92.8% |
| code-review-graph | 80.0% / 100% | 78.8% / 100% | 40.9% / 100% | 97.2% / 100% | 89.2% / 87.4% |

## Symbol found / right source

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 100% / 95.0% | 100% / 97.5% | 100% / 100% | 100% / 100% | 100% / 85.0% |
| CodeGraph | 97.5% / 95.0% | 100% / 97.5% | 100% / 100% | 100% / 100% | 100% / 97.5% |
| codebase-memory-mcp | 97.5% / 95.0% | 100% / 100% | 100% / 100% | 100% / 100% | 97.5% / 90.0% |
| Narsil | 97.5% / 97.5% | 100% / 100% | 100% / 100% | 100% / 100% | 100% / 97.5% |
| Serena | 97.5% / 95.0% | 100% / 97.5% | 100% / 45.5% | 100% / 83.3% | 100% / 77.5% |
| code-review-graph | 97.5% / 95.0% | 100% / 95.0% | 100% / 45.5% | 100% / 83.3% | 100% / 70.0% |

## Index / re-index

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 155 ms / 5.00 ms | 462 ms / 5.00 ms | 27 ms / 4.00 ms | 36 ms / 4.00 ms | 682 ms / 9.00 ms |
| CodeGraph | 1.3 s / 307 ms | 3.1 s / 310 ms | 683 ms / 331 ms | 819 ms / 298 ms | 6.0 s / 422 ms |
| codebase-memory-mcp | 2.8 s / 2.0 s | 3.7 s / 994 ms | 2.3 s / 2.0 s | 1.5 s / 990 ms | 4.2 s / 2.0 s |
| Narsil | n/a / n/a | n/a / n/a | n/a / n/a | n/a / n/a | n/a / n/a |
| Serena | 5.4 s / 1.5 s | 14.6 s / 1.8 s | 1.6 s / 1.3 s | 1.6 s / 1.2 s | 8.7 s / 2.4 s |
| code-review-graph | 1.3 s / 146 ms | 3.1 s / 182 ms | 461 ms / 136 ms | 746 ms / 138 ms | 7.6 s / 369 ms |

## Callers query time / answer tokens

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 0.08 ms / 33 | 0.09 ms / 36 | 0.08 ms / 37 | 0.08 ms / 28 | 0.11 ms / 40 |
| CodeGraph | 3.21 ms / 262 | 11 ms / 308 | 1.78 ms / 302 | 1.67 ms / 386 | 3.93 ms / 452 |
| codebase-memory-mcp | 11 ms / 101 | 11 ms / 114 | 11 ms / 48 | 11 ms / 96 | 11 ms / 100 |
| Narsil | 0.20 ms / 54 | 0.28 ms / 63 | 0.18 ms / 20 | 0.17 ms / 29 | 0.29 ms / 19 |
| Serena | n/a / n/a | 130 ms / 89 | n/a / n/a | 147 ms / 147 | 2.3 s / 260 |
| code-review-graph | 4.04 ms / 594 | 4.30 ms / 598 | 4.06 ms / 376 | 4.27 ms / 467 | 5.20 ms / 806 |

## Peak memory / index on disk

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 21 MB / 2 MB | 38 MB / 3 MB | 15 MB / 0 MB | 14 MB / 1 MB | 163 MB / 18 MB |
| CodeGraph | 431 MB / 7 MB | 518 MB / 18 MB | 303 MB / 1 MB | 307 MB / 2 MB | 779 MB / 45 MB |
| codebase-memory-mcp | 140 MB / 19 MB | 181 MB / 34 MB | 117 MB / 8 MB | 118 MB / 11 MB | 200 MB / 42 MB |
| Narsil | 81 MB / 1 MB | 117 MB / 1 MB | 67 MB / 0 MB | 69 MB / 0 MB | 126 MB / 3 MB |
| Serena | 1.1 GB / 2 MB | 1.1 GB / 6 MB | 110 MB / 1 MB | 114 MB / 1 MB | 2.0 GB / 28 MB |
| code-review-graph | 170 MB / 11 MB | 224 MB / 35 MB | 162 MB / 2 MB | 170 MB / 4 MB | 267 MB / 138 MB |

## Where other tools do better

- Caller recall: Narsil on hyper, syn; CodeGraph on syn, zod; codebase-memory-mcp on syn; Serena on zod; code-review-graph on zod.
- Caller precision: Serena on zod.
- Right source: Narsil on hyper, syn, zod; codebase-memory-mcp on syn, zod; CodeGraph on zod.
- Shorter caller answers: Narsil on marshmallow, zod.
- Less memory: Narsil on zod.
- Smaller index: Narsil on hyper, syn, httpx, zod.
- Smaller tool schema: CodeGraph on all five.

## Not tested

- GitNexus: its licence is non-commercial.
- Agent task completion with a model in the loop: only the engines were measured.
