# v0.9 Extended Roadmap

## Mission
Operate as release-candidate line for 1.0: no new features, only bug fixing and release readiness.

## Priority Workstreams
1. RC quality gates
- Enforce strict triage for P0/P1 bugs.
- Block release on unresolved regressions in core/runtime/web/tooling.

2. Migration finalization
- Publish 0.x -> 1.0 migration guide with tested examples.
- Validate migration tooling on representative projects.

3. Community validation
- Collect RC feedback from external adopters.
- Prioritize defects that affect production usage and upgrade confidence.

4. Release engineering
- Reproducible build pipeline and artifact verification.
- Finalize release checklist for 1.0 cutoff.

## Milestones
- M1: RC1 tagged with full known-issues list
- M2: RC2/RC3 resolve blocker classes
- M3: 1.0 release checklist fully green

## Risks
- Last-minute blocker bugs in low-traffic code paths
- Migration gaps for edge-case projects

## Exit Criteria
- No unresolved blockers for 1.0.
- Migration path validated end-to-end.
- RC feedback incorporated with documented outcomes.
