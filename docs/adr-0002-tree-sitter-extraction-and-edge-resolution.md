# ADR-0002: Tree-sitter Extraction & Cross-File Edge Resolution

- **Status:** Proposed
- **Date:** 2026-12-14
- **Depends on:** [ADR-0001](./adr-0001-architecture-and-cas-worktree-engine.md)

---

## 1. Design Principle: Split File-Local Parsing from Worktree-Local Linking

To make Content-Addressed Storage (`cas.redb`) work across git worktrees, branches, and file renames, **Stage 1 (Parsing) must be 100% path-independent**.

```text
Stage 1 (CAS-cached by blake3, parallel via rayon)
  File Bytes ──► Tree-sitter / Structured Extractor ──► ParsedFile IR (local symbols, raw import specifiers, raw call sites)

Stage 2 (Worktree-local link pass, <50 ms in memory)
  Manifest + tsconfig/package.json/Cargo.toml + ParsedFile IRs ──► Resolved CSR Graph (u32 FileId / SymbolId)
```

If a file's bytes don't change across worktrees, Stage 1 is skipped completely. Only Stage 2 links raw import specifiers (`@nifrajs/core/server`, `crate::http::Router`) to concrete `FileId`s and `SymbolId`s in the current worktree.

---

## 2. File-Local Intermediate Representation (`ParsedFile`)

Stored in `cas.redb` via `rkyv` (zero-copy deserialization):

```rust
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct ParsedFile {
    pub lang: Lang,
    pub line_offsets: Vec<u32>,          // byte offset of each newline for O(1) span slicing
    pub symbols: Vec<RawSymbol>,         // functions, classes, types, structs, traits, headings, keys
    pub imports: Vec<RawImport>,         // module specifier + imported names + aliases + is_type_only
    pub reexports: Vec<RawReexport>,     // `export * from` / `export { a as b } from` / `pub use`
    pub calls: Vec<RawCall>,             // caller local_sym_idx + callee name/receiver + line
    pub type_refs: Vec<RawTypeRef>,      // extends, implements, trait impls, type annotations
}
```

- **Signatures extracted cleanly:** Each `RawSymbol` stores a compact, single-line `signature` (whitespace-collapsed, max 160 chars, body stripped) so `fcg_outline` never has to re-read source files from disk.
- **Test tagging at parse time:** Symbols inside `#[cfg(test)]`, `describe(...)`/`it(...)`/`test(...)`, or test-path files (`*.test.*`, `*.spec.*`, `**/test/**`, `**/tests/**`) carry `FLAG_IS_TEST`.

---

## 3. Language Extractors

### 3.1 TypeScript / TSX / JavaScript / MJS (`tree-sitter-typescript`, `tree-sitter-javascript`)
- **Symbols:** `function_declaration`, `arrow_function` / `function_expression` bound to `variable_declarator`, `class_declaration`, `method_definition`, `interface_declaration`, `type_alias_declaration`, `enum_declaration`, `export_statement` visibility flags (`exported`, `default`).
- **Imports & Re-exports:** `import_statement` (default, named, namespace `* as`, `import type`), `export_statement` with `source` (`export * from`, `export { x as y } from`), `call_expression` with `import(...)` or `require(...)`.
- **Calls & Type Edges:** `call_expression` (identifier + member `obj.method`), `new_expression`, `extends_clause` (`INHERITS`), `implements_clause` (`IMPLEMENTS`).

### 3.2 Svelte & Vue Single-File Components (`.svelte`, `.vue`)
Instead of pulling in fragile or heavy full-HTML/CSS grammars for MVP:
- Fast byte scanner (`memchr`) locates `<script ...>...</script>` (including `<script context="module">` and `<script setup>`), records the starting line offset, and feeds the slice directly to `tree-sitter-typescript` (or JS if no `lang="ts"`).
- All extracted line numbers are shifted by `script_start_line` so `fcg_slice` and `fcg_outline` stay exact.
- A lightweight template scan extracts PascalCase component tags (`<UserCard />`) and links them to imported identifiers (`REFERENCES`).

### 3.3 Rust (`tree-sitter-rust`)
- **Symbols:** `function_item`, `struct_item`, `enum_item`, `trait_item`, `type_item`, `const_item`, `static_item`, `macro_definition`, `mod_item`, and `impl_item` (recording both `type` and optional `trait` for `IMPLEMENTS` edges).
- **Visibility:** `pub`, `pub(crate)`, `pub(super)` flags stored as a `u8` bitmask.
- **Imports & Modules:** `mod foo;` (external module declaration), `use ...` trees flattened into `(path_segments, alias, is_glob, is_pub_use)`.
- **Calls:** `call_expression` (scoped `Foo::bar()` and free `baz()`) and `method_call_expression` (`x.bar()`).

### 3.4 Structured Non-Code Files (`.json`, `.toml`, `.yaml`/`.yml`, `.md`/`.mdx`)
Every text file is already indexed in `trigram.idx`; adding lightweight structural symbols lets `fcg_outline` and `fcg_find kind=symbol` navigate configs and docs with minimal tokens:
- **Markdown/MDX:** ATX headings (`#`, `##`, `###`) with line ranges and code-fence language tags.
- **JSON (`package.json`, `tsconfig.json`, baselines):** Top-level keys + second-level keys for `scripts`, `dependencies`, `exports`, `compilerOptions`.
- **TOML (`Cargo.toml`, `bunfig.toml`):** `[section]` and `[[array]]` table headers + workspace member paths.
- **YAML (CI workflows):** Top-level keys and `jobs.<name>` entries.

---

## 4. Cross-File Edge Resolution Rules (Stage 2 Linker)

Every resolved edge carries a `Confidence` byte (`0 = Exact`, `1 = Resolved`, `2 = Heuristic`) so `fcg_impact` can rank exact import-backed callers above same-name heuristic matches.

### 4.1 TypeScript / JS Workspace Resolver
Built once per worktree sync from workspace config files:
1. **Workspace package map:** Parse root `package.json` `workspaces` globs (e.g. `packages/*`, `apps/*`) and each member's `package.json` (`name`, `exports`, `main`, `module`, `types`). Map subpath exports like `@nifrajs/core/server` → `packages/core/src/server.ts` (preferring source `.ts` over `dist/*.d.ts` when `src/` exists).
2. **`tsconfig.json` resolver:** Follow `extends` chains (`tsconfig.json` → `tsconfig.base.json`), collect `baseUrl` and `paths` wildcard mappings (`@/*` → `src/*`).
3. **Relative specifier probing order:**
   - ESM-in-TS remapping: if specifier ends in `.js`/`.mjs`/`.jsx`, probe `.ts`/`.tsx`/`.mts` first before `.js`.
   - Extensionless: probe `.ts`, `.tsx`, `.mts`, `.js`, `.jsx`, `.mjs`, `.svelte`, `.vue`, then `/index.ts`, `/index.tsx`, `/index.js`.
4. **Barrel / Re-export chasing:** Follow `export { a as b } from` and `export * from` up to depth 8 (with cycle detection) so a caller importing from `@nifrajs/core` resolves directly to the defining file and symbol.

### 4.2 Rust Cargo Workspace Resolver
Built once per worktree sync from all `Cargo.toml` files:
1. **Crate root map:** Map normalized crate names (`nifra-http` → `nifra_http`) to their `src/lib.rs` (and `src/main.rs` / `src/bin/*.rs`).
2. **Module tree (`mod`):** For each `mod foo;` in `a/b.rs`, resolve to `a/b/foo.rs` or `a/b/foo/mod.rs` (or `src/foo.rs` from `lib.rs`/`main.rs`).
3. **`use` path resolution:**
   - `crate::...` resolves from the owning crate's root module tree.
   - `super::...` / `self::...` resolves relative to the current module.
   - `<workspace_crate>::...` resolves into the target workspace crate's `pub` / `pub use` export table.
   - External crates not in workspace become lightweight `External` stub nodes (capped, no bloat).

### 4.3 Call-Site Disambiguation (Avoiding False Positives & Fan-Out)
1. **Tier 0 (`Exact`):** Callee identifier matches a local symbol in the same file OR an explicitly imported symbol (followed through re-export barrels).
2. **Tier 1 (`Resolved`):** `obj.method()` where `obj` is a namespace import (`import * as foo`), class/struct in scope, or `self.`/`this.` inside an `impl`/class block.
3. **Tier 2 (`Heuristic`):** Unqualified method call `x.foo()` where no import/type binding exists:
   - Only emit edges if `foo` has **≤ 8 definitions** across the repo (prevents `.map()`, `.get()`, `.toString()`, `.clone()` from exploding into 100k garbage edges).
   - Weight `Heuristic` edges at `0.35x` in `fcg_impact` ranking vs `1.0x` for `Exact`.

### 4.4 Edge Types & Compact CSR Encoding

```rust
#[repr(u8)]
pub enum EdgeKind {
    Contains   = 0,
    Imports    = 1,
    ImportsType = 2,
    Calls      = 3,
    Inherits   = 4,
    Implements = 5,
    References = 6,
    TestedBy   = 7,
}

#[repr(C)]
pub struct PackedEdge {
    pub target: u32,      // SymbolId or FileId
    pub line: u32,        // 1-based line in source file
    pub kind: u8,         // EdgeKind
    pub confidence: u8,   // 0=Exact, 1=Resolved, 2=Heuristic
    pub flags: u16,       // bit 0: is_test_edge
} // 12 bytes fixed!
```

At **12 bytes per edge** (24 bytes stored in both forward + reverse CSR arrays), 515,773 edges take **~12.4 MB** total in memory and on disk — down from **627.5 MB** in SQLite.
