# fcg against four code-intelligence tools on 20 repositories

Script: [compare.py](compare.py) and [languages.py](languages.py). Raw results: [wide.json](wide.json). [The run](https://github.com/TechDev009/fast-code-graph/actions/runs/51383846349); start your own with the `benchmark-wide` workflow.

## Averages over the 20

| Query | Callers found | Real | Right source | Tokens per answer | Index all 20 | Peak memory |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| fcg impact | 79.1% | 97.0% | 94.3% | 57 | 15.54 s | 107 MB |
| CodeGraph callers | 79.3% | 96.3% | 93.1% | 58 | 115.69 s | 725 MB |
| fcg explore | 84.9% | 63.3% | 93.1% | 316 | 16.08 s | 106 MB |
| CodeGraph explore | 80.3% | 68.7% | 97.3% | 393 | 120.59 s | 724 MB |
| code-review-graph | 80.8% | 93.2% | 80.4% | 849 | 172.27 s | 243 MB |
| codebase-memory-mcp | 63.5% | 93.0% (19 of 20) | 83.0% | 115 | 101.37 s | 249 MB |
| Narsil | 29.6% | 94.7% (11 of 20) | 88.1% | 36 | 16.05 s | 136 MB |

## Method

- 20 repositories over 15 languages, drawn from a pool of eight per language (bench/ci/wide.py). The seed is the hash of the commit holding the last link fixes. Repositories run in an earlier draw or fixed against are excluded.
- socket.io was drawn but had only 5 functions to ask about, so the next javascript draw, moment, replaced it.
- Every tool got the same questions over MCP on GitHub runners (x86_64 Ubuntu 24.04.5 LTS, 4 cores) with the network removed. Timings are medians of 3 runs.
- CodeGraph 1.6.7, codebase-memory-mcp 0.13.0, Narsil 1.9.0, code-review-graph 2.4.0.1.
- The answer key is universal-ctags for definitions and a text search for calls, not a compiler: up to 40 functions per repository that are defined once, 763 in all. Its misses count against every tool.
- Each language is one or two repositories. These are not language-wide results.
- A zero can mean the tool does not cover the language or that this harness drives it badly; we have not checked which.
- The explore queries return surrounding code, so they name more files that are not callers.
- Narsil has no index command: its time runs from server start until it reports the index complete.
- Serena was in earlier runs and is not in this one: it took most of each run and often could not start.
- The fcg source measured is that of release 0.11.0. The binary reports 0.10.0 because the version number was raised afterwards.

## Where other tools do better

- More callers found: CodeGraph explore on 11, CodeGraph callers on 11, code-review-graph on 10, codebase-memory-mcp on 7, Narsil on 3 of 20.
- More of the named files real: codebase-memory-mcp on 7, code-review-graph on 5, Narsil on 4, CodeGraph callers on 3 of 20.
- Right source more often: CodeGraph explore on 12, Narsil on 9, CodeGraph callers on 9, codebase-memory-mcp on 5, code-review-graph on 1 of 20.
- Faster indexing: Narsil on 7 of 20.
- Shorter caller answers: Narsil on 14, CodeGraph callers on 12, codebase-memory-mcp on 1 of 20.
- Less memory: Narsil on 3, code-review-graph on 1 of 20.
- Smaller index on disk: Narsil on 20, CodeGraph explore on 2, CodeGraph callers on 2 of 20.
- Smaller tool schema: CodeGraph explore on 20 of 20.
- fcg impact trails CodeGraph callers by ten points or more on Lua (42% against 84%), Swift (70% against 94%), TypeScript (75% against 92%), Scala (70% against 83%).

## Repositories

| Repository | Language | Source files | Functions asked |
| :--- | ---: | ---: | ---: |
| [curl/curl](https://github.com/curl/curl) | C | 1,136 | 40 |
| [AutoFixture/AutoFixture](https://github.com/AutoFixture/AutoFixture) | C# | 1,036 | 40 |
| [google/re2](https://github.com/google/re2) | C++ | 78 | 40 |
| [uber-go/zap](https://github.com/uber-go/zap) | Go | 142 | 40 |
| [google/gson](https://github.com/google/gson) | Java | 271 | 40 |
| [square/retrofit](https://github.com/square/retrofit) | Java | 307 | 40 |
| [moment/moment](https://github.com/moment/moment) | JavaScript | 776 | 10 |
| [mozilla/pdf.js](https://github.com/mozilla/pdf.js) | JavaScript | 517 | 40 |
| [ktorio/ktor](https://github.com/ktorio/ktor) | Kotlin | 2,495 | 40 |
| [square/okio](https://github.com/square/okio) | Kotlin | 313 | 40 |
| [folke/snacks.nvim](https://github.com/folke/snacks.nvim) | Lua | 141 | 40 |
| [thephpleague/flysystem](https://github.com/thephpleague/flysystem) | PHP | 196 | 40 |
| [aio-libs/aiohttp](https://github.com/aio-libs/aiohttp) | Python | 174 | 40 |
| [fastapi/fastapi](https://github.com/fastapi/fastapi) | Python | 1,246 | 40 |
| [heartcombo/devise](https://github.com/heartcombo/devise) | Ruby | 197 | 40 |
| [jekyll/jekyll](https://github.com/jekyll/jekyll) | Ruby | 162 | 40 |
| [sharkdp/bat](https://github.com/sharkdp/bat) | Rust | 68 | 40 |
| [typelevel/fs2](https://github.com/typelevel/fs2) | Scala | 462 | 40 |
| [ReactiveX/RxSwift](https://github.com/ReactiveX/RxSwift) | Swift | 1,019 | 33 |
| [typeorm/typeorm](https://github.com/typeorm/typeorm) | TypeScript | 3,625 | 40 |

## Callers found, by language

| Language (repos) | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C (1) | 86% | 91% | 88% | 90% | 96% | 27% | 97% |
| C# (1) | 81% | 64% | 89% | 65% | 37% | 49% | 6% |
| C++ (1) | 92% | 100% | 92% | 100% | 16% | 29% | 37% |
| Go (1) | 91% | 98% | 95% | 97% | 100% | 0% | 68% |
| Java (2) | 85% | 76% | 89% | 78% | 80% | 86% | 0% |
| JavaScript (2) | 80% | 73% | 85% | 71% | 82% | 60% | 42% |
| Kotlin (2) | 90% | 92% | 94% | 93% | 92% | 94% | 0% |
| Lua (1) | 42% | 84% | 56% | 88% | 95% | 0% | 0% |
| PHP (1) | 59% | 59% | 82% | 78% | 98% | 69% | 0% |
| Python (2) | 89% | 89% | 92% | 90% | 87% | 78% | 53% |
| Ruby (2) | 73% | 38% | 75% | 40% | 65% | 85% | 0% |
| Rust (1) | 82% | 84% | 87% | 85% | 79% | 81% | 91% |
| Scala (1) | 70% | 83% | 76% | 84% | 100% | 82% | 93% |
| Swift (1) | 70% | 94% | 78% | 94% | 96% | 59% | 0% |
| TypeScript (1) | 75% | 92% | 86% | 82% | 86% | 69% | 9% |

## Callers that are real, by language

| Language (repos) | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C (1) | 100% | 95% | 68% | 76% | 100% | 30% | 100% |
| C# (1) | 100% | 100% | 59% | 67% | 100% | 100% | 88% |
| C++ (1) | 100% | 94% | 68% | 71% | 28% | 80% | 100% |
| Go (1) | 93% | 92% | 61% | 66% | 91% | 100% | 92% |
| Java (2) | 100% | 100% | 71% | 80% | 100% | 100% | n/a |
| JavaScript (2) | 90% | 89% | 54% | 56% | 90% | 94% | 82% |
| Kotlin (2) | 99% | 98% | 51% | 63% | 98% | 98% | n/a |
| Lua (1) | 100% | 96% | 52% | 87% | 97% | n/a | n/a |
| PHP (1) | 100% | 100% | 78% | 77% | 100% | 100% | n/a |
| Python (2) | 98% | 97% | 70% | 79% | 100% | 100% | 100% |
| Ruby (2) | 98% | 98% | 65% | 58% | 94% | 96% | n/a |
| Rust (1) | 99% | 100% | 70% | 73% | 100% | 100% | 100% |
| Scala (1) | 97% | 98% | 60% | 62% | 98% | 98% | 98% |
| Swift (1) | 100% | 100% | 67% | 64% | 100% | 100% | n/a |
| TypeScript (1) | 80% | 85% | 59% | 59% | 85% | 83% | 100% |

## Callers found, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| curl (C) | 86.3% | 91.3% | 88.2% | 90.0% | 95.5% | 27.0% | 97.4% |
| AutoFixture (C#) | 81.0% | 64.4% | 88.7% | 65.3% | 37.0% | 49.2% | 6.1% |
| re2 (C++) | 91.5% | 100.0% | 91.5% | 100.0% | 16.5% | 29.3% | 36.7% |
| zap (Go) | 91.0% | 97.6% | 95.4% | 97.2% | 100.0% | 0.5% | 67.8% |
| gson (Java) | 84.9% | 76.1% | 91.1% | 80.0% | 78.0% | 83.3% | 0.0% |
| retrofit (Java) | 84.4% | 75.5% | 87.2% | 76.8% | 81.0% | 87.7% | 0.0% |
| moment (JavaScript) | 68.2% | 67.1% | 74.3% | 60.9% | 71.4% | 67.1% | 46.7% |
| pdf.js (JavaScript) | 92.5% | 78.8% | 96.2% | 81.2% | 92.5% | 52.5% | 37.1% |
| ktor (Kotlin) | 85.4% | 91.8% | 92.5% | 92.7% | 90.6% | 91.2% | 0.0% |
| okio (Kotlin) | 95.0% | 92.5% | 95.8% | 92.5% | 93.4% | 97.5% | 0.0% |
| snacks.nvim (Lua) | 42.1% | 83.8% | 56.3% | 88.2% | 95.0% | 0.0% | 0.0% |
| flysystem (PHP) | 59.2% | 59.4% | 82.0% | 77.7% | 98.1% | 69.0% | 0.0% |
| aiohttp (Python) | 90.8% | 87.0% | 91.1% | 88.6% | 82.9% | 73.9% | 26.1% |
| fastapi (Python) | 87.6% | 90.1% | 92.1% | 90.4% | 91.9% | 82.3% | 80.0% |
| devise (Ruby) | 74.0% | 40.1% | 76.9% | 42.0% | 67.4% | 86.2% | 0.0% |
| jekyll (Ruby) | 71.2% | 36.7% | 72.5% | 37.9% | 62.4% | 83.9% | 0.0% |
| bat (Rust) | 82.0% | 83.8% | 87.0% | 85.0% | 79.2% | 80.6% | 91.2% |
| fs2 (Scala) | 70.1% | 83.1% | 75.5% | 83.5% | 100.0% | 82.1% | 93.1% |
| RxSwift (Swift) | 69.6% | 94.4% | 78.2% | 93.9% | 96.1% | 58.7% | 0.0% |
| typeorm (TypeScript) | 74.7% | 91.8% | 86.1% | 81.9% | 86.5% | 68.9% | 8.8% |

## Callers that are real, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| curl (C) | 100.0% | 95.4% | 67.6% | 75.8% | 100.0% | 29.8% | 100.0% |
| AutoFixture (C#) | 100.0% | 100.0% | 58.8% | 66.9% | 100.0% | 100.0% | 87.5% |
| re2 (C++) | 100.0% | 93.5% | 67.7% | 70.8% | 27.6% | 80.5% | 100.0% |
| zap (Go) | 93.1% | 92.2% | 60.9% | 65.7% | 91.2% | 100.0% | 91.5% |
| gson (Java) | 100.0% | 100.0% | 72.9% | 81.2% | 100.0% | 100.0% | n/a |
| retrofit (Java) | 100.0% | 100.0% | 69.2% | 79.2% | 100.0% | 100.0% | n/a |
| moment (JavaScript) | 92.9% | 92.9% | 52.1% | 44.2% | 93.8% | 100.0% | 83.3% |
| pdf.js (JavaScript) | 86.9% | 85.7% | 56.5% | 68.6% | 86.7% | 88.6% | 81.4% |
| ktor (Kotlin) | 97.4% | 96.3% | 49.1% | 61.4% | 96.7% | 96.2% | n/a |
| okio (Kotlin) | 100.0% | 100.0% | 53.7% | 64.3% | 100.0% | 100.0% | n/a |
| snacks.nvim (Lua) | 100.0% | 96.5% | 52.3% | 86.6% | 97.4% | n/a | n/a |
| flysystem (PHP) | 100.0% | 100.0% | 77.8% | 76.9% | 100.0% | 100.0% | n/a |
| aiohttp (Python) | 97.0% | 94.9% | 70.8% | 79.0% | 100.0% | 100.0% | 100.0% |
| fastapi (Python) | 100.0% | 100.0% | 68.8% | 79.2% | 100.0% | 100.0% | 100.0% |
| devise (Ruby) | 97.5% | 97.1% | 65.8% | 54.2% | 90.7% | 92.7% | n/a |
| jekyll (Ruby) | 99.1% | 98.4% | 64.8% | 61.0% | 97.2% | 98.5% | n/a |
| bat (Rust) | 99.4% | 99.5% | 69.9% | 73.2% | 100.0% | 100.0% | 100.0% |
| fs2 (Scala) | 97.4% | 97.9% | 60.5% | 62.5% | 97.5% | 97.5% | 97.8% |
| RxSwift (Swift) | 100.0% | 100.0% | 67.4% | 64.4% | 100.0% | 100.0% | n/a |
| typeorm (TypeScript) | 80.2% | 85.4% | 59.0% | 59.2% | 85.1% | 82.9% | 100.0% |

## Right source returned, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| curl (C) | 100.0% | 100.0% | 100.0% | 100.0% | 97.5% | 97.5% | 90.0% |
| AutoFixture (C#) | 95.0% | 100.0% | 97.5% | 100.0% | 97.5% | 97.5% | 97.5% |
| re2 (C++) | 90.0% | 67.5% | 87.5% | 100.0% | 65.0% | 62.5% | 40.0% |
| zap (Go) | 100.0% | 97.5% | 97.5% | 100.0% | 77.5% | 85.0% | 100.0% |
| gson (Java) | 97.5% | 97.5% | 95.0% | 100.0% | 92.5% | 97.5% | 97.5% |
| retrofit (Java) | 95.0% | 97.5% | 95.0% | 100.0% | 85.0% | 97.5% | 100.0% |
| moment (JavaScript) | 70.0% | 70.0% | 60.0% | 70.0% | 70.0% | 70.0% | 70.0% |
| pdf.js (JavaScript) | 100.0% | 100.0% | 97.5% | 100.0% | 92.5% | 97.5% | 97.5% |
| ktor (Kotlin) | 92.5% | 95.0% | 92.5% | 95.0% | 85.0% | 90.0% | 95.0% |
| okio (Kotlin) | 100.0% | 92.5% | 97.5% | 100.0% | 77.5% | 92.5% | 100.0% |
| snacks.nvim (Lua) | 92.5% | 95.0% | 92.5% | 97.5% | 82.5% | 0.0% | 0.0% |
| flysystem (PHP) | 97.5% | 100.0% | 97.5% | 100.0% | 87.5% | 100.0% | 100.0% |
| aiohttp (Python) | 95.0% | 97.5% | 95.0% | 97.5% | 50.0% | 97.5% | 97.5% |
| fastapi (Python) | 100.0% | 97.5% | 97.5% | 100.0% | 85.0% | 97.5% | 100.0% |
| devise (Ruby) | 95.0% | 100.0% | 97.5% | 100.0% | 92.5% | 87.5% | 100.0% |
| jekyll (Ruby) | 97.5% | 100.0% | 97.5% | 100.0% | 82.5% | 90.0% | 100.0% |
| bat (Rust) | 95.0% | 100.0% | 97.5% | 100.0% | 75.0% | 97.5% | 100.0% |
| fs2 (Scala) | 92.5% | 75.0% | 87.5% | 90.0% | 72.5% | 52.5% | 100.0% |
| RxSwift (Swift) | 97.0% | 93.9% | 93.9% | 97.0% | 72.7% | 69.7% | 97.0% |
| typeorm (TypeScript) | 85.0% | 85.0% | 85.0% | 100.0% | 67.5% | 80.0% | 80.0% |

## Tokens per caller answer, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| curl (C) | 54 | 59 | 326 | 403 | 1042 | 140 | 99 |
| AutoFixture (C#) | 60 | 41 | 313 | 400 | 498 | 92 | 20 |
| re2 (C++) | 37 | 39 | 199 | 251 | 518 | 72 | 20 |
| zap (Go) | 60 | 55 | 241 | 239 | 1002 | 109 | 66 |
| gson (Java) | 93 | 92 | 382 | 519 | 1207 | 162 | 19 |
| retrofit (Java) | 78 | 63 | 358 | 451 | 1067 | 141 | 19 |
| moment (JavaScript) | 30 | 51 | 386 | 423 | 666 | 80 | 38 |
| pdf.js (JavaScript) | 40 | 46 | 238 | 332 | 932 | 85 | 21 |
| ktor (Kotlin) | 76 | 74 | 448 | 519 | 935 | 154 | 19 |
| okio (Kotlin) | 36 | 57 | 324 | 312 | 734 | 99 | 19 |
| snacks.nvim (Lua) | 43 | 36 | 332 | 326 | 671 | 41 | 18 |
| flysystem (PHP) | 46 | 28 | 212 | 357 | 730 | 113 | 18 |
| aiohttp (Python) | 72 | 90 | 365 | 400 | 963 | 119 | 20 |
| fastapi (Python) | 57 | 88 | 361 | 436 | 931 | 142 | 95 |
| devise (Ruby) | 46 | 28 | 226 | 305 | 616 | 116 | 20 |
| jekyll (Ruby) | 45 | 22 | 197 | 254 | 669 | 86 | 18 |
| bat (Rust) | 44 | 37 | 282 | 345 | 639 | 104 | 61 |
| fs2 (Scala) | 66 | 48 | 362 | 415 | 886 | 91 | 95 |
| RxSwift (Swift) | 66 | 62 | 327 | 455 | 928 | 131 | 20 |
| typeorm (TypeScript) | 95 | 153 | 443 | 720 | 1337 | 219 | 19 |

## Time to index, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| curl (C) | 1.92 s | 9.81 s | 2.13 s | 10.08 s | 12.73 s | 13.32 s | 1.59 s |
| AutoFixture (C#) | 0.68 s | 5.12 s | 0.68 s | 5.56 s | 10.97 s | 6.05 s | 0.76 s |
| re2 (C++) | 0.20 s | 2.10 s | 0.22 s | 2.34 s | 1.95 s | 2.62 s | 0.32 s |
| zap (Go) | 0.12 s | 1.48 s | 0.12 s | 1.74 s | 1.64 s | 2.19 s | 0.21 s |
| gson (Java) | 0.20 s | 2.86 s | 0.20 s | 2.93 s | 4.99 s | 2.81 s | 0.26 s |
| retrofit (Java) | 1.08 s | 6.99 s | 1.09 s | 7.08 s | 10.82 s | 5.54 s | 0.99 s |
| moment (JavaScript) | 0.93 s | 7.70 s | 0.86 s | 7.61 s | 17.05 s | 5.35 s | 1.09 s |
| pdf.js (JavaScript) | 2.21 s | 9.24 s | 2.62 s | 10.37 s | 15.64 s | 8.00 s | 1.62 s |
| ktor (Kotlin) | 1.99 s | 15.77 s | 1.83 s | 15.58 s | 18.86 s | 10.77 s | 1.44 s |
| okio (Kotlin) | 0.29 s | 3.68 s | 0.29 s | 4.02 s | 3.26 s | 2.50 s | 0.31 s |
| snacks.nvim (Lua) | 0.16 s | 1.29 s | 0.16 s | 1.20 s | 1.29 s | 1.99 s | 0.20 s |
| flysystem (PHP) | 0.13 s | 1.54 s | 0.13 s | 1.73 s | 2.80 s | 2.64 s | 0.41 s |
| aiohttp (Python) | 0.51 s | 6.55 s | 0.46 s | 6.54 s | 14.93 s | 5.08 s | 0.64 s |
| fastapi (Python) | 1.07 s | 5.91 s | 1.07 s | 6.49 s | 9.45 s | 6.72 s | 0.52 s |
| devise (Ruby) | 0.11 s | 1.17 s | 0.11 s | 1.20 s | 1.91 s | 1.81 s | 0.23 s |
| jekyll (Ruby) | 0.21 s | 1.43 s | 0.28 s | 1.37 s | 2.32 s | 2.28 s | 0.22 s |
| bat (Rust) | 0.79 s | 7.35 s | 0.79 s | 7.44 s | 5.39 s | 6.29 s | 2.20 s |
| fs2 (Scala) | 0.38 s | 3.20 s | 0.41 s | 3.36 s | 2.52 s | 2.64 s | 0.77 s |
| RxSwift (Swift) | 0.53 s | 7.09 s | 0.55 s | 8.06 s | 3.61 s | 3.98 s | 0.48 s |
| typeorm (TypeScript) | 2.02 s | 15.41 s | 2.08 s | 15.89 s | 30.15 s | 8.81 s | 1.79 s |

## Peak memory, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| curl (C) | 208 MB | 798 MB | 212 MB | 798 MB | 250 MB | 409 MB | 232 MB |
| AutoFixture (C#) | 63 MB | 621 MB | 63 MB | 613 MB | 228 MB | 244 MB | 114 MB |
| re2 (C++) | 37 MB | 473 MB | 35 MB | 466 MB | 211 MB | 182 MB | 100 MB |
| zap (Go) | 23 MB | 415 MB | 23 MB | 419 MB | 164 MB | 146 MB | 77 MB |
| gson (Java) | 47 MB | 527 MB | 46 MB | 529 MB | 219 MB | 200 MB | 92 MB |
| retrofit (Java) | 98 MB | 683 MB | 96 MB | 681 MB | 307 MB | 224 MB | 170 MB |
| moment (JavaScript) | 92 MB | 758 MB | 88 MB | 753 MB | 288 MB | 197 MB | 154 MB |
| pdf.js (JavaScript) | 451 MB | 1191 MB | 451 MB | 1193 MB | 365 MB | 482 MB | 300 MB |
| ktor (Kotlin) | 227 MB | 1704 MB | 227 MB | 1719 MB | 258 MB | 486 MB | 201 MB |
| okio (Kotlin) | 62 MB | 602 MB | 62 MB | 589 MB | 225 MB | 185 MB | 98 MB |
| snacks.nvim (Lua) | 36 MB | 414 MB | 38 MB | 413 MB | 168 MB | 155 MB | 76 MB |
| flysystem (PHP) | 24 MB | 416 MB | 24 MB | 418 MB | 178 MB | 137 MB | 76 MB |
| aiohttp (Python) | 73 MB | 733 MB | 74 MB | 729 MB | 297 MB | 273 MB | 129 MB |
| fastapi (Python) | 226 MB | 693 MB | 227 MB | 699 MB | 247 MB | 341 MB | 128 MB |
| devise (Ruby) | 25 MB | 413 MB | 24 MB | 413 MB | 174 MB | 122 MB | 73 MB |
| jekyll (Ruby) | 47 MB | 412 MB | 44 MB | 414 MB | 186 MB | 142 MB | 79 MB |
| bat (Rust) | 89 MB | 956 MB | 85 MB | 944 MB | 388 MB | 298 MB | 199 MB |
| fs2 (Scala) | 57 MB | 550 MB | 57 MB | 549 MB | 221 MB | 185 MB | 151 MB |
| RxSwift (Swift) | 87 MB | 880 MB | 87 MB | 883 MB | 227 MB | 234 MB | 109 MB |
| typeorm (TypeScript) | 164 MB | 1269 MB | 165 MB | 1255 MB | 251 MB | 329 MB | 168 MB |
