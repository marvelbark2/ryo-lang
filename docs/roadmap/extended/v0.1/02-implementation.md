# v0.1 Implementation Plan

## Core Workstreams
- Stabilize interpreter contracts across lexer/parser/resolver/executor.
- Keep SSR escaping defaults safe and deterministic.
- Maintain runnable example apps as feature proofs.

## Delivery Tracks
1. Language/runtime track
- Ensure semantic correctness before adding speed-oriented work.

2. Web track
- Keep request/response loop minimal and predictable.

3. Quality track
- Add regression tests for every newly stabilized capability.

## Definition of Done
- Prototype works for real route + HTML paths.
- Tests pass in CI for baseline scenarios.
