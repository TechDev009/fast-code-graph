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
- Narsil has no index command: its time runs from server start until it reports the index complete.
- Measured at commit bd0f299.
- fcg was built from source after 0.10.0. The released 0.10.0 does not include the resolver fixes measured here.

## Caller recall / precision

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 91.2% / 100% | 92.0% / 100% | 100% / 100% | 100% / 100% | 78.3% / 92.7% |
| CodeGraph | 82.5% / 80.9% | 97.7% / 77.2% | 100% / 100% | 100% / 89.8% | 93.2% / 61.2% |
| codebase-memory-mcp | 80.0% / 100% | 95.8% / 100% | 18.2% / 100% | 100% / 100% | 42.5% / 74.8% |
| Narsil | 92.5% / 100% | 99.0% / 98.8% | 18.2% / 100% | 61.1% / 100% | 23.1% / 85.3% |
| Serena | n/a / n/a | 54.0% / 98.9% | n/a / n/a | 100% / 97.2% | 91.0% / 93.4% |
| code-review-graph | 80.0% / 100% | 78.8% / 100% | 40.9% / 100% | 97.2% / 100% | 89.2% / 87.4% |

## Symbol found / right source

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 100% / 95.0% | 100% / 97.5% | 100% / 100% | 100% / 100% | 100% / 85.0% |
| CodeGraph | 97.5% / 95.0% | 100% / 97.5% | 100% / 100% | 100% / 100% | 100% / 97.5% |
| codebase-memory-mcp | 97.5% / 95.0% | 100% / 100% | 100% / 100% | 100% / 100% | 97.5% / 92.5% |
| Narsil | 97.5% / 97.5% | 100% / 100% | 100% / 100% | 100% / 100% | 100% / 97.5% |
| Serena | 97.5% / 95.0% | 100% / 97.5% | 100% / 45.5% | 100% / 83.3% | 100% / 77.5% |
| code-review-graph | 97.5% / 95.0% | 100% / 95.0% | 100% / 45.5% | 100% / 83.3% | 100% / 70.0% |

## Index / re-index

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 190 ms / 6.00 ms | 562 ms / 5.00 ms | 33 ms / 5.00 ms | 43 ms / 5.00 ms | 877 ms / 13 ms |
| CodeGraph | 1.6 s / 393 ms | 3.8 s / 403 ms | 779 ms / 376 ms | 1.1 s / 358 ms | 7.1 s / 491 ms |
| codebase-memory-mcp | 2.0 s / 2.0 s | 3.1 s / 1.0 s | 2.0 s / 2.0 s | 1.8 s / 2.0 s | 4.0 s / 1.3 s |
| Narsil | 228 ms / n/a | 436 ms / n/a | 129 ms / n/a | 145 ms / n/a | 639 ms / n/a |
| Serena | 6.8 s / 1.9 s | 18.6 s / 2.3 s | 1.7 s / 1.5 s | 2.0 s / 1.4 s | 10.6 s / 2.9 s |
| code-review-graph | 1.7 s / 174 ms | 4.1 s / 211 ms | 551 ms / 153 ms | 1.5 s / 289 ms | 12.5 s / 429 ms |

## Callers query time / answer tokens

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 0.09 ms / 33 | 0.10 ms / 36 | 0.10 ms / 37 | 0.09 ms / 28 | 0.11 ms / 40 |
| CodeGraph | 4.11 ms / 262 | 13 ms / 308 | 1.75 ms / 302 | 1.67 ms / 386 | 4.82 ms / 452 |
| codebase-memory-mcp | 12 ms / 104 | 12 ms / 119 | 11 ms / 48 | 12 ms / 101 | 12 ms / 103 |
| Narsil | 0.17 ms / 54 | 0.20 ms / 63 | 0.14 ms / 20 | 0.15 ms / 29 | 0.21 ms / 19 |
| Serena | n/a / n/a | 135 ms / 89 | n/a / n/a | 155 ms / 147 | 3.0 s / 246 |
| code-review-graph | 5.24 ms / 616 | 5.47 ms / 622 | 4.72 ms / 392 | 4.85 ms / 488 | 6.38 ms / 841 |

## Peak memory / index on disk

| Tool | hyper (Rust) | syn (Rust) | marshmallow (Python) | httpx (Python) | zod (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | 20 MB / 2 MB | 39 MB / 3 MB | 14 MB / 0 MB | 13 MB / 1 MB | 163 MB / 18 MB |
| CodeGraph | 427 MB / 7 MB | 521 MB / 18 MB | 305 MB / 1 MB | 307 MB / 2 MB | 779 MB / 45 MB |
| codebase-memory-mcp | 143 MB / 20 MB | 184 MB / 35 MB | 104 MB / 8 MB | 124 MB / 11 MB | 199 MB / 44 MB |
| Narsil | 80 MB / 1 MB | 115 MB / 1 MB | 67 MB / 0 MB | 69 MB / 0 MB | 129 MB / 3 MB |
| Serena | 1.1 GB / 2 MB | 1.0 GB / 6 MB | 110 MB / 1 MB | 114 MB / 1 MB | 2.3 GB / 29 MB |
| code-review-graph | 170 MB / 12 MB | 225 MB / 37 MB | 163 MB / 2 MB | 170 MB / 4 MB | 278 MB / 146 MB |

## Where other tools do better

- Caller recall: Narsil on hyper, syn; CodeGraph on syn, zod; codebase-memory-mcp on syn; Serena on zod; code-review-graph on zod.
- Caller precision: Serena on zod.
- Right source: Narsil on hyper, syn, zod; codebase-memory-mcp on syn, zod; CodeGraph on zod.
- Faster indexing: Narsil on syn, zod.
- Shorter caller answers: Narsil on marshmallow, zod.
- Less memory: Narsil on zod.
- Smaller index: Narsil on hyper, syn, httpx, zod.
- Smaller tool schema: CodeGraph on all five.

## Not tested

- GitNexus: its licence is non-commercial.
- Agent task completion with a model in the loop: only the engines were measured.
