import * as vscode from "vscode";

// ─── Activation ──────────────────────────────────────────────

export function activate(context: vscode.ExtensionContext) {
  const sel: vscode.DocumentSelector = { language: "ryo", scheme: "file" };

  context.subscriptions.push(
    // Formatter
    vscode.languages.registerDocumentFormattingEditProvider(sel, new RyoFormatter()),
    // Outline / breadcrumbs
    vscode.languages.registerDocumentSymbolProvider(sel, new RyoSymbolProvider()),
    // Hover docs
    vscode.languages.registerHoverProvider(sel, new RyoHoverProvider()),
    // Bracket-aware auto-indent on enter
    vscode.languages.registerOnTypeFormattingEditProvider(sel, new RyoOnTypeFormatter(), "\n"),
    // Color provider for hex colors in strings
    vscode.languages.registerColorProvider(sel, new RyoColorProvider()),
    // Code actions (quick fixes)
    vscode.languages.registerCodeActionsProvider(sel, new RyoCodeActionProvider()),
    // Folding ranges
    vscode.languages.registerFoldingRangeProvider(sel, new RyoFoldingProvider()),
  );
}

export function deactivate() { }

// ─── Formatter ───────────────────────────────────────────────

class RyoFormatter implements vscode.DocumentFormattingEditProvider {
  provideDocumentFormattingEdits(document: vscode.TextDocument): vscode.TextEdit[] {
    const fullRange = new vscode.Range(
      document.positionAt(0),
      document.positionAt(document.getText().length)
    );
    const formatted = formatRyo(document.getText(), getIndentUnit(document));
    return [vscode.TextEdit.replace(fullRange, formatted)];
  }
}

function getIndentUnit(document: vscode.TextDocument): string {
  const opts = vscode.workspace.getConfiguration("editor", document.uri);
  const insertSpaces = opts.get<boolean>("insertSpaces", true);
  const tabSize = opts.get<number>("tabSize", 2);
  return insertSpaces ? " ".repeat(Math.max(1, tabSize)) : "\t";
}

function formatRyo(input: string, unit: string): string {
  const lines = input.replace(/\r\n/g, "\n").split("\n");
  const out: string[] = [];
  let indent = 0;
  let inHtmlBlock = 0; // track nested html { } depth

  for (const raw of lines) {
    const line = raw.replace(/[ \t]+$/g, "").trim();

    if (line.length === 0) {
      out.push("");
      continue;
    }

    // Dedent for leading close-brackets
    const dedent = countLeadingDedents(line);
    indent = Math.max(0, indent - dedent);

    // Normalize brace spacing
    let normalized = line
      .replace(/\s*\{\s*$/g, " {")
      .replace(/\s*\}\s*else\s*\{/g, "} else {")
      .replace(/\s*\}\s*catch\s*\(/g, "} catch(")
      .replace(/\s*\}\s*catch\s*=>/g, "} catch =>");

    // Pipeline alignment: if line starts with |>, keep extra indent
    const isPipeline = /^\|>/.test(normalized);
    const extra = isPipeline ? 1 : 0;

    out.push(unit.repeat(indent + extra) + normalized);

    // Track html { } nesting for context
    if (/\bhtml\s*\{/.test(line)) inHtmlBlock++;
    if (inHtmlBlock > 0 && /^\}/.test(line)) inHtmlBlock = Math.max(0, inHtmlBlock - 1);

    const delta = countNetBraces(line);
    indent = Math.max(0, indent + delta);
  }

  // Remove trailing blank lines but keep exactly one newline at end
  while (out.length > 0 && out[out.length - 1] === "") out.pop();
  out.push("");

  return out.join("\n");
}

function countLeadingDedents(line: string): number {
  let count = 0;
  let i = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === "}" || ch === "]" || ch === ")") {
      count++;
      i++;
      continue;
    }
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

// ─── On-Type Formatter (auto-indent on Enter) ───────────────

class RyoOnTypeFormatter implements vscode.OnTypeFormattingEditProvider {
  provideOnTypeFormattingEdits(
    document: vscode.TextDocument,
    position: vscode.Position
  ): vscode.TextEdit[] {
    // If the previous line ends with {, indent the current line
    if (position.line === 0) return [];
    const prevLine = document.lineAt(position.line - 1).text;
    const currLine = document.lineAt(position.line).text;
    const currTrimmed = currLine.trim();

    if (prevLine.trimEnd().endsWith("{") && currTrimmed === "") {
      const prevIndent = prevLine.match(/^(\s*)/)?.[1] ?? "";
      const unit = getIndentUnit(document);
      const newIndent = prevIndent + unit;
      return [vscode.TextEdit.replace(
        new vscode.Range(position.line, 0, position.line, currLine.length),
        newIndent
      )];
    }
    return [];
  }
}

// ─── Document Symbol Provider (Outline) ──────────────────────

class RyoSymbolProvider implements vscode.DocumentSymbolProvider {
  provideDocumentSymbols(document: vscode.TextDocument): vscode.DocumentSymbol[] {
    const symbols: vscode.DocumentSymbol[] = [];
    const text = document.getText();
    const lines = text.split("\n");

    const patterns: Array<{
      re: RegExp;
      kind: vscode.SymbolKind;
      nameGroup: number;
      detail?: string;
    }> = [
        // server block
        { re: /^\s*(server)\s*\{/, kind: vscode.SymbolKind.Module, nameGroup: 1, detail: "server" },
        // struct Name {
        { re: /^\s*struct\s+([A-Z][a-zA-Z0-9_]*)/, kind: vscode.SymbolKind.Struct, nameGroup: 1, detail: "struct" },
        // type Name {
        { re: /^\s*type\s+([A-Z][a-zA-Z0-9_]*)/, kind: vscode.SymbolKind.Interface, nameGroup: 1, detail: "type" },
        // event Name {
        { re: /^\s*event\s+([A-Z][a-zA-Z0-9_]*)/, kind: vscode.SymbolKind.Event, nameGroup: 1, detail: "event" },
        // memo fn name(
        { re: /^\s*memo\s+fn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(/, kind: vscode.SymbolKind.Function, nameGroup: 1, detail: "memo fn" },
        // stream fn name(
        { re: /^\s*stream\s+fn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(/, kind: vscode.SymbolKind.Function, nameGroup: 1, detail: "stream fn" },
        // fn (self: Type) name(
        { re: /^\s*fn\s*\(\s*self\s*:\s*([A-Z][a-zA-Z0-9_]*)\s*\)\s*([a-zA-Z_][a-zA-Z0-9_]*)\s*\(/, kind: vscode.SymbolKind.Method, nameGroup: 2, detail: "method" },
        // fn name(
        { re: /^\s*fn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(/, kind: vscode.SymbolKind.Function, nameGroup: 1, detail: "fn" },
        // HTTP routes: get "/path" { ... }
        { re: /^\s*(get|post|put|patch|delete|head|options)\s+"([^"]*)"/, kind: vscode.SymbolKind.Field, nameGroup: 0, detail: "route" },
        // let name = ...
        { re: /^\s*let\s+(?:mut\s+)?([a-zA-Z_][a-zA-Z0-9_]*)\s*=/, kind: vscode.SymbolKind.Variable, nameGroup: 1, detail: "variable" },
        // import
        { re: /^\s*import\s+(.+?)\s+from\s+"/, kind: vscode.SymbolKind.Package, nameGroup: 1, detail: "import" },
      ];

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      for (const pat of patterns) {
        const m = pat.re.exec(line);
        if (!m) continue;

        let name: string;
        if (pat.detail === "route") {
          // For routes show "GET /path"
          name = `${m[1].toUpperCase()} ${m[2]}`;
        } else if (pat.detail === "method") {
          // For methods show "Type.method"
          name = `${m[1]}.${m[2]}`;
        } else {
          name = m[pat.nameGroup];
        }

        const range = new vscode.Range(i, 0, findBlockEnd(lines, i), lines[Math.min(findBlockEnd(lines, i), lines.length - 1)].length);
        const selRange = new vscode.Range(i, m.index, i, m.index + m[0].length);

        const sym = new vscode.DocumentSymbol(
          name,
          pat.detail ?? "",
          pat.kind,
          range,
          selRange
        );
        symbols.push(sym);
        break; // First match wins per line
      }
    }

    return symbols;
  }
}

function findBlockEnd(lines: string[], startLine: number): number {
  const line = lines[startLine];
  if (!line.includes("{")) return startLine;

  let depth = 0;
  for (let i = startLine; i < lines.length; i++) {
    for (const ch of lines[i]) {
      if (ch === "{") depth++;
      else if (ch === "}") depth--;
    }
    if (depth <= 0) return i;
  }
  return lines.length - 1;
}

// ─── Hover Provider ──────────────────────────────────────────

const KEYWORD_DOCS: Record<string, string> = {
  server: "**server** — Declares an HTTP server block.\n\n```ryo\nserver {\n  get \"/\" { return text(\"hello\") }\n}\n```",
  state: "**state** — Server-scoped shared state, initialized once.\n\n```ryo\nstate {\n  db = open(\":memory:\")\n}\n```",
  get: "**get** — HTTP GET route handler.\n\n```ryo\nget \"/users\" {\n  return json(users)\n}\n```",
  post: "**post** — HTTP POST route handler. Use `body: Type` for validation.\n\n```ryo\npost \"/users\" body: CreateUser {\n  return json(saved, 201)\n}\n```",
  put: "**put** — HTTP PUT route handler (full replace).",
  patch: "**patch** — HTTP PATCH route handler (partial update).",
  delete: "**delete** — HTTP DELETE route handler.",
  head: "**head** — HTTP HEAD route handler.",
  options: "**options** — HTTP OPTIONS route handler.",
  fn: "**fn** — Function declaration.\n\n```ryo\nfn greet(name) {\n  return $\"Hello {name}\"\n}\n```",
  stream: "**stream** — Stream generator. Use `stream fn` to declare.\n\n```ryo\nstream fn counter(max) {\n  let i = 0\n  while i < max { emit i; i += 1 }\n}\n```",
  memo: "**memo** — Memoized function. Result cached after first call.\n\n```ryo\nmemo fn get_db() {\n  return open(\":memory:\")\n}\n```",
  let: "**let** — Variable declaration (immutable by default).\n\n```ryo\nlet name = \"Ryo\"\nlet mut counter = 0\n```",
  mut: "**mut** — Mutable modifier. Used with `let mut`.",
  if: "**if** — Conditional branching.\n\n```ryo\nif x > 0 {\n  print(\"positive\")\n} else {\n  print(\"non-positive\")\n}\n```",
  else: "**else** — Alternate branch for `if`.",
  for: "**for** — For-in loop over iterables.\n\n```ryo\nfor item in items { print(item) }\nfor i in range(0, 10) { print(i) }\n```",
  in: "**in** — Part of `for..in` loop syntax.",
  while: "**while** — Loop while condition is true.\n\n```ryo\nwhile i < 10 { i += 1 }\n```",
  loop: "**loop** — Infinite loop. Use `break` to exit.\n\n```ryo\nloop { if done { break } }\n```",
  break: "**break** — Exit the current loop.",
  continue: "**continue** — Skip to next loop iteration.",
  match: "**match** — Pattern matching expression.\n\n```ryo\nmatch status {\n  200 => \"ok\",\n  404 => \"not found\",\n  _ => \"unknown\"\n}\n```",
  return: "**return** — Return a value from a function.",
  catch: "**catch** — Error handling. Catches errors from the preceding expression.\n\n```ryo\nlet val = risky() catch(e) {\n  return json({ error: e.message }, 500)\n}\nlet safe = risky() catch => null\n```",
  defer: "**defer** — Deferred execution block. Runs when scope exits.",
  throw: "**throw** — Throw an error.",
  where: "**where** — Filter condition on event handlers.\n\n```ryo\non (e) where e.amount >= 1000 {\n  print(\"big payment\")\n}\n```",
  type: "**type** — Type declaration for request body validation.\n\n```ryo\ntype CreateUser {\n  name: string\n  email: string\n  age: number?\n}\n```",
  struct: "**struct** — Struct declaration with typed fields and methods.\n\n```ryo\nstruct Point {\n  x: num,\n  y: num\n}\n```",
  event: "**event** — Domain event with fields and `on` handlers.\n\n```ryo\nevent Payment {\n  amount: num\n  on (p) { print(p.amount) }\n}\n```",
  emit: "**emit** — Emit a domain event.\n\n```ryo\nemit Payment { amount: 100, currency: \"EUR\" }\n```\n\n`emit from` spreads values into a stream.",
  import: "**import** — Import modules or standard library.\n\n```ryo\nimport { open } from \"std/db/sqlite\"\nimport pages from \"./pages\"\n```",
  from: "**from** — Source module in import statement.",
  use: "**use** — Use declaration.",
  html: "**html** — HTML template block with embedded Ryo expressions.\n\n```ryo\nreturn html {\n  <div>${name}</div>\n}\n```",
  static: "**static** — Serve static files from a directory.\n\n```ryo\nstatic \"/public\"\n```",
  self: "**self** — Reference to the struct instance in methods.\n\n```ryo\nfn (self: Point) display() {\n  print(self.x)\n}\n```",
};

const BUILTIN_DOCS: Record<string, string> = {
  print: "**print**(value) — Print to stdout.",
  dprint: "**dprint**(value) — Debug print with type info.",
  json: "**json**(data, status?) — Return JSON HTTP response.\n\n```ryo\nreturn json({ ok: true }, 201)\n```",
  text: "**text**(str) — Return plain text HTTP response.",
  raw: "**raw**(str) — Return raw HTTP response.",
  range: "**range**(start, end) — Generate integer sequence [start, end).\n\n```ryo\nfor i in range(0, 10) { print(i) }\n```",
  to_number: "**to_number**(str) — Parse string to number.",
  clock: "**clock**() — Current timestamp in milliseconds.",
  sleep: "**sleep**(ms) — Pause execution for `ms` milliseconds.",
  take: "**take**(n) — Take first `n` elements from stream/array. Terminal.",
  map: "**map**(fn) — Transform each element. Lazy on streams.\n\n```ryo\n[1,2,3] |> map(x => x * 2)\n```",
  filter: "**filter**(fn) — Keep elements matching predicate. Lazy on streams.",
  collect: "**collect**() — Materialize lazy stream into array. Terminal.",
  reduce: "**reduce**(fn, init) — Fold elements into single value.\n\n```ryo\n[1,2,3] |> reduce((acc, x) => acc + x, 0)\n```",
  sum: "**sum**() — Sum numeric elements. Terminal.",
  count: "**count**() — Count elements. Terminal.",
  each: "**each**(fn) — Execute side-effect for each element. Terminal.",
  push: "**push**(item) — Append item to array.",
  pop: "**pop**() — Remove and return last array element.",
  len: "**len**() — Length of array or string.",
  keys: "**keys**() — Get map/object keys as array.",
  values: "**values**() — Get map/object values as array.",
  entries: "**entries**() — Get map/object entries as array of [key, value].",
  contains: "**contains**(item) — Check if array/string contains item.",
  split: "**split**(delimiter) — Split string by delimiter.",
  join: "**join**(delimiter) — Join array elements into string.",
  trim: "**trim**() — Remove leading/trailing whitespace.",
  sort: "**sort**() — Sort array elements.",
  reverse: "**reverse**() — Reverse array.",
  find: "**find**(fn) — Find first matching element.",
  slice: "**slice**(start, end?) — Extract sub-array or substring.",
  open: "**open**(path) — Open SQLite database.\n\n```ryo\nimport { open } from \"std/db/sqlite\"\nlet db = open(\":memory:\")\n```",
};

class RyoHoverProvider implements vscode.HoverProvider {
  provideHover(
    document: vscode.TextDocument,
    position: vscode.Position
  ): vscode.Hover | undefined {
    const range = document.getWordRangeAtPosition(position, /[a-zA-Z_][a-zA-Z0-9_]*/);
    if (!range) return undefined;
    const word = document.getText(range);

    const kw = KEYWORD_DOCS[word];
    if (kw) return new vscode.Hover(new vscode.MarkdownString(kw), range);

    const bi = BUILTIN_DOCS[word];
    if (bi) return new vscode.Hover(new vscode.MarkdownString(bi), range);

    // Operator hovers for special tokens
    const opRange = document.getWordRangeAtPosition(position, /\|>|\?\?|\?\.|=>/);
    if (opRange) {
      const op = document.getText(opRange);
      const opDocs: Record<string, string> = {
        "|>": "**|>** — Pipe operator. Passes left-hand value as first argument to right-hand function.\n\n```ryo\n[1,2,3] |> map(x => x * 2) |> collect()\n```",
        "??": "**??** — Null coalescing. Returns left if non-null, else right.\n\n```ryo\nlet name = input ?? \"default\"\n```",
        "?.": "**?.** — Optional chaining. Short-circuits to null if left is null.",
        "=>": "**=>** — Arrow. Used in lambdas and match arms.\n\n```ryo\nlet double = x => x * 2\n```",
      };
      const d = opDocs[op];
      if (d) return new vscode.Hover(new vscode.MarkdownString(d), opRange);
    }

    return undefined;
  }
}

// ─── Color Provider (hex in strings) ─────────────────────────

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
      colors.push(new vscode.ColorInformation(
        new vscode.Range(start, end),
        new vscode.Color(r, g, b, 1)
      ));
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

    // Suggest catch => null for expressions without error handling
    if (/\b(db\.\w+|fetch)\s*\(/.test(line) && !line.includes("catch")) {
      const action = new vscode.CodeAction(
        "Add catch => null fallback",
        vscode.CodeActionKind.QuickFix
      );
      const insertPos = new vscode.Position(range.start.line, line.trimEnd().length);
      action.edit = new vscode.WorkspaceEdit();
      action.edit.insert(document.uri, insertPos, " catch => null");
      actions.push(action);
    }

    // Suggest wrapping string in $"..." for interpolation
    if (/"[^"]*\$\{/.test(line) && !/\$"/.test(line)) {
      const action = new vscode.CodeAction(
        'Use $"..." for interpolation',
        vscode.CodeActionKind.QuickFix
      );
      actions.push(action);
    }

    return actions;
  }
}

// ─── Folding Range Provider ──────────────────────────────────

class RyoFoldingProvider implements vscode.FoldingRangeProvider {
  provideFoldingRanges(document: vscode.TextDocument): vscode.FoldingRange[] {
    const ranges: vscode.FoldingRange[] = [];
    const lines = document.getText().split("\n");
    const stack: number[] = [];

    // Comment block folding
    let commentStart = -1;
    for (let i = 0; i < lines.length; i++) {
      const trimmed = lines[i].trim();

      // Consecutive single-line comments
      if (trimmed.startsWith("//")) {
        if (commentStart === -1) commentStart = i;
      } else {
        if (commentStart !== -1 && i - commentStart > 1) {
          ranges.push(new vscode.FoldingRange(commentStart, i - 1, vscode.FoldingRangeKind.Comment));
        }
        commentStart = -1;
      }

      // Brace-based folding
      for (const ch of lines[i]) {
        if (ch === "{") stack.push(i);
        else if (ch === "}" && stack.length > 0) {
          const start = stack.pop()!;
          if (i > start) {
            ranges.push(new vscode.FoldingRange(start, i));
          }
        }
      }
    }

    return ranges;
  }
}
