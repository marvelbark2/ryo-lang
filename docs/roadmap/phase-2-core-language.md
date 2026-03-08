# Phase 2 — Core Language

> Status: Largely complete and stable
> Priority: P0 (foundation)
> Goal: Keep semantics predictable and remove language footguns before feature expansion.

## Current State

The core language is now production-usable:

- Control flow: `if/else if/else`, `while`, `loop`, `for..in`, `match`, `break`, `continue`
- Expressions: interpolation, unary/binary operators, coalesce `??`, catch handlers
- Functions: named functions, recursion, lambdas for pipeline callbacks
- Streams/pipelines: lazy stream chains with terminal materialization (`collect`, `sum`, `count`, `take`)
- Logical operators: `&&` and `||` short-circuit in executor and VM

## Important Language Decision

C-style loops are no longer part of the direction.

Use:

```ryo
for item in items { ... }
for i in range(0, 10) { ... }
```

Do not use:

```ryo
for i = 0; i < 10; i = i + 1 { ... }
```

This keeps one iteration model, improves readability, and avoids duplicate loop semantics.

## Remaining Scope (Phase 2 hardening)

1. Lambda calling model clarity
- Keep lambda behavior callback-oriented (pipeline helpers) unless first-class invocation is explicitly adopted.
- Ensure docs, parser diagnostics, and runtime errors all say the same thing.

2. Runtime error object consistency
- Standardize caught runtime error shape:
  - `code`
  - `message`
  - stable mapping for common runtime failures

3. Control-flow parity tests
- Keep VM and tree-walk executor parity tests mandatory for:
  - short-circuit operators
  - loop `continue`/`break`
  - catch/coalesce interactions

## Acceptance Criteria

- No normative C-style `for` syntax remains in user-facing references.
- Executor and VM produce matching results for control-flow and logical semantics.
- Catch handler docs and runtime behavior match (`catch(e)` style, stable error shape).
- Core language test suites stay green.

## Out of Scope

- Static type checking
- Module/package ecosystem concerns
- IDE/LSP work
