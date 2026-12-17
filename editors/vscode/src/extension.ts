import { execFile } from "node:child_process";
import * as path from "node:path";
import { promisify } from "node:util";
import * as vscode from "vscode";

const execFileAsync = promisify(execFile);

interface FcgStatusJson {
  repo_root?: string;
  worktree_id?: string;
  indexed_files?: number;
  cas_db_path?: string;
  cas_db_bytes?: number;
  manifest_db_bytes?: number;
  graph_csr_bytes?: number;
  trigram_idx_bytes?: number;
  bm25_idx_bytes?: number;
}

interface ParsedHit {
  label: string;
  description: string;
  detail: string;
  relPath: string;
  line: number;
}

function getBinaryPath(): string {
  const cfg = vscode.workspace.getConfiguration("fcg");
  const raw = cfg.get<string>("binaryPath", "fcg").trim();
  return raw.length > 0 ? raw : "fcg";
}

function getWorkspaceRoot(): string | undefined {
  const editor = vscode.window.activeTextEditor;
  if (editor) {
    const folder = vscode.workspace.getWorkspaceFolder(editor.document.uri);
    if (folder) {
      return folder.uri.fsPath;
    }
  }
  return vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
}

async function runFcg(args: string[], cwd: string, timeoutMs = 30_000): Promise<string> {
  const bin = getBinaryPath();
  const { stdout } = await execFileAsync(bin, args, {
    cwd,
    timeout: timeoutMs,
    maxBuffer: 8 * 1024 * 1024,
  });
  return stdout;
}

function parseLocationLine(line: string): ParsedHit | undefined {
  // Matches both `fcg find` (`1.00 | fn | path:line | sig`)
  // and `fcg impact` (`1 | 0.86 | CALLS | path:start-end | sym`)
  const parts = line.split("|").map((s) => s.trim());
  if (parts.length < 4) {
    return undefined;
  }
  for (let i = 1; i < parts.length; i++) {
    const m = /^(.+?):(\d+)(?:-\d+)?$/.exec(parts[i]);
    if (m) {
      const relPath = m[1];
      const lineNum = Math.max(1, Number.parseInt(m[2], 10) || 1);
      const tail = parts[i + 1] ?? parts[0];
      const badge = parts.slice(0, i).join(" · ");
      return {
        label: tail,
        description: `${relPath}:${lineNum}`,
        detail: badge,
        relPath,
        line: lineNum,
      };
    }
  }
  return undefined;
}

async function openHit(root: string, hit: ParsedHit): Promise<void> {
  const resolvedRoot = path.resolve(root);
  const absPath = path.resolve(resolvedRoot, hit.relPath);
  if (absPath !== resolvedRoot && !absPath.startsWith(resolvedRoot + path.sep)) {
    void vscode.window.showWarningMessage(
      `FCG blocked opening path outside workspace: ${hit.relPath}`
    );
    return;
  }
  const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(absPath));
  const editor = await vscode.window.showTextDocument(doc);
  const pos = new vscode.Position(Math.max(0, hit.line - 1), 0);
  editor.selection = new vscode.Selection(pos, pos);
  editor.revealRange(new vscode.Range(pos, pos), vscode.TextEditorRevealType.InCenter);
}

export function activate(context: vscode.ExtensionContext): void {
  const output = vscode.window.createOutputChannel("Fast Code Graph (fcg)");
  context.subscriptions.push(output);

  // 1. Live Status Bar item showing indexed file count & index health
  const statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
  statusBar.command = "fcg.runDoctor";
  statusBar.text = "$(graph) FCG";
  statusBar.tooltip = "Fast Code Graph — click to run diagnostics";
  statusBar.show();
  context.subscriptions.push(statusBar);

  const refreshStatus = async (): Promise<void> => {
    const root = getWorkspaceRoot();
    if (!root) {
      statusBar.text = "$(graph) FCG: No folder";
      return;
    }
    try {
      const out = await runFcg(["status", root, "--json"], root, 10_000);
      const data = JSON.parse(out) as FcgStatusJson;
      const files = data.indexed_files ?? 0;
      const bytes = [
        data.cas_db_bytes,
        data.manifest_db_bytes,
        data.graph_csr_bytes,
        data.trigram_idx_bytes,
        data.bm25_idx_bytes,
      ].reduce<number>((total, part) => total + (part ?? 0), 0);
      const mb = (bytes / (1024 * 1024)).toFixed(2);
      statusBar.text = `$(graph) FCG: ${files} files`;
      statusBar.tooltip = [
        `Fast Code Graph (${data.worktree_id ?? "worktree"})`,
        `Indexed files: ${files}`,
        `Index size: ${mb} MB`,
        data.cas_db_path ? `Shared CAS: ${data.cas_db_path}` : "",
        "Click to run `fcg doctor`",
      ]
        .filter(Boolean)
        .join("\n");
    } catch (err) {
      const code = (err as NodeJS.ErrnoException)?.code;
      if (code === "ENOENT") {
        statusBar.text = "$(warning) FCG: Not installed";
        statusBar.tooltip =
          "Could not find `fcg` on PATH. Install with `cargo install fcg-cli` or set `fcg.binaryPath`.";
      } else {
        statusBar.text = "$(graph) FCG: Unindexed";
        statusBar.tooltip = "Run `FCG: Re-index Workspace` to build the index.";
      }
    }
  };

  void refreshStatus();
  context.subscriptions.push(
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      void refreshStatus();
    })
  );

  // 2. Native VS Code MCP Server Definition Provider (VS Code 1.99+ / Copilot / compatible forks)
  const cfg = vscode.workspace.getConfiguration("fcg");
  if (cfg.get<boolean>("enableMcpProvider", true)) {
    const lmAny = vscode.lm as unknown as {
      registerMcpServerDefinitionProvider?: (
        id: string,
        provider: {
          provideMcpServerDefinitions: () => unknown[];
        }
      ) => vscode.Disposable;
    };
    const McpStdioCtor = (vscode as unknown as {
      McpStdioServerDefinition?: new (
        label: string,
        command: string,
        args?: string[],
        env?: Record<string, string | number | null>,
        version?: string
      ) => unknown;
    }).McpStdioServerDefinition;

    if (lmAny?.registerMcpServerDefinitionProvider && McpStdioCtor) {
      const providerDisposable = lmAny.registerMcpServerDefinitionProvider(
        "fcg.mcpServerProvider",
        {
          provideMcpServerDefinitions: () => {
            const root = getWorkspaceRoot();
            const args = root ? ["mcp", root] : ["mcp", "."];
            return [
              new McpStdioCtor("Fast Code Graph (fcg)", getBinaryPath(), args, undefined, String(context.extension.packageJSON.version)),
            ];
          },
        }
      );
      context.subscriptions.push(providerDisposable);
    }
  }

  // 3. Command: FCG: Find Symbol or Text
  context.subscriptions.push(
    vscode.commands.registerCommand("fcg.findSymbol", async () => {
      const root = getWorkspaceRoot();
      if (!root) {
        void vscode.window.showWarningMessage("Open a workspace folder to use Fast Code Graph.");
        return;
      }
      const query = await vscode.window.showInputBox({
        prompt: "Search symbols, files, routes, or text with fcg",
        placeHolder: "e.g. withToolMeta, /users/:id, gql:Query.user",
      });
      if (!query?.trim()) {
        return;
      }
      try {
        const out = await runFcg(["find", "--path", root, "--", query.trim()], root);
        const hits = out
          .split(/\r?\n/)
          .map(parseLocationLine)
          .filter((h): h is ParsedHit => h !== undefined);
        if (hits.length === 0) {
          void vscode.window.showInformationMessage(`FCG: No matches for "${query}".`);
          return;
        }
        const picked = await vscode.window.showQuickPick(hits, {
          placeHolder: `FCG results for "${query}"`,
          matchOnDescription: true,
          matchOnDetail: true,
        });
        if (picked) {
          await openHit(root, picked);
        }
      } catch (err) {
        void vscode.window.showErrorMessage(`FCG find failed: ${String(err)}`);
      }
    })
  );

  // 4. Command: FCG: Impact Analysis (Callers / Callees)
  context.subscriptions.push(
    vscode.commands.registerCommand("fcg.impactAnalysis", async () => {
      const root = getWorkspaceRoot();
      if (!root) {
        void vscode.window.showWarningMessage("Open a workspace folder to use Fast Code Graph.");
        return;
      }
      let initial = "";
      const editor = vscode.window.activeTextEditor;
      if (editor) {
        const wordRange = editor.document.getWordRangeAtPosition(editor.selection.active);
        if (wordRange) {
          initial = editor.document.getText(wordRange);
        }
      }
      const target = await vscode.window.showInputBox({
        prompt: "Target symbol, file path, or git:<ref> for blast-radius impact analysis",
        value: initial,
        placeHolder: "e.g. withToolMeta or git:HEAD",
      });
      if (!target?.trim()) {
        return;
      }
      try {
        const out = await runFcg(["impact", "--path", root, "--", target.trim()], root);
        output.clear();
        output.appendLine(out);
        output.show(true);

        const hits = out
          .split(/\r?\n/)
          .map(parseLocationLine)
          .filter((h): h is ParsedHit => h !== undefined);
        if (hits.length > 0) {
          const picked = await vscode.window.showQuickPick(hits, {
            placeHolder: `Impact callers/callees for "${target}"`,
            matchOnDescription: true,
            matchOnDetail: true,
          });
          if (picked) {
            await openHit(root, picked);
          }
        }
      } catch (err) {
        void vscode.window.showErrorMessage(`FCG impact failed: ${String(err)}`);
      }
    })
  );

  // 5. Command: FCG: Re-index Workspace
  context.subscriptions.push(
    vscode.commands.registerCommand("fcg.reindexWorkspace", async () => {
      const root = getWorkspaceRoot();
      if (!root) {
        void vscode.window.showWarningMessage("Open a workspace folder to re-index.");
        return;
      }
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: "Fast Code Graph: Indexing workspace...",
          cancellable: false,
        },
        async () => {
          try {
            const out = await runFcg(["index", root], root, 120_000);
            output.appendLine(out);
            await refreshStatus();
            void vscode.window.showInformationMessage("Fast Code Graph: Workspace index updated.");
          } catch (err) {
            void vscode.window.showErrorMessage(`FCG index failed: ${String(err)}`);
          }
        }
      );
    })
  );

  // 6. Command: FCG: Run Doctor
  context.subscriptions.push(
    vscode.commands.registerCommand("fcg.runDoctor", async () => {
      const root = getWorkspaceRoot();
      if (!root) {
        void vscode.window.showWarningMessage("Open a workspace folder to run FCG doctor.");
        return;
      }
      try {
        const out = await runFcg(["doctor", root], root);
        output.clear();
        output.appendLine(out);
        output.show(true);
        await refreshStatus();
      } catch (err) {
        void vscode.window.showErrorMessage(`FCG doctor failed: ${String(err)}`);
      }
    })
  );
}

export function deactivate(): void {
  // All disposables are cleaned up automatically via context.subscriptions.
}
