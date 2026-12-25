# fcg against four code-intelligence tools on 19 repositories

Script: [compare.py](compare.py) and [languages.py](languages.py). Raw results: [wide.json](wide.json). [The run](https://github.com/TechDev009/fast-code-graph/actions/runs/51807340364); start your own with the `benchmark-wide` workflow.

## Averages over the 19

| Query | Callers found | Real | Right source | Tokens / answer | Index all 19 | Peak memory |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| fcg explore | 90.1% | 67.6% | 93.1% | 302 | 8.78 s | 54 MB |
| fcg impact | 87.5% | 98.8% | 93.7% | 53 | 8.67 s | 54 MB |
| CodeGraph explore | 80.1% | 73.4% | 96.6% | 371 | 78.44 s | 575 MB |
| CodeGraph callers | 79.4% | 97.4% | 93.0% | 51 | 76.21 s | 572 MB |
| code-review-graph | 66.9% | 98.2% | 78.6% | 686 | 112.63 s | 214 MB |
| codebase-memory-mcp | 57.6% | 89.6% (18/19) | 75.0% | 104 | 81.49 s | 272 MB |
| Narsil | 25.2% | 89.6% (11/19) | 81.6% | 33 | 10.75 s | 106 MB |

## Method

- 19 repositories across 15 languages, drawn at random and not used to tune `fcg`. 20 were drawn; one PHP repository had too few functions to score. Pool and seed: bench/ci/wide.py; the seed is the hash of the commit that retired the previous draw.
- Every tool got the same questions over MCP on GitHub runners (x86_64 Ubuntu 24.04.5 LTS, 4 cores) with the network removed. Timings are medians of 3 runs.
- fcg 0.13.0, CodeGraph 1.6.7, codebase-memory-mcp 0.13.0, narsil-mcp 1.9.0, code-review-graph 2.4.0.1.
- The answer key is universal-ctags for definitions (a pattern for Swift, Scala and Lua) and a text search for calls, not a compiler: up to 40 functions per repository that are defined once, 645 in all. Its misses count against every tool.
- Each language is one or two repositories. These are not language-wide results.
- A zero can mean the tool does not cover the language or that this harness drives it badly; we have not checked which.
- The explore queries return surrounding code, so they name more files that are not callers.
- Narsil has no index command: its time runs from server start until it reports the index complete.

## Where other tools do better

- More callers found: CodeGraph explore (7), CodeGraph callers (5), code-review-graph (5), codebase-memory-mcp (3), Narsil (1) of 19.
- More named files real: code-review-graph (2), Narsil (2), CodeGraph callers (1), codebase-memory-mcp (1) of 19.
- Right source more often: CodeGraph explore (10), CodeGraph callers (8), Narsil (6), codebase-memory-mcp (5), code-review-graph (4) of 19.
- Faster indexing: Narsil (3) of 19.
- Shorter caller answers: Narsil (15), CodeGraph callers (10) of 19.
- Less memory: Narsil (1) of 19.
- Smaller index on disk: Narsil (19) of 19.
- Smaller tool schema: CodeGraph explore (19) of 19.

## Repositories

| Repository | Language | Source files | Functions asked |
| :--- | ---: | ---: | ---: |
| [nghttp2/nghttp2](https://github.com/nghttp2/nghttp2) | C | 200 | 40 |
| [p-ranav/argparse](https://github.com/p-ranav/argparse) | C++ | 53 | 13 |
| [USCiLab/cereal](https://github.com/USCiLab/cereal) | C++ | 177 | 40 |
| [NLog/NLog](https://github.com/NLog/NLog) | C# | 708 | 40 |
| [fluentassertions/fluentassertions](https://github.com/fluentassertions/fluentassertions) | C# | 811 | 40 |
| [go-playground/validator](https://github.com/go-playground/validator) | Go | 86 | 40 |
| [FasterXML/jackson-core](https://github.com/FasterXML/jackson-core) | Java | 416 | 40 |
| [resilience4j/resilience4j](https://github.com/resilience4j/resilience4j) | Java | 1,241 | 40 |
| [hapijs/joi](https://github.com/hapijs/joi) | JavaScript | 68 | 26 |
| [cashapp/turbine](https://github.com/cashapp/turbine) | Kotlin | 18 | 16 |
| [stevearc/oil.nvim](https://github.com/stevearc/oil.nvim) | Lua | 59 | 40 |
| [nette/utils](https://github.com/nette/utils) | PHP | 49 | 25 |
| [Delgan/loguru](https://github.com/Delgan/loguru) | Python | 177 | 35 |
| [thoughtbot/factory_bot](https://github.com/thoughtbot/factory_bot) | Ruby | 135 | 40 |
| [rails/thor](https://github.com/rails/thor) | Ruby | 80 | 40 |
| [rust-lang/log](https://github.com/rust-lang/log) | Rust | 13 | 10 |
| [scalaz/scalaz](https://github.com/scalaz/scalaz) | Scala | 569 | 40 |
| [groue/GRDB.swift](https://github.com/groue/GRDB.swift) | Swift | 481 | 40 |
| [ReactiveX/rxjs](https://github.com/ReactiveX/rxjs) | TypeScript | 776 | 40 |

## Callers found, by language

| Language (repos) | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C (1) | 100% | 100% | 100% | 100% | 100% | 12% | 100% |
| C++ (2) | 91% | 86% | 91% | 87% | 16% | 62% | 48% |
| C# (2) | 87% | 72% | 89% | 72% | 40% | 58% | 10% |
| Go (1) | 100% | 100% | 100% | 100% | 100% | 6% | 31% |
| Java (2) | 97% | 90% | 96% | 88% | 83% | 84% | 0% |
| JavaScript (1) | 61% | 59% | 72% | 62% | 43% | 6% | 0% |
| Kotlin (1) | 94% | 78% | 100% | 91% | 84% | 88% | 0% |
| Lua (1) | 96% | 89% | 100% | 89% | 20% | 0% | 0% |
| PHP (1) | 88% | 88% | 92% | 90% | 96% | 88% | 0% |
| Python (1) | 76% | 91% | 87% | 89% | 76% | 90% | 45% |
| Ruby (2) | 83% | 34% | 83% | 32% | 83% | 61% | 0% |
| Rust (1) | 70% | 75% | 70% | 75% | 25% | 35% | 75% |
| Scala (1) | 91% | 84% | 91% | 84% | 100% | 96% | 85% |
| Swift (1) | 84% | 89% | 89% | 91% | 94% | 68% | 0% |
| TypeScript (1) | 86% | 94% | 92% | 94% | 89% | 77% | 29% |

## Callers that are real, by language

| Language (repos) | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C (1) | 100% | 100% | 75% | 85% | 100% | 7% | 100% |
| C++ (2) | 91% | 90% | 70% | 79% | 97% | 91% | 94% |
| C# (2) | 100% | 100% | 58% | 63% | 100% | 100% | 100% |
| Go (1) | 100% | 100% | 70% | 77% | 100% | 69% | 100% |
| Java (2) | 100% | 98% | 66% | 74% | 97% | 100% | n/a |
| JavaScript (1) | 100% | 100% | 70% | 81% | 89% | 75% | 0% |
| Kotlin (1) | 100% | 100% | 85% | 68% | 100% | 100% | n/a |
| Lua (1) | 100% | 99% | 70% | 76% | 100% | n/a | n/a |
| PHP (1) | 100% | 100% | 68% | 83% | 100% | 100% | n/a |
| Python (1) | 100% | 100% | 68% | 84% | 100% | 98% | 100% |
| Ruby (2) | 99% | 94% | 65% | 69% | 97% | 98% | n/a |
| Rust (1) | 100% | 100% | 62% | 78% | 100% | 100% | 100% |
| Scala (1) | 99% | 100% | 65% | 63% | 97% | 98% | 99% |
| Swift (1) | 99% | 97% | 58% | 62% | 99% | 88% | n/a |
| TypeScript (1) | 100% | 92% | 75% | 70% | 97% | 100% | 100% |

## Callers found, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| nghttp2 (C) | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 11.8% | 100.0% |
| argparse (C++) | 100.0% | 82.7% | 100.0% | 82.7% | 8.2% | 100.0% | 48.2% |
| cereal (C++) | 82.5% | 89.2% | 82.5% | 90.4% | 23.3% | 24.2% | 47.5% |
| NLog (C#) | 91.9% | 86.6% | 92.6% | 86.7% | 49.9% | 66.7% | 11.0% |
| fluentassertions (C#) | 81.2% | 57.5% | 85.6% | 57.5% | 30.3% | 48.4% | 8.0% |
| validator (Go) | 100.0% | 100.0% | 100.0% | 99.8% | 100.0% | 5.8% | 30.8% |
| jackson-core (Java) | 97.6% | 90.7% | 97.6% | 90.7% | 88.1% | 98.6% | 0.0% |
| resilience4j (Java) | 96.6% | 88.3% | 94.4% | 86.2% | 78.8% | 69.1% | 0.0% |
| joi (JavaScript) | 61.3% | 58.6% | 71.8% | 61.8% | 43.0% | 5.8% | 0.0% |
| turbine (Kotlin) | 93.8% | 78.1% | 100.0% | 90.6% | 84.4% | 87.5% | 0.0% |
| oil.nvim (Lua) | 96.4% | 88.9% | 99.6% | 88.9% | 20.0% | 0.0% | 0.0% |
| utils (PHP) | 88.0% | 88.0% | 92.0% | 90.0% | 96.0% | 88.0% | 0.0% |
| loguru (Python) | 76.2% | 91.4% | 86.7% | 89.2% | 75.7% | 89.9% | 44.8% |
| factory_bot (Ruby) | 92.3% | 32.3% | 92.3% | 29.1% | 86.9% | 66.9% | 0.0% |
| thor (Ruby) | 73.3% | 35.2% | 73.8% | 35.6% | 78.8% | 55.0% | 0.0% |
| log (Rust) | 70.0% | 75.0% | 70.0% | 75.0% | 25.0% | 35.0% | 75.0% |
| scalaz (Scala) | 91.2% | 83.8% | 91.2% | 83.8% | 100.0% | 96.2% | 85.4% |
| GRDB.swift (Swift) | 83.9% | 89.1% | 89.4% | 90.8% | 93.9% | 67.9% | 0.0% |
| rxjs (TypeScript) | 86.5% | 94.0% | 91.9% | 93.8% | 88.8% | 76.8% | 28.9% |

## Callers that are real, by repository

| Repository | fcg impact | CodeGraph callers | fcg explore | CodeGraph explore | code-review-graph | codebase-memory-mcp | Narsil |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| nghttp2 (C) | 100.0% | 100.0% | 75.4% | 85.3% | 100.0% | 7.3% | 100.0% |
| argparse (C++) | 81.8% | 79.7% | 81.8% | 79.7% | 100.0% | 81.8% | 87.5% |
| cereal (C++) | 100.0% | 100.0% | 58.4% | 77.6% | 94.2% | 100.0% | 100.0% |
| NLog (C#) | 100.0% | 100.0% | 54.8% | 58.6% | 100.0% | 100.0% | 100.0% |
| fluentassertions (C#) | 100.0% | 100.0% | 62.0% | 66.5% | 100.0% | 100.0% | 100.0% |
| validator (Go) | 100.0% | 100.0% | 70.0% | 76.8% | 100.0% | 68.8% | 100.0% |
| jackson-core (Java) | 100.0% | 98.7% | 65.3% | 73.2% | 98.0% | 100.0% | n/a |
| resilience4j (Java) | 100.0% | 96.3% | 65.8% | 75.7% | 96.0% | 100.0% | n/a |
| joi (JavaScript) | 100.0% | 100.0% | 69.5% | 81.1% | 89.4% | 75.0% | 0.0% |
| turbine (Kotlin) | 100.0% | 100.0% | 85.4% | 67.8% | 100.0% | 100.0% | n/a |
| oil.nvim (Lua) | 100.0% | 99.3% | 70.4% | 75.9% | 100.0% | n/a | n/a |
| utils (PHP) | 100.0% | 100.0% | 67.8% | 83.0% | 100.0% | 100.0% | n/a |
| loguru (Python) | 100.0% | 100.0% | 67.8% | 84.1% | 100.0% | 98.1% | 100.0% |
| factory_bot (Ruby) | 100.0% | 95.1% | 65.1% | 64.4% | 100.0% | 100.0% | n/a |
| thor (Ruby) | 97.7% | 93.1% | 65.2% | 73.4% | 94.3% | 96.5% | n/a |
| log (Rust) | 100.0% | 100.0% | 61.9% | 77.8% | 100.0% | 100.0% | 100.0% |
| scalaz (Scala) | 98.6% | 100.0% | 65.2% | 62.8% | 97.2% | 97.9% | 98.6% |
| GRDB.swift (Swift) | 98.7% | 96.9% | 57.6% | 61.7% | 99.2% | 87.8% | n/a |
| rxjs (TypeScript) | 99.5% | 92.1% | 74.8% | 69.6% | 97.4% | 100.0% | 100.0% |

## Blood

On [anomalyco/blood](https://github.com/anomalyco/blood) (6,178 `.blood` files, added by hand and not part of the 19), `fcg impact` found 81% of callers (94% counting weak matches), 100% of the files it named were real, and indexing took 26 s. The other four tools returned no callers: they do not appear to read Blood, so this is not a comparison. Definitions here come from a pattern, not ctags ([raw results](blood.json)).
