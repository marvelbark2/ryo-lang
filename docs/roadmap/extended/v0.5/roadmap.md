# v0.5 Extended Roadmap

## Mission
Reach measurable performance and resilience targets without sacrificing language semantics.

## Performance Focus Areas
1. Routing and dispatch
- Measure and optimize path matching hot paths.
- Reduce per-request allocations in route execution.

2. Execution engine
- Continue VM optimization with parity gate checks.
- Introduce microbench-driven optimization loops.

3. Memory profile
- Track peak/steady allocations for JSON and SSR routes.
- Prevent regression with CI benchmark thresholds.

4. Data-path throughput
- Optimize DB access patterns and pooling behavior where applicable.
- Keep backpressure behavior explicit for streaming responses.

## Resilience Work
- Graceful degradation on subsystem failures (DB/file/network).
- Panic-safe boundaries in request handling.
- Load testing with realistic mixed traffic profiles.

## Milestones
- M1: benchmark suite baseline published
- M2: target throughput and latency met for core route classes
- M3: resilience tests (timeouts/failures/restarts) passing

## Risks
- Premature optimization causing semantic drift
- Benchmark gaming via unrealistic test mixes

## Exit Criteria
- Target metrics are reproducible on defined hardware profile.
- No parity regressions between runtime backends.
- Load tests and failure-injection tests are automated.
