# Ryo Language Tools (VS Code Extension)

Small VS Code extension for `.ryo` files with:

- Syntax highlighting (keywords, strings, numbers, operators, HTML-like tags)
- Language configuration (comments, bracket pairs, folding)
- Document formatter (`Format Document`)

## Development

```bash
npm install
npm run compile
```

Then press `F5` in VS Code to launch the Extension Development Host.

## Formatting behavior

The formatter is intentionally simple:

- Trims trailing whitespace
- Indents by brace structure
- Normalizes spacing before `{`
- Keeps blank lines

For language-level transformations, update `src/extension.ts`.
