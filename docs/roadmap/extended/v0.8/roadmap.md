# v0.8 Extended Roadmap

## Mission
Freeze language surface and optimize runtime/tooling for predictable long-term support.

## Freeze Policy
- No new syntax forms.
- No keyword churn.
- Backward compatibility becomes default expectation.

## Priority Workstreams
1. Runtime optimization under freeze constraints
- VM and execution optimizations only when behavior-preserving.
- Benchmark and parity checks required for every optimization.

2. Stability contracts
- Publish compatibility policy and deprecation timeline model.
- Define LTS support boundaries and patch expectations.

3. Tooling and plugin boundaries
- Stabilize key interfaces used by formatter/checker/editor integrations.
- Document extension points and non-guaranteed internals.

4. Documentation lock-down
- Ensure all public docs describe frozen syntax and behavior.

## Milestones
- M1: language freeze announced and documented
- M2: optimization release with no semantic regressions
- M3: compatibility/LTS policy published

## Risks
- Performance pressure encouraging semantic shortcuts
- Hidden syntax drift in examples or docs

## Exit Criteria
- Syntax and semantics are frozen for pre-1.0 path.
- Optimization improvements are validated by parity + benchmark gates.
- LTS and compatibility docs are public and complete.
