# Extended Roadmap Index

Implementation-grade version plans derived from `roadmap/*`.

Use this directory as a routing page into each release train and its detailed execution files.

## Route Map

`v0.1 -> v0.2 -> v0.3 -> v0.4 -> v0.5 -> v0.6 -> v0.7 -> v0.8 -> v0.9 -> v1.0`

## How To Read A Version Folder

Each version has:

- `roadmap.md`: consolidated release narrative and priorities.
- `01-scope.md`: mission, required outcomes, and non-goals.
- `02-implementation.md`: execution tracks and delivery expectations.
- `03-transition.md`: handoff criteria and transition to next version.

## Version Routing

### v0.1
- Purpose: prove the end-to-end concept.
- Needed: stable interpreter baseline, HTTP+SSR viability, test foundation.
- Transition: move to semantic completeness in v0.2.
- Links: `v0.1/roadmap.md`, `v0.1/01-scope.md`, `v0.1/02-implementation.md`, `v0.1/03-transition.md`

### v0.2
- Purpose: complete core language semantics.
- Needed: control-flow parity, catch syntax consistency, docs/runtime alignment.
- Transition: enable maturity and VM/tooling alpha work in v0.3.
- Links: `v0.2/roadmap.md`, `v0.2/01-scope.md`, `v0.2/02-implementation.md`, `v0.2/03-transition.md`

### v0.3
- Purpose: language maturity with runtime/tooling alpha.
- Needed: VM alpha path, stronger validation diagnostics, baseline tooling.
- Transition: shift to production-safe runtime hardening in v0.4.
- Links: `v0.3/roadmap.md`, `v0.3/01-scope.md`, `v0.3/02-implementation.md`, `v0.3/03-transition.md`

### v0.4
- Purpose: runtime and framework hardening.
- Needed: response contract consistency, SSR streaming reliability, operational controls.
- Transition: unlock performance and resilience focus in v0.5.
- Links: `v0.4/roadmap.md`, `v0.4/01-scope.md`, `v0.4/02-implementation.md`, `v0.4/03-transition.md`

### v0.5
- Purpose: performance and resilience milestone.
- Needed: benchmark-driven optimization, memory/throughput discipline, failure testing.
- Transition: productize tooling and migration workflows in v0.6.
- Links: `v0.5/roadmap.md`, `v0.5/01-scope.md`, `v0.5/02-implementation.md`, `v0.5/03-transition.md`

### v0.6
- Purpose: tooling baseline for teams.
- Needed: deterministic formatter/checker, CLI consistency, migration helpers.
- Transition: enter stabilization and audit-heavy cycle in v0.7.
- Links: `v0.6/roadmap.md`, `v0.6/01-scope.md`, `v0.6/02-implementation.md`, `v0.6/03-transition.md`

### v0.7
- Purpose: stabilization and security hardening.
- Needed: audit closure, deprecation cleanup, regression hardening.
- Transition: language freeze preparation for v0.8.
- Links: `v0.7/roadmap.md`, `v0.7/01-scope.md`, `v0.7/02-implementation.md`, `v0.7/03-transition.md`

### v0.8
- Purpose: freeze language surface and publish stability contracts.
- Needed: freeze enforcement, behavior-preserving optimizations, LTS policy.
- Transition: release-candidate-only line in v0.9.
- Links: `v0.8/roadmap.md`, `v0.8/01-scope.md`, `v0.8/02-implementation.md`, `v0.8/03-transition.md`

### v0.9
- Purpose: 1.0 release candidate hardening.
- Needed: blocker triage, migration certainty, external validation.
- Transition: GA promotion to v1.0 with zero break from final RC.
- Links: `v0.9/roadmap.md`, `v0.9/01-scope.md`, `v0.9/02-implementation.md`, `v0.9/03-transition.md`

### v1.0
- Purpose: general availability.
- Needed: release sign-off, complete docs, support/LTS operations.
- Transition: post-1.0 maintenance and ecosystem scaling.
- Links: `v1.0/roadmap.md`, `v1.0/01-scope.md`, `v1.0/02-implementation.md`, `v1.0/03-transition.md`

## Governance Notes

- Breaking changes are allowed through `v0.6` with explicit migration guidance.
- Language and syntax freeze starts at `v0.8`.
- `v0.9` is hardening only; no net-new language features.
- `v1.0` must keep compatibility with final `v0.9.x` candidate line.
