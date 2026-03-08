# Phase 6 — Modules & Ecosystem

> Status: Partially implemented
> Priority: P1/P2
> Goal: Reliable multi-file projects with predictable import behavior and reusable standard modules.

## Current Direction

Ryo already uses multi-file project patterns in real examples (`import ... from ...`).
This phase should focus on correctness, diagnostics, and packaging conventions rather than redesigning syntax.

## Remaining Work

1. Import semantics hardening
- Define and enforce:
  - relative path resolution rules
  - extension resolution behavior
  - import cycle diagnostics
  - duplicate symbol conflict behavior

2. Module boundary clarity
- Document what can be imported (functions, types, const-like values, modules).
- Define default vs named import behavior (if supported).

3. Loader performance
- Add module cache invalidation rules for dev workflows.
- Avoid repeated parse/resolve work for unchanged modules.

4. Standard modules stabilization
- Keep `std/*` modules documented with compatibility guarantees.
- Add versioning policy for stdlib API changes.

## Risks

- Circular imports causing non-obvious failures.
- Ambiguous symbol resolution across many files.
- Inconsistent runtime behavior between serve/test modes.

## Acceptance Criteria

- Import resolution has deterministic, documented rules.
- Cycle errors include clear import chains.
- Symbol collision handling is explicit and tested.
- Multi-file integration examples run without manual workarounds.

## Out of Scope

- External package registry
- Semantic version solver
