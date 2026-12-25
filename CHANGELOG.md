# Changelog

All notable changes to `fast-code-graph` (`fcg`) will be documented in this file.

## [Unreleased]

## [0.14.0] - 2026-12-25

### Added

- `fcg lsp serve` can check a whole workspace for editor clients: `lsp/workspaceOpen` starts the language servers and
  checks files in the background, `lsp/workspaceDiagnostics` pages the results, `lsp/didOpen`, `lsp/didChange`,
  `lsp/didSave` and `lsp/didClose` carry unsaved text, and `lsp/filesChanged` requests a disk scan.

### Fixed

- TypeScript diagnostics are read from the server's syntax and semantic queries, so errors for the previous text are no
  longer reported after a fix.
- Two requests that needed the same language server at once could each start one.

## [0.13.0] - 2026-12-25

### Added

- Blood (`.blood`) symbols and call edges, including calls across the files of a namespace and namespace-qualified
  calls. The grammar is vendored from `anomalyco/tree-sitter-blood` (MIT).

### Changed

- The mmap, atomic-write, byte-reader and token-budget code moved from `fcg-core` into a new `fcg-primitives` crate,
  which has no parser dependencies. `fcg_core::budget` and `fcg_core::cas` re-export it, so callers are unaffected.

### Fixed

- References and unresolved calls after a single-quoted string such as `'P3D'` were lost in every language but Rust.
- JavaScript: `require` of a folder follows its `package.json` `main`; a `main` or `exports` file that exists is no
  longer swapped for a guessed source file; `module.exports = class Name {}` declares the class.
- Swift: `Builder<T>()` types its variable, and `.name()` is a call of the one type's static func of that long name.
- PHP: enums are types, so `Unit::from()` reaches them, and only `FooTest.php` is a test file, not `Test.php` or
  `Contest.php`.
- JavaScript: `this.f()` in an object literal's method reaches its sibling `f`, and `ctx.f()` reaches the `f` that
  `delegates` forwards from the `context` module.

## [0.12.0] - 2026-12-24

### Changed

- `IndexBacking` and `map_readonly` in `fcg-core` are public.
- A caller list too long for the token budget keeps symbols for the top-ranked quarter and names the other files,
  grouped by folder. The `omitted` count now covers everything left out.
- A method call on an untyped value in Lua, Ruby, C++ or Scala is listed as a weak `?` match when the repository has
  only one function of that long, multi-word name.
- In JavaScript, TypeScript, Python, Ruby and PHP, a receiver named after a class (`map.translate()` for `Map`)
  is a weak `?` match for that class's methods.

### Fixed

- Callers are found for: Go imports of the module's root package; Rust test crates that reach through `mod dir;`; PHP
  global functions and traits inherited through an aliased parent; Lua `Kit.util.f()` module paths; Swift top-level
  and Scala `package object` functions with multi-word names used without an import.
- Ruby: `a.name = x` is a call of `name=`, not `name`; `name.f` reaches `X#f` when `name` is a method ending in
  `X.new`.
- Indexing on many-core machines: at most 8 threads write cache blobs at once.
- Go: an unaliased `.../v5` or `.v3` import binds the package's own name, so `chi.f()` is found.
- C++: functions defined in a namespace in an included header, and names brought in with `using ns::f;`, are
  linked; an attribute after an export macro (`class API_EXPORT [[nodiscard]] Foo`) no longer loses the class.
- Java: calls along a builder chain that starts at a static factory are linked.
- Ruby: calls inside a `<<-RUBY` heredoc (`class_eval`) are recorded.
- TypeScript: `expect(x).toFoo()` is a weak `?` match for the repository's own matcher; a `package.json` export
  condition that names a `.ts` file is preferred to built output; a `build/` folder holding sources is indexed.
- C++: `LIB_NAMESPACE_BEGIN`/`END` macros read as `namespace lib`, and attribute macros after the return type
  are skipped.
- Kotlin: inherited members resolve, and a method with a repository-unique name is a weak `?` match.
- Scala: a chain such as `Config.default.f()` is no longer treated as outside the repository.
- Scala: generic and package-qualified supertypes (`extends a.Base[T]`) are inherited, and `pkg.f()` reaches `f`
  in `pkg/package.scala`.
- C++: attribute macros such as `LIB_NODISCARD` or `LIB_INLINE` no longer lose the function they precede.
- Rust: `self.field.f()` is a call on the field's declared type.
- JavaScript: `module.exports.f = ..` declares `f`, and a function listed in an object literal is a weak `?` match
  for a method call of its name.
- JavaScript: `key: function` in an assigned or merged object literal (`_.extend(View.prototype, {..})`) declares a
  method, and so do `a.b.f = function` and a script's `this.f =` or `window.f =`, the last two callable from other
  files; a `build/` folder that the project's own scripts run is indexed.
- Scala: a self type (`this: Suite =>`, `self: Kit.type =>`) is inherited.
- JavaScript: `Box.fn.extend({..})` declares methods of `Box`, and `Lib.parse()` reaches the one `Lib.parse` without
  an import, preferring the definition outside tests over a copy kept in them.
- C++ `.h` files: one large parse error no longer makes the whole header be read as C, which lost its templates.
- Kotlin: `[a, b]` destructuring no longer loses the declarations after it.
- Callers are also found for: Swift and Scala `self.f()` and Scala and Java bare `f()` declared elsewhere on the
  caller's type; `Outer.Inner.f()`; Scala member imports; PHP static calls through a `use .. as` alias; Rust
  `crate::` paths in integration tests, and crates renamed with `pub extern crate x as y`.
- JavaScript and TypeScript: `kit.name = function` and `Box.prototype.open = ...` are symbols.

## [0.11.0] - 2026-12-23

### Changed

- `fcg_impact` / `fcg impact` text answers group callers by file as `path: symbol:line, ...`, without signatures, scores or end lines; `[EDGE]`, `@hop` and `?` mark non-calls, indirect and weak hits. Use `fcg_slice` for a signature. JSON fields are unchanged.
- `fcg_explore` / `fcg explore` lists callers and callees under separate headings, one line per file, and follows 1 hop
  by default instead of 2 (`hops` still goes to 3). In JSON, `related` now holds callers only and `callees` is new.
- Callers are found for PHP trait methods (`$this->`, `self::`, `static::`), Java `import static` methods and C# generic
  calls (`Checks.NotNull<T>(x)`).
- TypeScript no longer treats `Box[]` or an un-awaited `Promise<Box>` as `Box`, and follows names a barrel imports and
  then exports (`import { a } from './a'; export { a as b }`).
- TypeScript callers are found through `as` and `satisfies` casts (`const h = make() as Svc`) and through same-file export
  aliases (`export { run as go }`, `export { run as default }`).
- JavaScript and TypeScript: a default import names the exported value itself, not a name declared inside it. An
  anonymous exported function appears as `default`, and `export default name;` and default-exported objects resolve.
- `f.call(..)`, `f.apply(..)` and `f.bind(..)` count as callers of `f` when the file imports or declares it.
- C and C++: a free or `ns::` call declared in an included header links to the definition in the file that includes that
  header, through nested includes, enclosing namespaces and `using namespace`. Member fields are typed even when the
  class is declared below the method or in a header.
- C++: `.h` files with C++ syntax are read as C++, export macros such as `class API_EXPORT Foo` no longer hide the
  class, bare calls inside a method reach sibling and inherited methods, and `_test.cc` / `_test.cxx` count as tests.
  A `.h` or `.c` file that parses cleanly as C is still read as C.
- C#: method parameters, fields, properties and primary-constructor parameters type the calls made on them, and a
  bare or `this.` call reaches a method inherited from a base class or written in another `partial` part.
- JavaScript: `const x = require(..)`, `const { a, b: c } = require(..)` and `const a = require(..).a` bind their
  names the way the matching `import` does.
- Kotlin: calls reach top-level and extension functions by package and name (imported, renamed, wildcard or same
  package), and a class is no longer lost when annotations with arguments precede a `protected constructor()`.
- Kotlin: a bare call inside a trailing lambda reaches a method of the lambda's receiver, when the function taking
  it is declared in the repository and visible by import or package, and all its declarations name one receiver.
- C#: extension methods are linked to receivers of the type they extend, which typed parameters and fields had
  stopped doing; a member inherited from a base class is no longer mistaken for an outside type; and `.cs` files in a
  `*Tests` folder count as tests.
- A long, multi-word method that an interface or trait declares and implementers define is now linked from
  receivers of unknown type, as a weak match.
- JavaScript classes now record their parent, so `this.method()` reaches an inherited method. Ruby links a parent
  class's method called bare and `A::B.method`, and `< Gem::Base` no longer matches an unrelated `Base`.
- A `tsconfig.json` path alias may have its `*` anywhere in the target, and a `package.json` `exports` entry that
  points at unbuilt files no longer hides the package's `src/index.ts`.
- A package's own `tsconfig.json` now names aliases for the files under it, and an unbuilt `./name` export resolves to
  `src/name`. Ruby bare calls reach modules added with `include`, and specs reach `config.include` helpers.
- Lua: `M.name = function` and `local name = function` are now symbols, and `obj:name()` calls are linked. A call on a
  value a module holds (`mod.thing.f()`) no longer guesses a function of the module, and a `local` function is not
  reached by a bare call from another file.
- `fcg impact` (and `fcg_impact`) now ends with an `unresolved` list for a function or method: calls of the name
  that the graph ties to no definition. They are leads to check, not callers; JSON output is unchanged.
- C#: `new T()` now counts as a use of `T`, `using static` (also from the `.csproj`) brings a type's methods into
  reach, and a test class that shares a method's name no longer hides the method.
- Rust: `Ok(..)` and `Err(..)` no longer link to an associated `type Ok` or `type Err`. A type alias cannot be called.
- Rust `crate::f()` reaches the crate root, and JavaScript `require(..).f()` reaches the required module.
- `var s = new Svc();` types `s` in Java, C#, C++ and Scala, so `s.run()` reaches `Svc`. A chain such as
  `new Builder().build()` is not typed as `Builder`.
- Shell: a call reaches a function in another folder when the repository's scripts define that name once (common command
  names excepted), shown as a weak match. `source` paths built at run time (`"$(dirname "$0")/lib.sh"`,
  `"$DIR/lib.sh"`) are followed by their literal end.
- `fcg enrich` takes `--include-unresolved` (calls with no edge whose name the repository defines) and `--verify-resolved` (LSP answers override static ones), queries language servers in parallel, and no longer re-queries, or stalls on, calls it already failed to resolve (`--retry-misses` retries them).
- `fcg_impact` takes `limit` (`fcg impact --limit N`): the most result lines to return (hits with `--json`). The footer counts what was left out.
- Rust: calls into a library's own test-support modules (`src/test/`, `test_*.rs`) are linked, as are calls through a `mod name;` whose file is `name/mod.rs` or sits beside an `examples/`, `tests/`, `benches/` or `bin/` root.

### Added
- **Benchmark against other tools** (`bench/compare.py`, results in `bench/COMPARE.md`), and a test that asks each language the same call shapes.

### Fixed
- **Finding callers, all languages**: an imported module or package is a namespace (`util.f()`, `pkg.f()`); a method missing on a class, trait or mixin is looked up in its bases (`self.m()`, `super().m()`, `parent::m()`); a long, unique method name links even when the receiver's type is unknown.
- **Rust**: code inside item macros such as `cfg_rt! { .. }` is indexed, including its `mod` and `pub use` lines; calls in macro arguments, chained calls, module paths, initializers of constants and `Arc`/`Box`-wrapped values resolve; trait methods are symbols.
- **Python**: `src/` and `lib/` layouts, module-level re-exports, parameter and assignment types.
- **TypeScript**: wildcard `exports` such as `"./*": "./src/*.ts"`.
- **Go, PHP, Ruby, Scala, Kotlin, Swift**: package imports, inheritance and local variable types.
- **Rust**: a trait method resolves once its trait is in scope, so extension methods on standard types are found (`use rayon::prelude::*`); `super::` from a `mod.rs`, turbofish methods and calls inside `macro_rules!` bodies.
- **TypeScript**: `export * as ns` and `extends ns.Base`.
- **Java, C#, C++, Go**: base classes and embedded structs; C++ out-of-line methods keep their class.
- **Java, C#, C++, Scala**: `var`, `val` and `auto` locals take the declared return type of the function that made them.
- **All languages**: a bare call reaches every same-named definition it can see; classes that share a name keep their own bases.
- **Python**: an import of a standard-library module no longer binds to a repository file of the same name; nested functions see the enclosing locals.
- **Elixir, Lua**: `alias`, `defdelegate` and `require` aliases resolve.
- Indexing no longer slows sharply on barrel files that re-export one another.
- **Factories in other files**: a variable made by `make()`, `pkg.Make()` or `Factory::make()` takes the return type that function declares, wherever it is declared.
- **Python** `Optional[T]`, **PHP** promoted constructor properties and **C++** locals such as `Svc h;` are typed.
- **Fields**: `self.x`, `@x` and `$this->x` take the type assigned to them.
- A usage-stats record is no longer dropped when another thread is starting a process.
- Existing indexes rebuild once after upgrading.

## [0.10.0] - 2026-12-22

### Added
- **Zero-dependency SCIP importer (`fcg index --scip <index.scip>`)**: repeatable flag that decodes `scip.proto` (`Index -> Document -> Occurrence`) into `cas-sem/` (`NS_LSP_EDGES`) with bounded file reads, early unindexed-document skipping, a 2M occurrence safety cap, linear-time dedup/merge, and strict `int32` varint validation.

### Security
- **Language servers no longer run workspace code by default**: `typescript-language-server` is pinned to the TypeScript installed beside it, rust-analyzer starts with build scripts, proc macros and `checkOnSave` off, and is refused when the workspace can replace the compiler. Set `FCG_LSP_TRUST_WORKSPACE=1` to restore the old behavior. Rust diagnostics that come from `cargo check` need it.
- **BREAKING: more language servers need a trusted workspace**: Java, Kotlin, C#, F#, Swift, Ruby, Elixir, Erlang, Scala, Haskell, OCaml, Zig, Clojure, Gleam, Elm, Perl, Lua, Nix, Dart, Svelte, Vue, Solidity and Terraform servers can run the project's build or code, so they start only with `FCG_LSP_TRUST_WORKSPACE=1`. gopls runs with `CGO_ENABLED=0` and `GOTOOLCHAIN=local`.
- **PR gate action**: review and audit output was always empty, and its sanitizer could import Python modules from the pull request checkout.
- **VS Code extension (Windows)**: opening a folder containing `fcg.exe` could run it. `fcg` is now started outside the folder, and the extension stays disabled in untrusted workspaces.
- **`install --project`**: no longer writes through a symlink that leads outside the project.
- **Secret files** (`.env*`, private keys, keystores) are never indexed, even under `force_include`.
- **Repository configs**: symlinked `.fcg.toml`, `.fcgignore` and `fcg.workspace.toml` are refused, and TOML errors no longer quote the file.
- **Workspace members** must be inside the workspace folder or be sibling projects. Set `FCG_WORKSPACE_ALLOW_EXTERNAL=1` for others.
- A symlinked `.fcg/` leading outside the repository is refused.
- **Installers verify the build attestation** when a signed-in GitHub CLI is present, and abort if it fails. `FCG_REQUIRE_ATTESTATION=1` makes it mandatory, `FCG_SKIP_ATTESTATION=1` turns it off.
- **PR gate action** also verifies the build attestation, and fails if it cannot. Set `verify-attestation: "false"` to rely on the checksum alone.

### Fixed
- **Bounded parsing**: Tree-sitter parsing runs in a child process of `fcg`, ended after 5 s or 768 MiB. The file is then indexed by text scan. A few KB of malformed source could previously use tens of GB.
- A `use` declaration with `}` before `{` panicked and aborted indexing.
- Wildcard re-export resolution took exponential time on densely re-exporting files.
- `find --kind text` and `refs` returned different results from run to run on large result sets.
- `diff` reported no changes under `diff.mnemonicPrefix` or `diff.noprefix`.
- `install` could delete user text after an orphaned `<!-- fcg:start -->` line, and could corrupt a Codex `config.toml`.
- `enrich` could record a verified edge for a substring of the callee, and shared edges between identical files. Existing edges are re-learned on the next run.
- `lsp rename` could drop edits when a server spelled one file's URI two ways.
- Neural search with a path prefix ignored symbols past the first 16,384 in the repository.
- A language server that stopped reading its input could hang `fcg`; writes now time out and the server is restarted.
- `install` failed on JSON configs with comments. It now edits them in place, keeping comments and key order.
- `install.ps1` replaced `%VAR%` entries in the user `PATH` with their current values.
- `find` returned nothing for `a|b` or `a\|b`. When the literal text matches nothing, the parts are now searched as alternatives.
- `slice` and `outline` printed nothing for a missing file or unmatched symbol. Each now says which target failed and why, and `slice` accepts `path:Symbol`.
- `.github/actions/**` is indexed by default, like workflows.
- Call graph: `a.b.put()` was treated as a bare `put()`; bare calls bound to class methods in TypeScript, JavaScript, Python, Rust and Go; non-test code linked into test files; a call to a package import could bind to a same-named local function; names imported through a barrel did not bring the defining file into scope.
- Call graph: fewer false callers for `obj.method()`. Calls on package imports, built-in types and types the repository does not declare link nowhere, and common names such as `get` or `delete` link only when the caller imports the owning class or the variable is named after it.
- Indexing was slow on code with many implementors of one trait: 600 generated binding files (700 MB) went from 44 s to 13 s.

### Changed
- Dependencies, pinned GitHub Actions and the extension's TypeScript (now 7.x) updated to their latest releases.
- A Tree-sitter grammar upgrade now invalidates cached parse results.
- **Breaking:** the VS Code extension now needs VS Code 1.150 or later. Editors and forks on an older VS Code base cannot install it.

## [0.9.0] - 2026-12-20

### Changed
- **4-tool default MCP schema (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice`)**: consolidated from 6 to 4 default read-only tools (~900 est. tokens), removing standalone `fcg_outline` and `fcg_status` (use `outline[:2]:<path>` inside `fcg_slice`). Updated docs, steering rules, benchmark scripts, and SVG charts.

### Added
- **`trace:` and `plan:` folded into `fcg_impact`**: pass `target="trace:<from>-><to>"` (default `hops=8`, clamped `1..=12`), `target="plan:<target>"`, or `mode="plan"` (`hops=2`, clamped `1..=3`) without adding new MCP tools. Handlers live in `crates/fcg-mcp/src/impact_modes.rs`.
- **Opt-in local semantic fallback (`--features neural`)**: zero-network, zero-dependency 128-dim L2-normalized signed FNV-1a feature-hashing encoder over subtokens, stems, and char 3/4-grams for multi-word non-exact `FindKind::All` queries (capped at `MAX_NEURAL_CANDIDATES = 16_384`).
- **Expanded `fcg audit` security rules (`func-summary-v5`)**: added `FCG-DESER-001` (unsafe deserialization), `FCG-CMD-001` (shell command injection), and `FCG-CRYPTO-001` (weak hashes `md5`/`sha1`), and extracted inline test fixtures into `crates/fcg-core/src/analyze/rules_test.rs`.

## [0.8.0] - 2026-12-20

### Added
- **Drop-in PR Risk Gate (`.github/actions/fcg-pr-gate/action.yml`)**: zero-third-party-action composite workflow with SHA-256 verification, `--fail-on <none|high|medium>` on `fcg audit`, `--fail-on-risk <none|high|medium>` on `fcg review`, pre-truncation `highest_severity` enforcement, and sanitized sticky PR comments.
- **Opt-in read-only MCP analysis tools (`--allow-analysis`)**: expose `fcg_audit`, `fcg_clones`, and read-only `fcg_query` with `maxTokens` budgets and `freshness` metadata while keeping the default 4-tool (`~900 tok`) MCP schema minimal.
- **Expanded `fcg audit` security rules (`func-summary-v4`)**: add `FCG-SEC-001` (hardcoded secrets, skipping fixtures/placeholders), `FCG-TAINT-003` (unsanitized path traversal sinks), and `FCG-SQL-001` (string-interpolated SQL).
- **LSP semantic overlay (`fcg enrich` + `cas-sem/`)**: cache compiler-verified call edges in a lock-free `blake3` sidecar (`cas-sem/`), upgrade heuristic edges, and prune false positives while automatically invalidating on file hash change.
- **Speculative pre-commit LSP verification (`fcg verify-edit`, `--verify-lsp`, MCP `verifyLsp`)**: push proposed in-memory buffers + 1-hop callers to the LSP broker via `didChange` with an RAII `Drop` revert guard, blocking `--apply` / `apply: true` fail-closed on newly introduced errors before touching disk.
- **Static semantic bug & clone analysis (`fcg audit`, `fcg clones`, `fcg query`)**: add AST + CSR taint analysis, empty-catch/async-lock/lock-cycle detection, alpha-renamed structural clone detection, and metavariable (`$VAR`) AST search and syntax-gated codemods.
- **Framework-aware cross-boundary wiring**: normalize parameterized HTTP routes (`:id`, `{id}`, `<int:id>`, `[id]`, `${expr}` → `:*`) across languages and wire polyglot event-bus/pub-sub calls (`event:<topic>`) across Python, Go, Rust, and TS/JS.
- **Transactional MCP batch editing**: extend opt-in `fcg_edit_symbol` (`--allow-edits`) with atomic multi-file `ops` (max 32 ops, syntax-gated with rollback and multi-file `SliceSessionCache` invalidation) while keeping the default MCP schema strictly 4 read-only tools (`fcg_explore`, `fcg_find`, `fcg_impact`, `fcg_slice` with `outline[:2]:<path>`; removed standalone `fcg_outline` and `fcg_status`).

### Changed
- **Refreshed docs & agent rules**: updated `README.md` workflows/CLI reference and `fcg install` steering rules (`FCG_AGENT_RULE` / `FCG_CURSOR_MDC`) for 36 LSP languages, semantic commands, `--verify-lsp`, and atomic MCP `ops`.

## [0.7.0] - 2026-12-20

### Added
- **Expanded LSP assistance**: add completion, signature help, code actions, formatting, and type hierarchy; diagnostics can analyze in-memory text overrides.
- **Architecture and change analysis**: add `fcg plan`, `fcg api-diff`, `fcg boundaries --check-edge`, `fcg ui --mermaid`, hotspots, blame summaries, and community detection.
- **Notebook and language coverage**: extract code cells from `.ipynb` files, parse Astro frontmatter, add generic extension/build-file patterns and Scala, Elixir, Lua, and Haskell grammars, and expand the LSP registry from 17 to 36 languages.

### Changed
- **LSP reliability and project discovery**: track live diagnostics with readiness signaling, recognize C# solution/project roots, and guard concurrent server shutdown.

## [0.6.1] - 2026-12-19

### Fixed
- **LSP startup and readiness**: track server progress before reporting readiness, retain sanitized initialization errors, and guard type-definition fallback requests.
- **LSP root and server selection**: resolve monorepo markers across ancestor paths, prefer Java Gradle roots and local TypeScript servers, and remove mismatched Python, C#, and PHP fallbacks without forwarding `PYTHONPATH`.

### Changed
- Refresh the README, docs site, and installed agent rules for the LSP workflows and supported server behavior.

## [0.6.0] - 2026-12-19

### Added
- **Safe atomic batch edits**: reference-checked symbol deletion and cross-file `--batch` edits with preview-by-default behavior and explicit `--apply` for writes.
- **Local usage telemetry and compact outlines**: `fcg stats [--reset]` reports token-savings estimates, and `fcg outline --compact` reduces outline output.
- **Opt-in MCP LSP tools**: `fcg_lsp_definition` and `fcg_lsp_diagnostics` join `fcg_edit_symbol` and `fcg_lsp_rename` behind `fcg mcp --allow-edits .`.
- **Serena benchmark**: added a head-to-head MCP benchmark script and documented results.

### Changed
- **Hardened LSP configuration and edit checks**: support `~/.config/fcg/lsp.toml`; `fcg edit --check` reports only changed diff content.
- **MCP defaults remain read-only**: the default schema exposes exactly six read-only tools; all four edit/LSP tools require `--allow-edits`.
- **Installed agent rules**: `FCG_AGENT_RULE` and `FCG_CURSOR_MDC` put `fcg index <repo>` first and document outline, stats, LSP configuration, safe-delete `--force`, diff-filtered `--check`, atomic `--batch`, and the opt-in MCP tools.

### Fixed
- Hardened LSP and edit safety, pooled the MCP broker, serialized stats updates, preserved diff-hunk ordering, and fixed batch/stats output issues.

## [0.5.0] - 2026-12-18

### Added
- **LSP broker crate (`fcg-lsp`) & `fcg lsp` subcommands**: lazy, workspace-confined LSP broker with framing limits, sanitized environment stripping, bidi/control-character sanitization, and crash circuit breaker across 17 languages (TypeScript/JS, Rust, Python, Go, Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Zig, HTML, CSS, and Bash).
- **17/17 tree-sitter and LSP language parity**: added `tree-sitter-zig`, `tree-sitter-html`, and `tree-sitter-css` extractors and syntax-gate support alongside `LspLanguage::Bash`.
- **Symbolic edit engine (`fcg edit`)**: tree-sitter span-based `replace`, `insert-before`, `insert-after`, and `delete` operations with preview-by-default unified diffs, optimistic `blake3` hash checks, tree-sitter syntax regression gating, and atomic writes.
- **Atomic cross-file LSP rename (`fcg lsp rename`)**: workspace-edit validation, path/sensitive-file confinement, preview-by-default diffs, and atomic file writes preserving permissions.
- **Opt-in MCP editing (`fcg mcp --allow-edits`)**: keeps MCP read-only by default and exposes edit capabilities only when explicitly opted in, defaulting to preview mode.
- **Diff-hunk slicing (`fcg diff` / `fcg_slice spans=["diff:<path>"]`)**: return only changed unified diff hunks annotated with enclosing symbols (`@@ path:start..end [in symbol] @@`) for working-tree or ref diffs, with zero new MCP tools.
- **Upgraded `fcg-first` agent rules (`fcg install`)**: updated generated agent instructions to prioritize `fcg` CLI queries and LSP commands before falling back to raw grep/file scans.

### Performance & Token Efficiency
- **File-grouped compact output**: `fcg outline`, `fcg refs`, and `fcg find --compact` group hits under `## <path>` headers instead of repeating long repo-relative file paths on every row; MCP `fcg_find` now defaults to `compact: true`.
- **Interval-aware MCP session deduplication**: `fcg_slice` and `fcg_explore` track per-file line hashes so strict subset slices are fully deduplicated and partially overlapping slices collapse unchanged runs into a single marker.
- **Slice indent dedent & blank-line collapse**: `dedent_and_collapse_slice` strips common leading indentation across numbered slice lines and collapses consecutive blank lines while preserving exact line numbers.
- **Zero-allocation O(log N) path lookup**: `CodeGraph::file_id_by_path` replaces O(F) `HashMap` rebuilds across `slice`, `refs`, `conflicts`, and `diff`.
- **Rayon parallel candidate scanning**: full-text search (`Engine::find`) and reference scanning (`fcg refs`) now scan candidate files in parallel with shared atomic byte/hit caps.
- **Zero per-query config reloads**: `walker::readable_paths_with_config` reuses `Engine`'s loaded `FcgConfig` instead of re-reading `.fcg.toml` on every query.
- **Dirty-file fast-path in `fcg mcp`**: when 1..=4 edited files are pending from the watcher with newer mtimes than `manifest.bin`, MCP queries trigger an immediate lightweight sync instead of waiting for the watcher debounce.

### Security & Fixed
- **Atomic temp file modes**: create Unix temp files in `write_file_atomic` (`fcg-core/src/edit.rs`) and `write_atomic_preserving_mode` (`fcg-lsp/src/rename.rs`) with mode `0o600` to eliminate any world-readable window before `set_permissions`.
- **Sensitive edit path parity**: aligned `is_sensitive_edit_path` in `fcg-core/src/edit.rs` with `fcg-lsp/src/security.rs::is_sensitive_rel_path` to also block `.aws`, `.gnupg`, `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`, `.npmrc`, `.pypirc`, and `.netrc` (keeping `.env.example`/`.env.sample`/`.env.template`/`.env.dist` allowed).
- **Zig AST-accurate extraction**: replaced raw substring checks in `walk_zig` with child node kind checks (`builtin_function`, `struct_declaration`, `union_declaration`, `enum_declaration`) so string literals and comments cannot emit false symbols or imports.
- **HTML asset URI filtering**: skipped `data:`, `javascript:`, `mailto:`, and `#` (case-insensitive) in `<script src>` / `<link href>` asset imports.

## [0.4.0] - 2026-12-17

### Added
- **Multi-repo / microservices workspace graph (`fcg workspace`)**: discover `fcg.workspace.toml` (or `[workspace]` in `.fcg.toml`) and run `fcg workspace sync`, `status`, `find`, `impact`, `trace`, and `affected` across multiple repositories. Bridges shared `SymbolKind::Route` endpoints (HTTP, gRPC, GraphQL) and trigram-indexed client consumers (e.g., `fetch('/api/orders')`) across repo boundaries without merging indexes or duplicating CAS storage.
- **PR & diff risk briefings (`fcg review`)**: analyze any git ref or two-dot/three-dot range (`HEAD`, `main..HEAD`, `git:main...HEAD`) to report changed files, exported/route symbol changes, transitive blast radius, untested changed symbols, affected test suites, and boundary violations. Supports `--markdown` (PR-comment-ready output) and `--json`.
- **Graph-powered code health (`fcg dead`, `fcg cycles`, `fcg boundaries`)**:
  - `fcg dead`: detect unused non-test symbols with zero incoming graph references (`--exported-only`, `--ignore`, `--limit`, `--json`).
  - `fcg cycles`: detect circular file/module import dependencies via iterative Tarjan SCC (`--fail-on-cycle` for CI gates).
  - `fcg boundaries`: enforce architectural layer rules configured via `[[boundaries]]` in `.fcg.toml` (`--fail-on-violation` for CI gates).
- **Conceptual / synonym retrieval layer (`[search]`)**: zero-embedding, zero-index-format-change query-time synonym expansion across built-in software engineering concepts (auth, billing, database, cache, queue, retry, logging, etc.) plus custom `[search.synonyms]` in `.fcg.toml`. Exact matches score at `1.0x` and synonym-expanded terms at `0.55x` in `Engine::find` and `Engine::explore`.

### Changed
- **Index format**: the manifest is now `FCGMNF05` and cached extraction is keyed by a hash of the extractor sources. Existing indexes rebuild once on upgrade.
- **`fcg install` no longer pre-approves tools.** It writes no `trust`, `autoApprove`, `alwaysAllow` or permission allow entry, so your agent asks before running an fcg tool. Re-running `fcg install` removes approvals written by earlier versions, including a hand-added `mcp__fcg__*` entry. Approvals you set in Cline, Kiro or Roo inside the fcg server entry are reset by a reinstall.
- Build, dist, target, coverage and similar output folders are skipped only at the repository root or next to a project manifest, so a source folder named `build` deeper in the tree is indexed.
- `FileId` and `SymbolId` replace raw `u32` ids in the core API. The on-disk format and JSON output are unchanged by this.
- `FCG_CAS_DIR` sets the shared store location; `cas_dir_override` in `.fcg.toml` must stay inside the repository.

- **Field & property references (`fcg refs` / `fcg_find kind="refs"`)**: syntax-aware read/write/declaration reference scanner for fields, properties, and member expressions (e.g. `source.asyncScope`, `source?.asyncScope`), skipping comments and string literals, annotating enclosing symbols, and using the trigram index + FD-confined live-ignore reads.
- **Compact `find` output (`--limit`, `--exact`, `--compact`)**: add hard result caps (`--limit`), exact-match mode (`--exact`, disabling fuzzy/BM25/synonym fallback), and score-free compact formatting (`--compact`) to both `fcg find` and `fcg_find`.
- **Merge conflict hunk extractor (`fcg conflicts` / `fcg_slice spans=["conflicts:<path>"]`)**: list standard and `diff3` merge conflict hunks (`ours`, `base`, `theirs`) with exact line spans, enclosing symbols, and surrounding context for explicit paths or all unmerged git files.

### Security & Fixed
- **Crash-safe sync**: a pending marker, manifest written last and blob repair let an interrupted sync recover instead of serving a partial index. Files that cannot be read are recorded once and no longer force a resync on every query.
- **Deeply nested sources** no longer overflow the stack: tree walking is depth-limited and parsing runs on 8 MiB threads.
- **Resolver**: tsconfig aliases with a trailing slash and JSONC comments resolve; suffix lookups use indexes; Java imports from `java.*` and `javax.*` no longer bind to a same-named class in the repository.
- **Speed** (8000 files with 20 unresolved imports, measured on a loaded machine): cold index 7742 ms to 3402 ms, one-file edit 6863 ms to 761 ms.
- **`fcg dead`** ignores symbols referenced by value (callbacks, constants). `dead`, `cycles`, `boundaries` and `review` now honor `--no-sync`.
- **`fcg review`** diffs use `--relative --no-renames` and include untracked files, so reviews work from a subdirectory and show new files.
- **MCP watcher** uses repository-relative paths, so repositories under a folder named `build` still sync.
- **VS Code**: `fcg.binaryPath` is machine-scoped, so a workspace cannot point the extension at its own binary.
- **`fcg install`** keeps file mode and symlinks when rewriting configuration files.
- **Release workflow** runs the tests before building and attests build provenance.
- **Hardened git ref validation**: `is_safe_git_ref` accepts safe two-dot (`a..b`) and three-dot (`a...b`) ranges while rejecting flag injection (`-` on either side), `....`, leading/trailing `.` or `/`, and multi-range strings (`a..b..c`).
- **Markdown injection protection**: sanitized inline code, newlines, and control characters in `fcg review --markdown` output.
- **Workspace & health resource bounds**: added canonical path deduplication, repo name validation, and DoS/memory caps across workspace repos/routes/hops/trace paths, boundary violations, and synonym expansion.
- **BM25 single-token precision**: gated single-token BM25 fallback in `Engine::find` on active synonym expansion to prevent unrelated substring/BM25 false positives on exact identifier queries.

## [0.3.5] - 2026-12-16

### Fixed
- Recheck live ignore rules before reading source for text search or slices, including with `--no-sync`. Unix source and cache reads reject FIFOs without waiting for a writer.
- Key cached extraction by repository-relative path, AST eligibility and content. Existing manifests rebuild once on upgrade. Linked worktrees still share results at matching paths.
- Bound fallback call and type resolution to 128 candidates per name. Explicit and typed dispatch run first.
- Keep unresolved receiver calls within their owner and exclude test-only targets from impact and trace unless tests are requested.
- **Eliminate unrelated callers for common symbol names**:
  - Tightened Tier 2 heuristic call resolution in `CodeGraph::build` to enforce language compatibility, skip built-in/stdlib receivers (e.g. `console`, `Math`, `JSON`, `Map`, `std`, `os`, `Vec`, `HashMap`), prevent arbitrary `obj.method()` calls from matching free functions, confine `this`/`self`/`super`/`cls` calls to the owning file/parent type, and require same-file, imported-file, or same-directory locality for programming-language calls (preserving cross-directory schema/infra and `Route` dispatches).
  - Enhanced `Engine::impact` and `resolve_graph_seeds` to support `path#Symbol` and `Type.method` / `Type::method` disambiguation, prefer exported non-test symbols when bare common names match multiple definitions, and exclude test-only symbol seeds when `include_tests` is `false`.

### Docs
- Updated 1080p launch demo video asset for v0.3.4+ features and benchmarks.

## [0.3.4] - 2026-12-16

### Added
- **JSX & CSS/SCSS/Tailwind cross-boundary extraction**: emit JSX component composition call edges (`<Component />`) and zero-grammar CSS/SCSS/Tailwind design-token (`--token`), `var(...)`, `@import`/`@use`, and `.module.css` import/reference edges.
- **Kotlin & Swift Tree-sitter AST support**: add `tree-sitter-kotlin-ng` and `tree-sitter-swift` grammars with full symbol, import, call, and supertype/protocol/extension extraction plus deterministic `.kt`/`.kts` and `.swift` module resolution.
- **Zero-grammar schema & infrastructure extractors**: extract SQL (`CREATE TABLE/VIEW/FUNCTION/PROCEDURE/TRIGGER/TYPE/INDEX`, `ALTER TABLE`, `REFERENCES`/`FROM`/`JOIN`), Prisma (`model`/`view`/`enum`/`type`/`datasource`/`generator`, field relations, `@@map`), Protobuf (`service`/`rpc` `grpc:` routes, `message`, `enum`, `import`, field & RPC type refs), GraphQL (`Query`/`Mutation`/`Subscription` `gql:` routes, `type`/`interface`/`input`/`enum`/`union`/`scalar`, `implements` & return-type refs), Terraform/HCL (`resource`/`data`/`module`/`variable`/`output`, local module `source` imports, cross-resource refs), Dockerfile (`FROM ... AS`, `COPY --from`, `ARG`/`ENV`/`EXPOSE`, local script/file refs), and GitHub Actions YAML (`needs:` job edges, local `uses: ./.github/...`, local script `run:` refs) with zero added grammar bloat.
- **Fast CLI query paths**: add global `--no-sync` flag and `FCG_NO_SYNC=1` environment variable for instant read-only queries on already-indexed repositories.
- **Benchmarks**: add `gpt-6-luna` (`effort=medium`) Vite benchmark results (3/3 pass, -39.1% tokens).

### Performance
- **Parallel repository walker**: switch initial and incremental scanning to `ignore::WalkBuilder::build_parallel()`.
- **Lazy mmap index loading**: defer mapping `graph.csr`, `trigram.idx`, and `bm25.idx` until a command actually needs each index.
- **Faster `outline`**: optimize `Engine::outline()` from `O(total_symbols)` to `O(files + target_symbols)`.

### Security & Fixed
- **CodeQL & OpenSSF Scorecard hardening**: resolve static-analysis and workflow security alerts.
- **Git worktree & walker confinement**: validate `.git/HEAD` symbolic ref targets in `read_git_head` against path traversal, harden `force_include` against traversal segments, and confine `follow_symlinks` targets to `repo_root`.
- **UI & file-read hardening**: prevent cross-placeholder injection in `fcg ui` HTML rendering (`split_once`), verify regular files before opening in browser, bound `sync_locked` file reads against TOCTOU/FIFO/OOM, clamp `context_lines` in `Engine::slice()` and MCP `fcg_slice`, and guard `estimate_tokens` against integer overflow.
- **CAS v3 cache invalidation & extractor hardening**: bump CAS blob/manifest magic to `FCGBLB03`/`FCGMNF03` and validate blob magic before skipping writes so upgrades cleanly re-extract newly supported languages/schemas; make polyglot suffix/directory resolution deterministic with path-traversal guards; fix `O(N^2)` `@Test` body scan and Kotlin keyword matching; and harden Protobuf/GraphQL/Terraform parsing against unsafe import paths, inline `#` comments, and quoted braces.

## [0.3.3] - 2026-12-16

### Added
- **Vite Codex agent benchmark**: Added `bench/tasks_vite.json` and `bench/vite/` (`AGENT_EVAL.md`, `agent_eval.json`) plus updated `bench/agent_eval.py` and `README.md` with multi-repo Codex evaluation results.

### Changed
- **Explore budget & smart routing**: Raised the default `fcg explore` / `fcg_explore` token ceiling from `650` to `3000` (configurable up to `32000` via `--max-tokens` / `maxTokens`), improved truncation hints, updated BM25 config-intent scoring (`query_targets_config`) so manifest/config queries preserve `ConfigKey` ranking while downranking benchmark/fixture configs, and refined `fcg install` agent rules (`AGENTS.md`, `CLAUDE.md`, `.cursor/rules/fcg.mdc`) to route multi-file graph tasks to `fcg` while skipping trivial single-file reads.

### Fixed
- **Windows JSON test**: Fixed `upsert_claude_local_mcp` test serialization in `crates/fcg-cli/src/install.rs` to use `serde_json::json!` so Windows backslash paths are escaped properly.

## [0.3.2] - 2026-12-15

### Added
- **Claude `--local` install/uninstall mode**: `fcg install --local` and `fcg uninstall --local` write/remove per-repo entries in `~/.claude.json` under `projects["<canonical_repo_root>"].mcpServers.fcg` without modifying `.mcp.json`, `CLAUDE.md`, `AGENTS.md`, or `.claude/settings.local.json`.

### Fixed
- **Portable `--project` binary path**: `fcg install --project` now defaults `command` to `"fcg"` (unless `--bin` is passed) so tracked `.mcp.json` configs are portable across machines.
- **Avoid tracked rule-file git noise in `--project` mode**: `fcg install --project` no longer creates `CLAUDE.md` from scratch when `AGENTS.md` exists, and skips modifying steering rules when `CLAUDE.md` or `AGENTS.md` is tracked by git.

## [0.3.1] - 2026-12-15

### Added
- **Strict CI & supply-chain workflows**: Hardened `ci.yml` and `release.yml` with SHA-pinned actions, least-privilege permissions, `persist-credentials: false`, Windows test matrix, MSRV (`1.90`) check, release overflow checks, AddressSanitizer (`fcg-core`), `--lib` panic-site ban, OSV scanning, `zizmor`, `CodeQL`, and OpenSSF `Scorecard`.
- **Rust quality ratchets & git hooks**: Added Python `check_rust_anti_slop.py` and `check_rust_clones.py` ratchets (`rust-anti-slop-baseline.json`, `rust-clones-baseline.json`) and `.githooks/` (`pre-commit`, `commit-msg`, `pre-push`).

### Fixed & Refactored
- **Repo root safety guard**: `detect_repo_root` now refuses to fall back to the user's home directory or filesystem root (`validate_fallback_root`).
- **Deduplication**: Consolidated duplicated helpers across `fcg-mcp`, `fcg-cli`, and `fcg-core` (`cas`, `bm25`, `trigram`, `graph`, `resolve`, `walker`, `extract`, `lib`), reducing cloned tokens from `5,290` to `2,072` (`0` in `fcg-cli` and `fcg-mcp`) and `0` anti-slop findings.
- **Release docs, metadata & CI pin**: Updated README and benchmark chart to the live 6-tool / 959-token MCP schema, documented `fcg_explore`/`trace`/`affected`, navigation/event/middleware bridges, and `--explore-only`; bumped VS Code extension metadata to `0.3.1`, aligned sibling crate dependency versions to `0.3.1`, and corrected the `Swatinem/rust-cache` workflow pin to its commit SHA.

## [0.3.0] - 2026-12-15

### Added
- **Single-call intelligent code exploration (`fcg_explore` / `fcg explore`)**: Natural-language and symbol-aware entry-point discovery (exact/CI lookup + identifier-split BM25 + trigram fallback), line-bounded source slicing with MCP session deduplication, and high-confidence CSR graph expansion (`# related:`) tuned to a `650`-token default (`518` avg tokens/task, `12/12` pass, `97.1%` token reduction).
- **Execution path tracing (`fcg trace <from> <to>`)**: Confidence-weighted Dijkstra path search over the zero-copy CSR graph returning shortest and alternative cross-file/cross-bridge execution paths (with edge kinds, confidence, and source locations), plus `fetch()` and `axios`/`ky`/HTTP client route bridging to connect frontend calls end-to-end to backend route handlers.
- **Dedicated affected test selection (`fcg affected <git:ref | paths>`)**: Transitive reverse-graph test discovery up to 16 hops (beyond `fcg impact`'s 4-hop cap), grouped into `direct` vs. `transitive` test files with `--stdin` and `--json` for CI selective test runs.
- **MCP Index Freshness Warnings & `--explore-only` mode**: Live `FreshnessTracker` emits per-file pending-sync warnings (`Index freshness: ...`) when edits are still syncing, plus `fcg mcp --explore-only` for minimal single-tool agent setups.
- **Frontend Navigation Route Graph (`nav:<path>`)**: Connects Next.js App/Pages Router, Expo Router, React Router, Vue/Nuxt, and SvelteKit page files to `<Link href/to>`, `<a href>`, `<router-link>`, `router.push/replace/navigate`, and `redirect()` calls across TSX/JSX/Vue/Svelte files.
- **Event Emitters, Middleware Chains & Custom Tauri `invoke()` Wrappers**: Connects JS/TS EventEmitter (`on`/`once`/`addListener`/`subscribe` <-> `emit`) and `CustomEvent` (`addEventListener` <-> `dispatchEvent`) via `event:<name>` (filtering noisy DOM UI events), attaches Express/Router `app.use()` / `router.use("/prefix", mw)` and Next.js `middleware.{ts,js}` / `proxy.{ts,js}` `config.matcher` chains to matching routes, and resolves both intra-file parameter-forwarding wrappers and cross-file `*invoke*`/`*tauri*` wrappers to Rust `#[tauri::command]` targets.
- **Nested Configuration & Manifest Indexing**: Indexes dotted keys in JSON, TOML, and YAML files as `SymbolKind::ConfigKey` so config lookups (e.g. `Cargo.toml`, `package.json`) work in `fcg_explore` and `fcg_find`.
- **Fair Head-to-Head & Large-Repo Scaling Benchmarks**: Added reproducible Node 22 LTS head-to-head (`bench/HEAD_TO_HEAD_FCG_VS_CODEGRAPH.md`) and 10K / 50K-file scaling benchmarks (`bench/scale_bench.py`, `bench/SCALE_BENCHMARK.md`) measuring cold index throughput, peak RSS, on-disk size, incremental edits, and CLI query latencies.

### Fixed & Hardened
- Fixed a concurrent lost-edit race in `FreshnessTracker` (`dirty_seq` sequence gating so edits arriving during `engine.sync()` are never cleared).
- Added memory and parser DoS caps: `MAX_TRACKED_PENDING_FILES` (`2,048`), `MAX_SLICE_SESSION_CACHE` (`4,096`), `MAX_CONFIG_DEPTH` (`16`), `MAX_JSON_STACK` (`64`), early-exit `MAX_CONFIG_SYMBOLS` (`512`), 256-byte nav-route cap, and bounded route-component AST recursion.
- Fixed Vue/Svelte SFC route scanning to skip `<script>`/`<style>` blocks and require leading whitespace before `href=`/`to=`.
- Eliminated unnecessary `Vec<String>` cloning in `Bm25Index::query` and duplicate `record_pending` calls in the background file watcher.
- **Explicit Git diff errors & Unicode filename support**: `git:<ref>` lookups in `fcg affected` and `fcg impact` now use NUL-delimited `git diff --name-only -z` (handling Unicode and spaced paths cleanly) and return an explicit `InvalidInput` error (non-zero exit code) whenever Git fails.
- **Strict text & JSON token budgets**: Enforced `maxTokens` independently of line length (UTF-8-safe per-line truncation for minified/single-line files), reserved space for truncation notices and MCP freshness banners, and applied consistent item/slice budgeting (`truncated` + `omitted`) to all MCP `json: true` responses.
- **Structured MCP freshness metadata in JSON mode**: All MCP `json: true` tool responses now include the structured `"freshness"` snapshot (`state`, `pending_count`, `pending_files`, `generation`, `last_sync_error`) alongside `fcg_status`.
- **Incomplete affected-test reporting & O(N) changed-file dedup**: `fcg affected` now sets `truncated: true`, `input_truncated: true`, and `truncation_reason` (plus a prominent text warning) whenever target count (`> 4,096`), Git ref count (`> 8`), or stdin size (`> 1 MiB`) exceeds limits, and deduplicates changed file IDs in O(N) time via the existing `HashSet`.

## [0.2.1] - 2026-12-14

### Added
- **Single-call Context Bundle mode**: `bundle: true` on `fcg_impact` (MCP) and `--bundle` on `fcg impact` (CLI) return the target symbol's sliced definition body (with MCP session deduplication) alongside its ranked callers/callees in one call without adding a 6th MCP tool.
- **End-to-end gRPC stub bridging**: Links `.proto` `service`/`rpc` definitions directly to Rust Tonic, Go `grpc-go`, and TypeScript `@grpc/grpc-js` client & server stubs via canonical `grpc:<Service>.<Method>` routes.
- **Framework DI container graphs**: Tracks NestJS/Angular (`@Injectable`, `@Inject`, constructor DI, `this.<field>.method()`) and Spring Boot (`@Autowired`, `@Inject`, `@Resource`, `final` beans) dependency injection edges and field-typed method dispatch.
- **Visual README & multi-repo/agent benchmarks**: Added custom SVG hero, workflow comparison, and benchmark charts (`docs/assets/`), plus reproducible multi-repo (`bench/multi_repo.py`) and Gemini CLI / dry-run evaluation suites (`bench/agent_eval.py`).

### Fixed
- Cross-boundary `SymbolKind::Route` calls now fan out globally across all matching route endpoints across files/languages instead of short-circuiting to same-file route symbols.
- `fcg update --method auto` now checks whether `TechDev009/tap/fcg` is actually installed via Homebrew before choosing `brew` over `cargo`.

## [0.2.0] - 2026-12-14

### Added
- Zero-copy `mmap` indexes (`graph.csr`, `trigram.idx`, `bm25.idx`) for sub-millisecond cold queries and minimal RSS footprint.
- Identifier-splitting BM25 full-text/conceptual search (`bm25.rs`) and symbol-level `slice()` with MCP session deduplication.
- Cross-boundary call graph bridges: HTTP routes (Express, Axum, FastAPI, Next.js, Go, Django, Rails, Spring, Laravel), Tauri `invoke` / Specta / events, GraphQL, gRPC, tRPC, and NestJS decorators.
- Static receiver type tracking & polymorphic dispatch resolution to eliminate false-positive edge collisions.
- New CLI commands: `fcg doctor`, `fcg ui` (interactive HTML graph export), `fcg update` (Homebrew/GitHub self-update check), `fcg install` (14 AI coding agents including Claude, Cursor, Windsurf, Gemini, Codex, Copilot, OpenCode, Zed, Cline, Roo, Continue, Kiro, Amp), and `fcg bench`.
- VS Code extension (`editors/vscode`) with MCP server definition provider and workspace commands.
- `.fcgignore` negation support, enclosing Git root / `.fcg.toml` override detection, and `install.ps1` for Windows.
- Live file-watcher refresh in `fcg mcp` (`notify`).

### Fixed
- TOCTOU hardening in `slice()` and `cas.rs`, plus bounded deserialization and corrupt/truncated `mmap` auto-recovery.

## [0.1.0] - 2026-12-14

### Added
- Lock-free Content-Addressed Storage (CAS) sharded under `<git-common-dir>/fcg/cas/` using `blake3` + `postcard` varint encoding, shared across unlimited concurrent `git worktree`s with per-worktree isolated `manifest.bin`, `graph.csr`, and `trigram.idx`.
- Polyglot Tree-sitter AST extractors for 14 languages (TypeScript, TSX, JavaScript, Rust, Python, Go, Java, C, C++, C#, Ruby, PHP, Bash, plus Svelte/Vue SFC `<script>` blocks), structured extractors (Markdown, JSON, TOML, YAML), and a universal generic fallback (Swift, Kotlin, Dart, Zig, Scala, SQL, Protobuf, Terraform, GraphQL, etc.).
- Universal Roaring-bitmap trigram full-text index (`roaring 0.12`) covering 100% of non-binary tracked files.
- Pure-Rust MCP `stdio` server (`fcg mcp`) exposing 5 read-only, token-budgeted tools (`fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, `fcg_status`) with 2-second freshness TTL and instant `.git/HEAD` branch-switch invalidation.
- `.fcg.toml` rule engine supporting `global_exclude`, `ast_exclude`, and `force_include`.
- Security hardening: zero `unsafe`, path/symlink/gitignore confinement in `slice()`, git flag-injection rejection, and 256 MiB bounded deserialization caps.
- CI (`fmt`, `clippy`, `test`, `cargo audit`), multi-platform GitHub Release workflow (macOS, Linux, Windows + `SHA256SUMS.txt` + Homebrew tap auto-update), and `install.sh`.
