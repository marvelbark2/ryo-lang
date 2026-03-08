# v0.6 Extended Roadmap

## Mission
Deliver a coherent tooling baseline so teams can build, test, and maintain Ryo projects efficiently.

## Priority Workstreams
1. CLI productization
- Finalize command UX and help output consistency.
- Keep subcommands scriptable and CI-safe.

2. Formatter and checker maturity
- Deterministic formatting guarantees.
- Clear checker diagnostics with stable machine-readable output modes.

3. Project workflow
- Strengthen project scaffolding and dependency workflows.
- Add migration helpers for syntax/runtime changes introduced pre-freeze.

4. Dev loop speed
- Fast feedback for run/test/check cycles.
- Safe reload behavior where applicable.

## Milestones
- M1: stable formatter/checker workflows used in project CI
- M2: command docs and examples complete
- M3: migration tooling covers all known breaking patterns up to v0.6

## Risks
- Tooling UX fragmentation across commands
- Poor diagnostics reducing trust in checker output

## Exit Criteria
- Core tooling commands are reliable on representative sample projects.
- Formatting/checking is deterministic across environments.
- Migration guidance is complete before freeze-oriented versions.
