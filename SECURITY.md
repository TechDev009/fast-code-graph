# Security Policy

## Supported Versions

| Version | Supported |
| ------- | --------- |
| `0.3.x` | Yes       |
| `< 0.3` | No        |

## Reporting a Vulnerability

Please report security vulnerabilities privately using [GitHub Security Advisories](https://github.com/TechDev009/fast-code-graph/security/advisories/new) rather than opening a public issue. Include reproduction steps, affected version, and impact.

You can also review published advisories at <https://github.com/TechDev009/fast-code-graph/security/advisories>.

### Disclosure Policy

- We acknowledge new vulnerability reports within 72 hours.
- We aim to provide an initial assessment and remediation plan within 7 days.
- Please allow time for a fix and coordinated release before public disclosure.

## Security Model

`fast-code-graph` (`fcg`) is designed as a read-only local indexing and MCP query tool for coding agents:

- **Minimal `unsafe` Rust:** The one `unsafe` block memory-maps the index files read-only on Unix; they are only ever replaced by rename. File parsing runs via Tree-sitter (depth-capped) or bounded byte scanners.
- **Read-only MCP surface:** All 5 MCP tools (`fcg_find`, `fcg_outline`, `fcg_impact`, `fcg_slice`, `fcg_status`) are read-only (`readOnlyHint: true`) and never modify repository source files.
- **Path, symlink, and secret confinement:** `slice()` rejects absolute paths, `..` traversal, symlink escapes outside canonical `repo_root`, and any file not present in the non-ignored index (blocking gitignored secrets such as `.env`), with hard span/line caps (max 16 spans, 400 lines/span). `.gitignore` files above a subdirectory root are honored up to the repository root.
- **No pre-approved tools:** `fcg install` writes no `trust`, `autoApprove`, `alwaysAllow` or permission allow entry, so the agent prompts before running a tool.
- **Repository config is untrusted:** `.fcg.toml` cannot place the cache outside the repository (`FCG_CAS_DIR` can, and only the user sets it), and `clean --all-cas` deletes only files the store wrote.
- **Git argument injection defense:** `impact("git:<ref>")` strictly validates ref syntax (rejecting `-` prefixes and control characters) and passes `--` to `git diff`.
- **Bounded index deserialization:** Index reads (`cas/`, `manifest.bin`, `graph.csr`) enforce a 256 MiB safety cap before decoding with `postcard`.
- **Automated dependency auditing:** CI runs `cargo audit` against the RustSec Advisory Database on every push and pull request.
