# fcg against five code-intelligence MCP servers

Script: [compare.py](compare.py). Raw results: [compare.json](compare.json). The install commands are in the script header.

```bash
python3 bench/compare.py --tools-dir T --work W --corpus name=path:ext --out results.json
```

| Repository | Source | Source files | Symbols asked | Text queries |
| :--- | :--- | ---: | ---: | ---: |
| tokio | tokio 1.55.0 crate | 582 | 40 | 12 |
| sqlalchemy | SQLAlchemy 2.0.49 package | 256 | 40 | 0 |
| nifra | nifrajs/nifra at 8b4d4b56e | 3,956 | 40 | 12 |
| rayon | rayon 1.12.0 crate | 116 | 40 | 12 |
| rich | rich 14.3.3 package | 100 | 40 | 0 |

Every tool got the same questions over MCP on one Mac (arm64 macOS 15.6.1, 16 cores), with the network blocked: CodeGraph 1.6.7, codebase-memory-mcp 0.13.0, Narsil 1.9.0, Serena 2.1.0 and code-review-graph 2.4.0.1. Bold marks the best in a column.

### Who calls this? Repositories fcg was not tuned on

Each cell is recall / precision of the calling files.

| Tool | rayon (Rust) | rich (Python) |
| :--- | ---: | ---: |
| fcg | 57% / **100%** | 98% / 95% |
| CodeGraph | **100%** / 83% | **100%** / 82% |
| codebase-memory-mcp | 79% / **100%** | 66% / **100%** |
| Narsil | 95% / **100%** | 25% / 97% |
| Serena | n/a | n/a |
| code-review-graph | 75% / **100%** | 84% / 93% |

### Who calls this? Repositories used while fixing fcg

| Tool | tokio (Rust) | sqlalchemy (Python) | nifra (TypeScript) |
| :--- | ---: | ---: | ---: |
| fcg | **87%** / 98% | 92% / 92% | 96% / 86% |
| CodeGraph | 68% / 48% | **100%** / 70% | **99%** / 59% |
| codebase-memory-mcp | 61% / 99% | 66% / **100%** | 92% / **87%** |
| Narsil | 76% / **100%** | 13% / **100%** | 62% / 82% |
| Serena | n/a | n/a | 90% / 76% |
| code-review-graph | 56% / **100%** | 59% / 79% | **99%** / **87%** |

### Find it, then read it

Each cell is the share of symbols found / returned with the right source.

| Tool | rayon (Rust) | rich (Python) | tokio (Rust) | sqlalchemy (Python) | nifra (TypeScript) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| fcg | **100%** / **100%** | **100%** / 98% | **100%** / **100%** | **100%** / **100%** | **100%** / 98% |
| CodeGraph | **100%** / **100%** | **100%** / **100%** | 98% / 80% | **100%** / **100%** | **100%** / **100%** |
| codebase-memory-mcp | **100%** / **100%** | **100%** / **100%** | 80% / 80% | **100%** / **100%** | **100%** / 85% |
| Narsil | **100%** / **100%** | **100%** / **100%** | 80% / 80% | **100%** / **100%** | **100%** / 98% |
| Serena | n/a | n/a | n/a | n/a | **100%** / 82% |
| code-review-graph | **100%** / 80% | **100%** / 12% | 80% / 75% | **100%** / 75% | **100%** / 72% |

### What it costs, on the largest repository (nifra, 3,956 files)

| Tool | Index | Re-index | Callers query | Callers answer, tokens | Peak memory | Disk |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| fcg | **3.8 s** | **203 ms** | **0.36 ms** | 164 | **483 MB** | 69 MB |
| CodeGraph | 31.4 s | 1.1 s | 15 ms | 442 | 3.2 GB | 288 MB |
| codebase-memory-mcp | 11.4 s | 1.2 s | 13 ms | 134 | 722 MB | 394 MB |
| Narsil | n/a | n/a | 1.75 ms | **84** | 522 MB | **25 MB** |
| Serena | n/a | n/a | 317 ms | 686 | 4.9 GB | 226 MB |
| code-review-graph | 37.4 s | 1.5 s | 26 ms | 1,392 | 571 MB | 1.0 GB |

### Where other tools do better

- Caller recall: CodeGraph on rayon, rich, sqlalchemy, nifra; codebase-memory-mcp on rayon; Narsil on rayon; code-review-graph on rayon, nifra.
- Caller precision: codebase-memory-mcp on rich, tokio, sqlalchemy, nifra; Narsil on rich, tokio, sqlalchemy; code-review-graph on tokio, nifra.
- Returning the right source: CodeGraph on rich, nifra; codebase-memory-mcp on rich; Narsil on rich.
- Index size on disk: Narsil on rayon, rich, tokio, sqlalchemy, nifra; Serena on rayon, rich, tokio, sqlalchemy.
- Shorter caller answers: Narsil on rich, tokio, sqlalchemy, nifra; codebase-memory-mcp on nifra.
- Smaller tool schema: CodeGraph on rayon, rich, tokio, sqlalchemy, nifra.

### What each one is

| Tool | Licence | MCP tools | Schema tokens | Finds text in docs and config |
| :--- | ---: | ---: | ---: | ---: |
| fcg | MIT | 4 | 986 | yes |
| CodeGraph | MIT | 1 | 500 | no |
| codebase-memory-mcp | MIT | 17 | 5,847 | partly |
| Narsil | Apache-2.0 | 65 | 7,703 | no |
| Serena | GPL-3.0-or-later | 21 | 6,569 | not tested |
| code-review-graph | MIT | 30 | 11,313 | no text search |

### How to read these numbers

- fcg was measured from source after 0.10.0, with resolver fixes that are not in a release yet. The released 0.10.0 finds fewer callers.
- The answer key is a text search, not a compiler: 40 functions per repository that are defined once, and the files that call them, with comments, strings and standard-library calls removed. Its misses count against every tool alike.
- fcg was fixed using tokio, sqlalchemy and nifra. Its scores there are optimistic; rayon and rich were not looked at while fixing it, and are the better guide.
- CodeGraph answers with one tool that returns surrounding source as well, so its precision is understated here.
- Serena needs a language server per language. Rust and Python ones were not available offline, so those cells are n/a, not zero.
- Timings are single runs on a machine in use (load average from 6 to 55 on 16 cores), and repeated runs varied by up to a factor of two. Read them as rough.
- Narsil indexes while it serves, so its index time is not comparable and is left out.
- Accuracy was measured with default settings, test callers included where a tool hides them by default.

## Not tested

- GitNexus: its licence is non-commercial.
- leangraph: the npm package of that name (1.2.2) is a general graph database, so the row in earlier versions of the README was dropped.
- Agent task completion with a model in the loop: only the engines were measured.
