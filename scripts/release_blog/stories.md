## [0.12.0] More callers found across 12 languages

FCG v0.12.0 finds missed callers across Go, Rust, PHP, Lua, Swift, Scala, Ruby, C++, Java, TypeScript, JavaScript and Kotlin, groups overflowing caller lists by folder, and caps cache-blob writes on many-core machines.

## [0.11.0] Who calls this function?

A long caller list used to repeat the same file path on every line. FCG now groups callers by file and shows which calls it could not resolve, so you can decide where to look next.

## Reading an impact report

Say you're about to change how FCG resolves base classes. Start with the function that collects their names. From the root of the FCG repository, run this command.

```sh
fcg impact base_names --hops 1
```

In the v0.11.0 source, one line points to `build_with_overlays` in `graph/build.rs`. You get the symbol and line number together. Ask for `fcg slice build_with_overlays` when you want to read the implementation.

A `?` marks a possible match. The separate `unresolved` list collects calls with the right name that FCG couldn't tie to a definition. Those are worth checking before a rename.

## What fits in 57 tokens

In our [20-repository benchmark](../index.html#benchmarks), an impact answer averaged **57 tokens**. Of the caller files FCG returned, **97%** were correct against the reference data. It found **79.1%** of the known caller files. If you want a wider search, `fcg explore` found **84.9%** and included the surrounding source.

## Upgrading an integration

Existing indexes rebuild once. The JSON shape of `fcg impact` stays the same. If you consume `fcg explore` as JSON, read outgoing calls from `callees`. The `related` field now holds only callers. The default traversal is one hop, so set `--hops 2` to keep the previous depth.

## [0.10.0] Bring compiler references into the graph

FCG can now import SCIP indexes alongside its own analysis. This release also changes which language servers can run project code, so check the workspace trust settings before upgrading.

## [0.9.0] Four tools for your coding agent

The default MCP interface shrinks to four tools. Agents can trace a path between functions and plan a change through the same impact tool they already use to find callers.

## [0.8.0] Catch risky changes before merge

A new pull request action checks the risk of a diff. You can also ask a language server to check a proposed edit in memory before FCG writes it to disk.

## [0.7.0] Language server support reaches 36 languages

FCG adds completions, signature help and code actions. The graph can now follow code inside notebook cells and Astro frontmatter.

## [0.6.1] Finding the right language server in a monorepo

Nested projects can have different roots and toolchains. FCG now checks parent directories, prefers local TypeScript servers and waits for the server to report readiness.

## [0.6.0] Preview a batch of edits across files

Review several symbol edits together, check references before deleting a symbol and apply the batch in one operation. A new stats command estimates how many tokens you saved.

## [0.5.0] From reading symbols to editing them

Preview a replacement, rename a symbol across files or ask for just the changed lines in a diff. Agents start with read access and can edit only when you enable it.

## [0.4.0] Follow a request across repositories

Trace an HTTP request from a client in one repository to a handler in another. Workspace queries connect the graphs while each project keeps its own index.

## [0.3.5] Fewer false matches for common names

Two methods called open can have very different jobs. FCG now uses the receiver, imports and file location to narrow the list of possible callers.

## [0.3.4] Trace a component back to its styles

The graph follows JSX components, CSS imports and design tokens. This release also introduces Kotlin and Swift syntax trees and new extractors for schemas and infrastructure.

## [0.3.3] More room for context in explore

The default exploration budget grows from 650 to 3,000 tokens. Configuration searches also give more weight to matching keys.

## [0.3.2] Connect Claude to a project without changing tracked files

The local install option writes a project entry in your personal Claude configuration. You can try FCG in one checkout without adding files to the repository.

## [0.3.1] A tighter boundary around the repository

FCG refuses to use your home directory or the filesystem root as a fallback project. The release pipeline also gains Windows coverage and additional checks.

## [0.3.0] From a question to a code path

Explore brings entry points, source lines and related symbols into one answer. Trace follows a path between two symbols, including routes that cross from a frontend to a backend.

## [0.2.1] Read a definition alongside its callers

A single impact query can return the target's source and the functions that use it. The graph also follows gRPC stubs and dependencies injected by several frameworks.

## [0.1.0] A local code graph for coding agents

The first release pairs a Rust indexer with five read-only MCP tools. Git worktrees share cached file analysis while keeping their own view of the graph.
