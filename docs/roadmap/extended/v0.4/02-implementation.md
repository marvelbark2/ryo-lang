# v0.4 Implementation Plan

## Core Workstreams
- Validate request/response contract matrix via integration tests.
- Strengthen deferred rendering regressions (`@for`, deferred components).
- Add server runtime control and observability points.

## Delivery Tracks
1. HTTP contract track
- Formalize helper signatures and status handling.

2. SSR streaming track
- Ensure shell-first flush and context-safe streamed insertion.

3. Ops track
- Timeouts and graceful failure boundaries.

## Definition of Done
- No unresolved contract mismatches.
- Streaming tests are stable under nested wrappers.
