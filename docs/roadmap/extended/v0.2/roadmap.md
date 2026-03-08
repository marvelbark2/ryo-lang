# v0.2 Extended Roadmap

## Mission
Complete core language semantics so everyday programming is predictable and internally consistent.

## Priority Workstreams
1. Control-flow correctness
- Enforce short-circuit behavior for `&&` and `||` across executor and VM.
- Ensure `continue`/`break` semantics are consistent in loops.
- Keep C-style `for` out of canonical language guidance; use `for..in` and `range`.

2. Error handling consistency
- Standardize `catch(e)` handler syntax in docs and examples.
- Keep runtime error object shape stable (`code`, `message`).
- Improve clarity between thrown values and runtime errors.

3. Lambda and pipeline discipline
- Preserve callback-first lambda usage (`map/filter/reduce/each`).
- Avoid silently supporting ambiguous invocation patterns.

4. Stream semantics
- Keep lazy traversal explicit.
- Distinguish eager terminal operations (`collect`, `sum`, `count`) from lazy chains.

## Milestones
- M1: semantic parity test matrix green (executor vs VM)
- M2: docs and examples aligned with active grammar and runtime
- M3: no unresolved P0 language inconsistencies

## Risks
- Hidden semantic drift between docs and implementation
- Confusing mixed loop idioms in user-facing docs

## Exit Criteria
- Core-language suites pass with parity coverage.
- Official docs contain no obsolete loop or catch syntax.
- Control-flow and error semantics are deterministic.
