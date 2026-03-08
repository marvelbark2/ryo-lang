# v0.7 Extended Roadmap

## Mission
Run a strict stabilization cycle: remove ambiguity, harden security, and clean technical debt before freeze.

## Priority Workstreams
1. Security and correctness audits
- Focus areas: HTTP parsing, SSR escaping, database interfaces, module loading.
- Resolve all critical/high findings before release.

2. Deprecation and migration cleanup
- Remove expired pre-freeze deprecations.
- Ensure migration tooling and docs cover all user-facing breaks.

3. Diagnostics quality
- Improve clarity and consistency of compile/runtime error messages.
- Add actionable hints for frequent mistakes.

4. Regression hardening
- Expand fuzz and edge-case coverage for parser/runtime interfaces.

## Milestones
- M1: security audit report complete
- M2: deprecation removals merged with migration guides
- M3: stabilization release candidate passes full suite

## Risks
- Late security findings impacting scope
- Backward compatibility surprises from cleanup work

## Exit Criteria
- No unresolved critical/high security items.
- Full regression suite stable.
- Migration docs validated on real-world sample projects.
