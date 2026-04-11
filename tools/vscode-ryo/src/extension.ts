import * as vscode from "vscode";
import * as path from "path";
import * as cp from "child_process";
import {
  LanguageClient,
  LanguageClientOptions,
  Executable,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;
let outputChannel: vscode.OutputChannel;

// ─── Activation ──────────────────────────────────────────────

export function activate(context: vscode.ExtensionContext) {
  const sel: vscode.DocumentSelector = { language: "ryo", scheme: "file" };

  outputChannel = vscode.window.createOutputChannel("Ryo Language Server");

  // ── Start LSP server (Rust binary via stdio) ──
  startClient(context);

  // ── Restart command ──
  context.subscriptions.push(
    vscode.commands.registerCommand("ryo.restartLsp", async () => {
      outputChannel.appendLine("[ryo] Restarting language server...");
      if (client) {
        await client.stop();
        client = undefined;
      }
      startClient(context);
      outputChannel.appendLine("[ryo] Language server restarted.");
      vscode.window.showInformationMessage("Ryo LSP restarted.");
    }),
  );

  // ── Client-side providers (formatter, color, code actions) ──
  context.subscriptions.push(
    outputChannel,
    vscode.languages.registerDocumentFormattingEditProvider(sel, new RyoFormatter()),
    vscode.languages.registerOnTypeFormattingEditProvider(sel, new RyoOnTypeFormatter(), "\n"),
    vscode.languages.registerColorProvider(sel, new RyoColorProvider()),
    vscode.languages.registerCodeActionsProvider(sel, new RyoCodeActionProvider()),
  );
}

function startClient(context: vscode.ExtensionContext) {
  const bin = findRyoBinary();
  outputChannel.appendLine(`[ryo] Starting LSP: ${bin} lsp`);
  const run: Executable = { command: bin, args: ["lsp"] };
  const clientOptions: LanguageClientOptions = {
    documentSelector: [{ scheme: "file", language: "ryo" }],
    synchronize: { fileEvents: vscode.workspace.createFileSystemWatcher("**/*.ryo") },
    outputChannel,
    traceOutputChannel: outputChannel,
  };
  client = new LanguageClient("ryoLanguageServer", "Ryo Language Server", { run, debug: run }, clientOptions);
  context.subscriptions.push(client);
  client.start();
}

export async function deactivate(): Promise<void> {
  if (client) await client.stop();
}

// ─── Formatter ───────────────────────────────────────────────

function findRyoBinary(): string {
  const cfg = vscode.workspace.getConfiguration("ryo");
  const custom = cfg.get<string>("binaryPath", "").trim();
  if (custom) return custom;

  // Check workspace root for target/debug/ryo (dev build)
  const folders = vscode.workspace.workspaceFolders;
  if (folders) {
    for (const f of folders) {
      const devBin = path.join(f.uri.fsPath, "target", "debug", "ryo");
      try { cp.execFileSync(devBin, ["--version"], { timeout: 3000 }); return devBin; } catch { }
      const relBin = path.join(f.uri.fsPath, "target", "release", "ryo");
      try { cp.execFileSync(relBin, ["--version"], { timeout: 3000 }); return relBin; } catch { }
    }
  }
  return "ryo"; // hope it's on PATH
}

class RyoFormatter implements vscode.DocumentFormattingEditProvider {
  provideDocumentFormattingEdits(document: vscode.TextDocument): vscode.ProviderResult<vscode.TextEdit[]> {
    const fullRange = new vscode.Range(
      document.positionAt(0),
      document.positionAt(document.getText().length)
    );

    const bin = findRyoBinary();
    try {
      const formatted = cp.execFileSync(bin, ["format", "--stdin"], {
        input: document.getText(),
        encoding: "utf-8",
        timeout: 10000,
      });
      return [vscode.TextEdit.replace(fullRange, formatted)];
    } catch (err: any) {
      // Fall back to built-in TypeScript formatter
      const unit = getIndentUnit(document);
      const formatted = formatRyoFallback(document.getText(), unit);
      return [vscode.TextEdit.replace(fullRange, formatted)];
    }
  }
}

function getIndentUnit(document: vscode.TextDocument): string {
  const opts = vscode.workspace.getConfiguration("editor", document.uri);
  const insertSpaces = opts.get<boolean>("insertSpaces", true);
  const tabSize = opts.get<number>("tabSize", 2);
  return insertSpaces ? " ".repeat(Math.max(1, tabSize)) : "\t";
}

function formatRyoFallback(input: string, unit: string): string {
  const lines = input.replace(/\r\n/g, "\n").split("\n");
  const out: string[] = [];
  let indent = 0;

  for (const raw of lines) {
    const line = raw.trimEnd().trim();

    if (line.length === 0) {
      out.push("");
      continue;
    }

    const dedent = countLeadingDedents(line);
    indent = Math.max(0, indent - dedent);

    let normalized = line
      .replace(/\s*\{\s*$/g, " {")
      .replace(/\s*\}\s*else\s*\{/g, "} else {")
      .replace(/\s*\}\s*catch\s*\(/g, "} catch(")
      .replace(/\s*\}\s*catch\s*=>/g, "} catch =>");

    const isPipeline = /^\|>/.test(normalized);
    const extra = isPipeline ? 1 : 0;

    out.push(unit.repeat(indent + extra) + normalized);

    const delta = countNetBraces(line);
    indent = Math.max(0, indent + delta);
  }

  while (out.length > 0 && out[out.length - 1] === "") out.pop();
  out.push("");

  return out.join("\n");
}

function countLeadingDedents(line: string): number {
  let count = 0;
  let i = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === "}" || ch === "]" || ch === ")") { count++; i++; continue; }
    if (ch === " " || ch === "\t") { i++; continue; }
    break;
  }
  if (/^(else\b|catch\b)/.test(line)) count++;
  return count;
}

function countNetBraces(line: string): number {
  let net = 0;
  let inStr = false;
  let quote = "";
  let esc = false;

  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    const next = i + 1 < line.length ? line[i + 1] : "";

    if (!inStr && ch === "/" && next === "/") break;

    if (inStr) {
      if (!esc && ch === "\\") { esc = true; continue; }
      if (!esc && ch === quote) { inStr = false; quote = ""; }
      esc = false;
      continue;
    }

    if (ch === '"' || ch === "'") { inStr = true; quote = ch; esc = false; continue; }
    if (ch === "{" || ch === "[" || ch === "(") net++;
    else if (ch === "}" || ch === "]" || ch === ")") net--;
  }

  return net;
}

// ─── On-Type Formatter ──────────────────────────────────────

class RyoOnTypeFormatter implements vscode.OnTypeFormattingEditProvider {
  provideOnTypeFormattingEdits(
    document: vscode.TextDocument,
    position: vscode.Position
  ): vscode.TextEdit[] {
    if (position.line === 0) return [];
    const prevLine = document.lineAt(position.line - 1).text;
    const currLine = document.lineAt(position.line).text;

    if (prevLine.trimEnd().endsWith("{") && currLine.trim() === "") {
      const prevIndent = prevLine.match(/^(\s*)/)?.[1] ?? "";
      const unit = getIndentUnit(document);
      return [vscode.TextEdit.replace(
        new vscode.Range(position.line, 0, position.line, currLine.length),
        prevIndent + unit
      )];
    }
    return [];
  }
}

// ─── Code Actions ────────────────────────────────────────────

class RyoColorProvider implements vscode.DocumentColorProvider {
  provideDocumentColors(document: vscode.TextDocument): vscode.ColorInformation[] {
    const colors: vscode.ColorInformation[] = [];
    const hexRe = /#([0-9a-fA-F]{6})\b/g;
    const text = document.getText();
    let m: RegExpExecArray | null;
    while ((m = hexRe.exec(text)) !== null) {
      const start = document.positionAt(m.index);
      const end = document.positionAt(m.index + m[0].length);
      const hex = m[1];
      const r = parseInt(hex.substring(0, 2), 16) / 255;
      const g = parseInt(hex.substring(2, 4), 16) / 255;
      const b = parseInt(hex.substring(4, 6), 16) / 255;
      colors.push(new vscode.ColorInformation(new vscode.Range(start, end), new vscode.Color(r, g, b, 1)));
    }
    return colors;
  }

  provideColorPresentations(color: vscode.Color): vscode.ColorPresentation[] {
    const r = Math.round(color.red * 255).toString(16).padStart(2, "0");
    const g = Math.round(color.green * 255).toString(16).padStart(2, "0");
    const b = Math.round(color.blue * 255).toString(16).padStart(2, "0");
    return [new vscode.ColorPresentation(`#${r}${g}${b}`)];
  }
}

// ─── Code Actions ────────────────────────────────────────────

class RyoCodeActionProvider implements vscode.CodeActionProvider {
  provideCodeActions(
    document: vscode.TextDocument,
    range: vscode.Range
  ): vscode.CodeAction[] {
    const actions: vscode.CodeAction[] = [];
    const line = document.lineAt(range.start.line).text;

    if (/\b(db\.\w+|fetch)\s*\(/.test(line) && !line.includes("catch")) {
      const action = new vscode.CodeAction("Add catch => null fallback", vscode.CodeActionKind.QuickFix);
      const insertPos = new vscode.Position(range.start.line, line.trimEnd().length);
      action.edit = new vscode.WorkspaceEdit();
      action.edit.insert(document.uri, insertPos, " catch => null");
      actions.push(action);
    }

    return actions;
  }
}


