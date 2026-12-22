# Fast Code Graph (`fcg`) — VS Code / Cursor / Windsurf Extension

Zero-runtime-dependency extension that connects your editor to the local `fcg` binary.

## Features

- **Native MCP Server Registration:** Automatically exposes `fcg mcp` via VS Code's `vscode.lm.registerMcpServerDefinitionProvider`.
- **Live Index Health Status Bar:** Displays indexed file count and worktree disk usage (`fcg status --json`) right in the status bar; click to run `fcg doctor`.
- **Command Palette Commands:**
  - `FCG: Find Symbol or Text` — sub-millisecond hybrid symbol/BM25/trigram search with instant jump-to-line.
  - `FCG: Impact Analysis (Callers / Callees)` — defaults to the symbol under your cursor and lists ranked blast-radius callers/callees.
  - `FCG: Re-index Workspace` — runs `fcg index` with progress notification.
  - `FCG: Run Doctor` — shows repo root, index health, and AI agent diagnostics in the Output Channel.

## Prerequisites

VS Code 1.150 or later, or an editor fork built on it. Install the `fcg` CLI binary first (see the root [README](../../README.md)), or point `fcg.binaryPath` in VS Code Settings to your compiled binary.

## Build & Package Locally

```bash
cd editors/vscode
npm install
npm run compile
# Optional: package a .vsix for VS Code / Cursor / Windsurf
npx @vscode/vsce package
```
