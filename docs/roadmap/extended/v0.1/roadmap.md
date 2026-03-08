# v0.1 Extended Roadmap

## Mission
Ship a working end-to-end prototype proving Ryo can build SSR web apps with minimal ceremony.

## Baseline Delivered
- Core interpreter pipeline (lexer/parser/resolver/executor)
- HTTP server with routing and request parsing
- SSR `html {}` with interpolation and components
- Streams, events, structs, modules, and SQLite integration

## Implementation Notes
1. Language core
- Stabilize AST/resolver contracts for later VM work.
- Keep runtime semantics deterministic before optimization.

2. Web baseline
- Ensure route matching and request body parsing are predictable.
- Maintain SSR safety with escaping by default.

3. Validation and tests
- Expand regression tests before introducing major refactors.
- Add parity guardrails for any dual-runtime paths.

## Exit Criteria
- Prototype features are demonstrable in a real sample app.
- Core and integration tests pass reliably in CI.
- Major syntax categories are documented.

## Carry-Over to v0.2
- Remove syntax drift in docs.
- Tighten error model and control-flow semantics.
- Prepare for disciplined language completion.
