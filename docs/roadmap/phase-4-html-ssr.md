# Phase 4 — HTML & SSR

> Status: Implemented with active hardening
> Priority: P0
> Goal: Keep SSR fast-by-default with safe interpolation and predictable streaming.

## Implemented

- `html { ... }` as a first-class expression
- HTML interpolation with escaping by default
- Components (`<Component ...>...</Component>`) and deferred components (`<@Component ... />`)
- Conditional and iterative rendering inside HTML
- Streamed `@for` rendering with deferred queue and chunk flushing
- Nested streaming support (works under wrappers such as `Layout` and `FeatureSection`)

## Key Semantics to Preserve

1. Shell-first rendering
- Outer shell should flush before deferred work.

2. Lazy stream traversal
- `@for` over streams should consume incrementally.
- Rendering delays can still come from eager work before `return html { ... }`.

3. HTML-context-safe placeholders
- Deferred placeholders must remain valid in all contexts (including inside tables).

## Remaining Work

1. Streaming observability
- Add timing/debug tracing hooks for chunk boundaries (development mode only).

2. Large-stream memory profile
- Validate no accidental eager materialization in deferred paths.

3. HTML correctness checks
- Add regression tests for tricky parent contexts (`table`, `ul/ol`, nested components).

4. Documentation polish
- Keep docs explicit about:
  - `for` (eager in-memory collection path)
  - `@for` (streaming path)
  - pre-render eager computations that block shell flush

## Acceptance Criteria

- Streaming tests prove shell-first flush and per-item chunk updates.
- No context-breakage regressions for streamed inserts in table/list/component trees.
- Performance baseline docs include “why first paint can still be slow”.
- HTML test suite remains green.

## Out of Scope

- Client-side hydration
- VDOM diffing
- reactive browser runtime
