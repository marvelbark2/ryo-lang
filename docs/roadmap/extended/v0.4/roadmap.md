# v0.4 Extended Roadmap

## Mission
Make server/runtime behavior production-safe for small real deployments.

## Priority Workstreams
1. HTTP runtime maturity
- Normalize all response helper overloads (`text`, `json`, redirects) with explicit status handling.
- Define route precedence and conflict detection policies.
- Harden request parsing edge cases (malformed JSON/forms, oversized payload policy).

2. SSR and streaming reliability
- Preserve shell-first behavior for deferred rendering.
- Add regression tests for streamed insertion in table/list/component contexts.
- Ensure no accidental eager materialization in deferred `@for` flow.

3. Async and I/O discipline
- Audit blocking calls on request path and isolate long-running jobs.
- Document concurrency model and event handler execution guarantees.

4. Operational controls
- Timeouts, graceful shutdown strategy, and error boundary behavior.
- Server-level observability hooks (timing and failure counters).

## Milestones
- M1: HTTP behavior contracts finalized and tested
- M2: SSR streaming regression matrix green
- M3: operational controls documented and validated

## Risks
- Silent helper-signature mismatches in user code
- Regressions from runtime refactors in streaming path

## Exit Criteria
- Integration tests cover full request/response matrix.
- Streaming behavior remains correct under nested component structures.
- Runtime failure paths produce actionable diagnostics.
