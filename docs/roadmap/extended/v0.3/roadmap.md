# v0.3 Extended Roadmap

## Mission
Move from language completion to language maturity with better execution architecture and tooling alpha.

## Priority Workstreams
1. Runtime architecture
- Advance VM path while preserving behavior parity with tree-walk execution.
- Add benchmark harnesses that compare latency and throughput by route type.

2. Type and validation evolution
- Expand runtime schema validation coverage for nested structures and arrays.
- Improve validation diagnostics with precise field-path reporting.

3. Tooling alpha
- Introduce first meaningful DX primitives (`fmt`/`check`/LSP alpha scope).
- Keep output deterministic and CI-friendly.

4. Web framework reliability
- Stabilize helper signatures and route ergonomics before perf-focused phases.
- Avoid widening API surface without tests.

## Milestones
- M1: VM alpha supports core expression/control-flow set
- M2: schema validation behavior documented and tested
- M3: tooling alpha available for internal and early community usage

## Risks
- VM progress causing semantic regressions
- Tooling features outpacing language stability

## Exit Criteria
- VM alpha is usable behind explicit opt-in.
- Validation and diagnostics quality is materially improved.
- Tooling alpha commands are documented with known limitations.
