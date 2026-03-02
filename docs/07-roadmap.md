# Roadmap

Implementation plan for the Ryo language. Ordered by priority.

---

## Phase 1 — Foundation (Current)

Core language that can run basic programs.

| Feature                      | Status | Notes             |
| ---------------------------- | ------ | ----------------- |
| Lexer / tokenizer            | ✅ Done |                   |
| Parser → AST                 | ✅ Done |                   |
| Interpreter                  | ✅ Done | Basic expressions |
| `let` bindings               | ✅ Done |                   |
| Reassignment                 | ✅ Done |                   |
| Arithmetic `+ - * / %`       | ✅ Done |                   |
| Comparison `== != > < >= <=` | ✅ Done |                   |
| Logical `&& \|\| !`          | ✅ Done |                   |
| `if / else`                  | ✅ Done |                   |
| `while` loop                 | ✅ Done |                   |
| `for` (C-style)              | ✅ Done |                   |
| `break / continue`           | ✅ Done |                   |
| `fn` declarations            | ✅ Done |                   |
| `return`                     | ✅ Done |                   |
| Recursion                    | ✅ Done |                   |
| `??` null coalesce           | ✅ Done |                   |
| `catch =>` (simple)          | ✅ Done |                   |
| Objects `{ k: v }`           | ✅ Done |                   |
| Arrays `[1, 2, 3]`           | ✅ Done |                   |
| Dot access `obj.field`       | ✅ Done |                   |
| `server { get }`             | ✅ Done |                   |
| `json()` response            | ✅ Done |                   |
| `text()` response            | ✅ Done |                   |
| `req.query`                  | ✅ Done |                   |

---

## Phase 2 — Complete Core Language

> **Detailed guide:** [phase-2-core-language.md](roadmap/phase-2-core-language.md)

Fill the gaps in control flow and error handling.

| Feature                                    | Status | Target |
| ------------------------------------------ | ------ | ------ |
| `else if`                                  | ❌ Todo | P0     |
| `for..in` loop                             | ❌ Todo | P0     |
| `match` expression                         | ❌ Todo | P0     |
| `catch \|e\|` with error access            | ❌ Todo | P0     |
| String interpolation `"${expr}"`           | ❌ Todo | P0     |
| Implicit return (last expr)                | ❌ Todo | P1     |
| Ternary `a ? b : c`                        | ❌ Todo | P1     |
| Error object shape (`e.message`, `e.code`) | ❌ Todo | P1     |

---

## Phase 3 — Full HTTP Server

> **Detailed guide:** [phase-3-http-server.md](roadmap/phase-3-http-server.md)

Complete web server capabilities.

| Feature                               | Status | Target |
| ------------------------------------- | ------ | ------ |
| `post / put / delete / patch` methods | ❌ Todo | P0     |
| `req.body` parsing                    | ❌ Todo | P0     |
| Path params `:id` auto-extraction     | ❌ Todo | P0     |
| Query params `?name` auto-extraction  | ❌ Todo | P0     |
| Status codes `json(data, 404)`        | ❌ Todo | P0     |
| `redirect(url)`                       | ❌ Todo | P1     |
| `file(path)` response                 | ❌ Todo | P1     |
| Custom `headers { }` block            | ❌ Todo | P1     |
| `static "/dir"` for static files      | ❌ Todo | P1     |
| Middleware `use`                      | ❌ Todo | P2     |

---

## Phase 4 — HTML & SSR

> **Detailed guide:** [phase-4-html-ssr.md](roadmap/phase-4-html-ssr.md)

Server-side HTML rendering.

| Feature                                    | Status | Target |
| ------------------------------------------ | ------ | ------ |
| `html { }` block (parser enters HTML mode) | ❌ Todo | P0     |
| `${expr}` interpolation in HTML            | ❌ Todo | P0     |
| Auto-escaping (XSS protection)             | ❌ Todo | P0     |
| `if / else` inside html blocks             | ❌ Todo | P0     |
| `for..in` inside html blocks               | ❌ Todo | P0     |
| Dynamic attributes `href={expr}`           | ❌ Todo | P1     |
| Components (fn → html)                     | ❌ Todo | P1     |
| Children / slots                           | ❌ Todo | P1     |
| `raw()` for trusted HTML                   | ❌ Todo | P2     |

---

## Phase 5 — Type System & Validation

> **Detailed guide:** [phase-5-types-validation.md](roadmap/phase-5-types-validation.md)

Optional types for automatic request validation.

| Feature                        | Status | Target |
| ------------------------------ | ------ | ------ |
| `type` declarations            | ❌ Todo | P1     |
| `body: Type` on routes         | ❌ Todo | P1     |
| Auto 400 on validation failure | ❌ Todo | P1     |
| Optional fields `field: type?` | ❌ Todo | P1     |
| Array types `[string]`         | ❌ Todo | P2     |
| Nested types                   | ❌ Todo | P2     |

---

## Phase 6 — Modules & Ecosystem

> **Detailed guide:** [phase-6-modules.md](roadmap/phase-6-modules.md)

Multi-file projects and standard library.

| Feature                                | Status | Target |
| -------------------------------------- | ------ | ------ |
| `import { x } from "./file"`           | ❌ Todo | P1     |
| Standard library (string, array, math) | ❌ Todo | P2     |
| `fetch()` for HTTP calls               | ❌ Todo | P2     |
| `db.*` built-in database layer         | ❌ Todo | P2     |
| `log()` built-in                       | ❌ Todo | P1     |

---

## Phase 7 — Developer Experience

> **Detailed guide:** [phase-7-developer-experience.md](roadmap/phase-7-developer-experience.md)

Tooling and ergonomics.

| Feature                          | Status | Target |
| -------------------------------- | ------ | ------ |
| Error messages with line numbers | ❌ Todo | P1     |
| Hot reload on file save          | ❌ Todo | P2     |
| `ryo fmt` formatter              | ❌ Todo | P3     |
| VS Code syntax highlighting      | ❌ Todo | P3     |
| REPL                             | ❌ Todo | P3     |
| Linter                           | ❌ Todo | P3     |

---

## Priority Key

| Priority | Meaning                          |
| -------- | -------------------------------- |
| **P0**   | Must have — build next           |
| **P1**   | Important — build soon after P0  |
| **P2**   | Valuable — makes Ryo competitive |
| **P3**   | Nice to have — makes Ryo loved   |
